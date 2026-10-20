//! 服务生命周期管理：启动（日志直写文件、Job Object 纳管）、停止（整树终止）、
//! 重启、状态轮询、跨会话重连（state.json 记录 PID）。
//!
//! 日志采集采用「子进程 stdout/stderr 直写日志文件」而非管道中转：
//! 子进程与工具进程生命周期解耦——工具退出后服务照常运行并继续写日志，
//! 不存在管道断裂（EPIPE）问题；日志轮转在每次启动时检查执行。

use crate::logsink;
use crate::store::{ServiceCfg, Store};
use crate::util;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// 服务键：项目 id + 服务 id
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ServiceKey {
    pub proj: String,
    pub svc: String,
}

impl ServiceKey {
    pub fn new(proj: &str, svc: &str) -> ServiceKey {
        ServiceKey { proj: proj.to_string(), svc: svc.to_string() }
    }
    pub fn display(&self) -> String {
        format!("{}/{}", self.proj, self.svc)
    }
    pub fn parse(s: &str) -> Option<ServiceKey> {
        let (p, v) = s.split_once('/')?;
        Some(ServiceKey::new(p, v))
    }
}

#[derive(Clone, Debug)]
pub enum RunState {
    Running,
    Exited(Option<i32>), // None = 被手动停止或退出码未知
}

impl RunState {}

/// 运行中的服务。child 为 None 表示是重启工具后「重连」的旧进程（只记 PID）。
struct Running {
    child: Option<Child>,
    job: isize, // Windows Job Object 句柄（不带 kill-on-close，工具退出不影响服务）
    pid: u32,
    started_at: DateTime<Local>,
    exited: Option<i32>,
}

pub struct Manager {
    running: HashMap<ServiceKey, Running>,
}

// ---------------- Windows Job Object（纯 Win32 调用，杀整棵进程树） ----------------
#[cfg(windows)]
mod win_job {
    #[repr(C)]
    struct IoCounters {
        read_op: u64, write_op: u64, other_op: u64,
        read_tr: u64, write_tr: u64, other_tr: u64,
    }
    #[repr(C)]
    struct BasicLimitInfo {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        min_working_set: usize,
        max_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    struct ExtendedLimitInfo {
        basic: BasicLimitInfo,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    extern "system" {
        fn CreateJobObjectW(attr: *mut core::ffi::c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(h: isize, class: i32, info: *mut core::ffi::c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(h: isize, process: isize) -> i32;
        fn TerminateJobObject(h: isize, exit_code: u32) -> i32;
        fn CloseHandle(h: isize) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn GetExitCodeProcess(h: isize, code: *mut u32) -> i32;
    }

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const STILL_ACTIVE: u32 = 259;

    /// 创建空 Job Object（不设 kill-on-close：工具退出不误杀服务，停止时显式 terminate）
    pub fn create() -> isize {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if h == 0 {
                return 0;
            }
            let mut info: ExtendedLimitInfo = std::mem::zeroed();
            SetInformationJobObject(
                h,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &mut info as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<ExtendedLimitInfo>() as u32,
            );
            h
        }
    }

    /// 创建带 kill-on-close 的 Job Object：GUI 进程挂入后，任何形式的退出/崩溃
    /// 都会随 Job 句柄关闭整树终止全部子孙（「退出时终止所有服务」的异常兜底）。
    /// 服务自身的 per-service Job 与之形成嵌套（Win8+），互不影响。
    pub fn create_kill_on_close() -> isize {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if h == 0 {
                return 0;
            }
            const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
            const JOB_OBJECT_BASIC_LIMIT_INFORMATION: i32 = 2;
            let mut basic: BasicLimitInfo = std::mem::zeroed();
            basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JOB_OBJECT_BASIC_LIMIT_INFORMATION,
                &mut basic as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<BasicLimitInfo>() as u32,
            );
            h
        }
    }

    pub fn assign(job: isize, process_handle: isize) -> bool {
        unsafe { AssignProcessToJobObject(job, process_handle) != 0 }
    }

    /// 通过 PID 打开已存在的进程并挂入 Job（重连/停止旧进程用）
    pub fn assign_by_pid(job: isize, pid: u32) -> bool {
        unsafe {
            let p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p == 0 {
                return false;
            }
            let ok = AssignProcessToJobObject(job, p) != 0;
            CloseHandle(p);
            ok
        }
    }

    pub fn terminate(job: isize) {
        unsafe {
            TerminateJobObject(job, 1);
            CloseHandle(job);
        }
    }

    /// 仅关闭句柄（kill-on-close Job 的解除只能整体放弃；未挂入进程时关闭无副作用）
    pub fn close(job: isize) {
        unsafe {
            CloseHandle(job);
        }
    }

    /// 进程是否存活（不依赖外部命令）
    pub fn pid_alive(pid: u32) -> bool {
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p == 0 {
                return false;
            }
            let mut code: u32 = 0;
            GetExitCodeProcess(p, &mut code);
            CloseHandle(p);
            code == STILL_ACTIVE
        }
    }
}

#[cfg(unix)]
mod win_job {
    pub fn create() -> isize {
        0
    }
    pub fn create_kill_on_close() -> isize {
        0
    }
    pub fn assign(_job: isize, _handle: isize) -> bool {
        false
    }
    pub fn assign_by_pid(_job: isize, _pid: u32) -> bool {
        false
    }
    pub fn terminate(_job: isize) {}
    pub fn close(_job: isize) {}
    pub fn pid_alive(pid: u32) -> bool {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

// ---------------- 状态持久化（跨会话重连） ----------------

#[derive(Serialize, Deserialize, Default)]
struct StateFile {
    #[serde(default)]
    running: Vec<StateEntry>,
}

#[derive(Serialize, Deserialize)]
struct StateEntry {
    key: String,
    pid: u32,
    started_at: String,
}

fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("state.json")
}

// ---------------- Manager ----------------

impl Manager {
    pub fn new() -> Manager {
        Manager { running: HashMap::new() }
    }

    /// 轮询所有子进程，捕获已退出的（非阻塞）
    pub fn poll(&mut self) {
        for r in self.running.values_mut() {
            if r.exited.is_none() {
                if let Some(child) = r.child.as_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        r.exited = status.code();
                    }
                }
            }
        }
    }

    pub fn state_of(&mut self, key: &ServiceKey) -> Option<(RunState, Option<u32>, Option<DateTime<Local>>)> {
        self.poll();
        self.running.get(key).map(|r| {
            let st = match r.exited {
                Some(c) => RunState::Exited(Some(c)),
                None => RunState::Running,
            };
            (st, Some(r.pid), Some(r.started_at))
        })
    }

    /// 当前运行中的服务键
    pub fn keys_running(&mut self) -> Vec<ServiceKey> {
        self.poll();
        self.running
            .iter()
            .filter(|(_, r)| r.exited.is_none())
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn log_path(data_dir: &Path, key: &ServiceKey) -> PathBuf {
        data_dir.join("logs").join(&key.proj).join(&key.svc).join("svc.log")
    }

    /// 启动服务：按 key 从 store 查配置后委托 start_cfg
    pub fn start(&mut self, store: &Store, data_dir: &Path, key: &ServiceKey) -> Result<String, String> {
        let proj = store
            .find_project(&key.proj)
            .ok_or_else(|| format!("未找到项目 \"{}\"", key.proj))?;
        let cfg = proj
            .services
            .iter()
            .find(|s| s.id == key.svc)
            .cloned()
            .ok_or_else(|| format!("项目 {} 下未找到服务 \"{}\"", key.proj, key.svc))?;
        self.start_cfg(&cfg, data_dir, key)
    }

    /// 按给定配置启动服务（编排用：proj 已克隆，避免长时间持有 store 锁）
    pub fn start_cfg(&mut self, cfg: &ServiceCfg, data_dir: &Path, key: &ServiceKey) -> Result<String, String> {
        self.poll();
        if let Some(r) = self.running.get(key) {
            if r.exited.is_none() {
                return Err(format!("已在运行 (PID {})", r.pid));
            }
        }

        let parts = util::split_command(&cfg.command);
        if parts.is_empty() {
            return Err(format!("启动命令为空"));
        }
        let mut cmd = Command::new(&parts[0]);
        cmd.args(&parts[1..]).stdin(Stdio::null());
        if !cfg.workdir.trim().is_empty() {
            let wd = PathBuf::from(cfg.workdir.trim());
            if !wd.is_dir() {
                return Err(format!("工作目录不存在: {}", wd.display()));
            }
            cmd.current_dir(&wd);
        }
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }

        // Windows：抑制子进程控制台窗口。GUI 主程序无控制台，java/node 等控制台程序
        // 会被分配新控制台（弹黑窗），npm.cmd 还会经 cmd.exe 再弹——CREATE_NO_WINDOW 全部抑制。
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        // 日志文件：启动前检查轮转，然后以追加模式交给子进程
        let log_file = Self::log_path(data_dir, key);
        if let Some(parent) = log_file.parent() {
            fs::create_dir_all(parent).ok();
        }
        logsink::rotate_if_big(&log_file);
        let out = OpenOptions::new().create(true).append(true).open(&log_file)
            .map_err(|e| format!("打开日志文件失败 {}: {}", log_file.display(), e))?;
        let err = OpenOptions::new().create(true).append(true).open(&log_file)
            .map_err(|e| format!("打开日志文件失败 {}: {}", log_file.display(), e))?;
        cmd.stdout(Stdio::from(out));
        cmd.stderr(Stdio::from(err));

        // Unix：子进程独立进程组（整组可终止）
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let child = cmd.spawn().map_err(|e| {
            let hint = if e.kind() == std::io::ErrorKind::NotFound { "（程序不存在或不在 PATH 中）" } else { "" };
            format!("启动失败: {} {}", e, hint)
        })?;
        let pid = child.id();

        // 挂入 Job Object（Windows 下整树可控）
        let job = win_job::create();
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            if job != 0 {
                win_job::assign(job, child.as_raw_handle() as isize);
            }
        }

        let msg = format!("服务 {} 已启动 (PID {})，日志: {}", key.display(), pid, log_file.display());
        self.running.insert(key.clone(), Running { child: Some(child), job, pid, started_at: Local::now(), exited: None });
        self.persist(data_dir);
        Ok(msg)
    }

    /// 停止服务：终止整棵进程树（Job → taskkill → 直杀三级兜底）+ 回收
    pub fn stop(&mut self, data_dir: &Path, key: &ServiceKey) -> Result<String, String> {
        self.poll();
        let mut r = match self.running.remove(key) {
            Some(r) => r,
            None => return Err(format!("未在运行")),
        };
        if r.exited.is_some() {
            self.persist(data_dir);
            return Ok(format!("服务 {} 已经退出（无需停止）", key.display()));
        }
        let pid = r.pid;

        // 第 1 级：Job Object 整树终止
        if r.job != 0 {
            win_job::terminate(r.job);
        }
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-9", &format!("-{}", pid)])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }

        // 等待退出（最多 2s）：有子进程句柄用 try_wait，重连进程用 pid_alive
        let mut exited = false;
        for _ in 0..20 {
            let done = match r.child.as_mut() {
                Some(child) => child.try_wait().map(|s| s.is_some()).unwrap_or(true),
                None => !win_job::pid_alive(pid),
            };
            if done {
                exited = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }

        // 第 2 级：taskkill 整树兜底（覆盖 Job assign 失败的场景，如父进程已在其他 Job 中）
        if !exited {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            #[cfg(unix)]
            {
                let _ = Command::new("kill")
                    .args(["-9", &pid.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            for _ in 0..20 {
                let done = match r.child.as_mut() {
                    Some(child) => child.try_wait().map(|s| s.is_some()).unwrap_or(true),
                    None => !win_job::pid_alive(pid),
                };
                if done {
                    exited = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }

        // 第 3 级：直杀 + 回收
        match r.child.as_mut() {
            Some(child) => {
                if !exited {
                    let _ = child.kill();
                }
                let _ = child.wait(); // 无论何种路径都回收，防僵尸
            }
            None => {
                if !exited {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if win_job::pid_alive(pid) {
                        return Err(format!("进程 {} 未能终止，请手动处理", pid));
                    }
                }
            }
        }
        self.persist(data_dir);
        Ok(format!("服务 {} (PID {}) 已停止", key.display(), pid))
    }

    pub fn restart(&mut self, store: &Store, data_dir: &Path, key: &ServiceKey) -> Result<String, String> {
        self.poll();
        if let Some(r) = self.running.get(key) {
            if r.exited.is_none() {
                self.stop(data_dir, key)?;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
        self.running.remove(key);
        self.start(store, data_dir, key)
    }

    /// 「退出时终止所有服务」武装：创建 kill-on-close Job，把 GUI 自身与当前
    /// 全部运行中服务挂入（之后 spawn 的服务经进程继承自动入 Job）。
    /// 此后 GUI 无论正常退出、崩溃还是被强杀，Job 句柄关闭都会整树终止所有服务。
    /// 返回 Job 句柄（0 = 武装失败，调用方回退为仅正常退出清扫）。
    #[cfg(windows)]
    pub fn arm_exit_job(&mut self) -> isize {
        let job = win_job::create_kill_on_close();
        if job == 0 {
            return 0;
        }
        // GUI 自身挂入（GetCurrentProcess 伪句柄 = -1）
        if !win_job::assign(job, -1) {
            win_job::close(job);
            return 0;
        }
        // 存量运行中服务（含重连的旧进程）逐个挂入
        for r in self.running.values() {
            if r.exited.is_some() {
                continue;
            }
            match r.child {
                Some(ref c) => {
                    use std::os::windows::io::AsRawHandle;
                    win_job::assign(job, c.as_raw_handle() as isize);
                }
                None => {
                    win_job::assign_by_pid(job, r.pid);
                }
            }
        }
        job
    }

    #[cfg(not(windows))]
    pub fn arm_exit_job(&mut self) -> isize {
        0
    }

    /// 停止全部运行中服务（退出清扫）。返回 (停止数, 失败明细)。
    pub fn stop_all(&mut self, data_dir: &Path) -> (usize, Vec<String>) {
        self.poll();
        let keys: Vec<ServiceKey> = self
            .running
            .iter()
            .filter(|(_, r)| r.exited.is_none())
            .map(|(k, _)| k.clone())
            .collect();
        let mut stopped = 0;
        let mut errs = Vec::new();
        for k in &keys {
            match self.stop(data_dir, k) {
                Ok(_) => stopped += 1,
                Err(e) => errs.push(format!("{}: {}", k.display(), e)),
            }
        }
        (stopped, errs)
    }

    /// 启动时重连：读取 state.json，把仍存活的旧进程标记为运行中（只记 PID，可 stop）
    pub fn reattach(&mut self, data_dir: &Path) -> Vec<String> {
        let mut attached = vec![];
        let Ok(text) = fs::read_to_string(state_path(data_dir)) else {
            return attached;
        };
        let Ok(state) = serde_json::from_str::<StateFile>(&text) else {
            return attached;
        };
        for e in state.running {
            let Some(key) = ServiceKey::parse(&e.key) else { continue };
            if self.running.contains_key(&key) {
                continue;
            }
            if !win_job::pid_alive(e.pid) {
                continue;
            }
            // 重新纳管：挂入新 Job，之后 stop 时可整树终止
            let job = win_job::create();
            #[cfg(windows)]
            {
                if job != 0 {
                    win_job::assign_by_pid(job, e.pid);
                }
            }
            let started_at = chrono::DateTime::parse_from_rfc3339(&e.started_at)
                .map(|t| t.with_timezone(&Local))
                .unwrap_or_else(|_| Local::now());
            self.running.insert(key.clone(), Running { child: None, job, pid: e.pid, started_at, exited: None });
            attached.push(format!("{} (PID {}) ← 上次会话遗留，已重连", key.display(), e.pid));
        }
        self.persist(data_dir);
        attached
    }

    fn persist(&self, data_dir: &Path) {
        let entries: Vec<StateEntry> = self
            .running
            .iter()
            .filter(|(_, r)| r.exited.is_none())
            .map(|(k, r)| StateEntry { key: k.display(), pid: r.pid, started_at: r.started_at.to_rfc3339() })
            .collect();
        let text = serde_json::to_string_pretty(&StateFile { running: entries }).unwrap_or_else(|_| "{}".into());
        let _ = fs::write(state_path(data_dir), text);
    }
}

#[cfg(all(test, windows))]
mod exit_sweep_tests {
    use super::*;
    use crate::store::{Project, ServiceCfg, Store};
    use std::collections::BTreeMap;

    /// stop_all 必须真杀干净：spawn 长驻进程 → 清扫 → 进程消失
    #[test]
    fn stop_all_kills_running_services() {
        let dir = std::env::temp_dir().join(format!("sp-stopall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store { path: dir.join("config.json"), data: Default::default(), warning: None };
        store.data.projects.push(Project {
            id: "t".into(),
            name: "T".into(),
            remark: String::new(),
            services: vec![ServiceCfg {
                id: "long".into(),
                name: "L".into(),
                command: "ping -n 30 127.0.0.1".into(),
                workdir: String::new(),
                env: BTreeMap::new(),
                port: None,
                depends_on: vec![],
                order: 0,
                wait_secs: None,
            }],
            workdir: None,
        });
        let mut mgr = Manager::new();
        let key = ServiceKey::new("t", "long");
        mgr.start(&store, &dir, &key).expect("spawn 长驻进程");
        let pid = mgr.running.get(&key).unwrap().pid;
        assert!(win_job::pid_alive(pid), "spawn 后进程应存活");

        let (stopped, errs) = mgr.stop_all(&dir);
        assert_eq!(stopped, 1, "errs={:?}", errs);
        assert!(errs.is_empty());
        assert!(!win_job::pid_alive(pid), "清扫后进程必须已终止");

        // 幂等：再扫一遍应为 0
        let (stopped2, errs2) = mgr.stop_all(&dir);
        assert_eq!(stopped2, 0);
        assert!(errs2.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// arm_exit_job 应成功创建 kill-on-close Job 并挂入 GUI 自身
    #[test]
    fn arm_exit_job_creates_job() {
        let mut mgr = Manager::new();
        let job = mgr.arm_exit_job();
        assert!(job != 0, "kill-on-close Job 创建失败");
        // 未运行任何服务时也必须能武装（GUI 自身挂入即可）
    }
}
