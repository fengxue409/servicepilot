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
use std::time::{Duration, Instant};

/// stop 后条目保护期：进程终止是异步的，pid 可能短暂存活甚至被系统复用，
/// 此窗口内不把该 key 的旧条目合并回 state.json
const STOP_TTL: Duration = Duration::from_secs(60);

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
    /// 本端刚 stop 的服务（60 秒内）：persist 合并时跳过，防止「刚停的条目被
    /// 当成外来存活条目写回 state.json」——stop 的进程终止是异步的，pid 可能
    /// 短暂存活甚至被系统复用，仅靠 pid_alive 过滤不可靠
    recently_stopped: HashMap<ServiceKey, Instant>,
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

/// 解析可执行文件：Windows 的 CreateProcess 只自动补 .exe，不会补 .cmd/.bat——
/// `mvn`/`npm` 这类批处理包装（实际文件 mvn.cmd/npm.cmd）会报「程序不存在」。
/// 无路径分隔符且无扩展名时，逐个 PATH 目录尝试 补 .exe/.cmd/.bat；
/// 找不到原样返回（交给 spawn 报错，提示信息里给出全路径写法建议）。
/// 拆出 _in 变体便于单测（不污染进程级 PATH）。
#[cfg(windows)]
pub fn resolve_program(prog: &str) -> String {
    if prog.contains('\\') || prog.contains('/') || Path::new(prog).extension().is_some() {
        return prog.to_string();
    }
    resolve_program_in(prog, &std::env::var_os("PATH").unwrap_or_default())
}

#[cfg(windows)]
fn resolve_program_in(prog: &str, path_var: &std::ffi::OsStr) -> String {
    for dir in std::env::split_paths(path_var) {
        for ext in ["exe", "cmd", "bat"] {
            let cand = dir.join(format!("{prog}.{ext}"));
            if cand.is_file() {
                return cand.to_string_lossy().into_owned();
            }
        }
    }
    prog.to_string()
}

#[cfg(not(windows))]
pub fn resolve_program(prog: &str) -> String {
    prog.to_string()
}

impl Manager {
    pub fn new() -> Manager {
        Manager { running: HashMap::new(), recently_stopped: HashMap::new() }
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

    /// 按给定配置启动服务（编排用：proj 已克隆，避免长时间持有 store 锁）。
    /// 配置了 build_command 时先同步执行构建，失败/超时则服务不启动。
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
        // 启动前端口预检（仅本服务配置的端口，不做全系统扫描）：被占即快速失败
        // 并给出占用进程，避免 spawn 后 bind 失败、等就绪超时才报错
        if let Some(p) = cfg.port {
            crate::ports::ensure_free(p, &key.display())?;
        }
        // 工作目录提前解析：构建命令与启动命令共用；不存在先拦截（避免白构建一轮才报错）
        let wd = if !cfg.workdir.trim().is_empty() {
            let wd = PathBuf::from(cfg.workdir.trim());
            if !wd.is_dir() {
                return Err(format!("工作目录不存在: {}", wd.display()));
            }
            Some(wd)
        } else {
            None
        };

        // 日志文件：启动前检查轮转；构建输出与运行日志同文件（按时间线连续可读）
        let log_file = Self::log_path(data_dir, key);
        if let Some(parent) = log_file.parent() {
            fs::create_dir_all(parent).ok();
        }
        logsink::rotate_if_big(&log_file);

        if !cfg.build_command.trim().is_empty() {
            run_build(cfg, wd.as_deref(), &log_file)?;
        }

        // 日志句柄：构建闭包里对同一文件 try_clone 出独立句柄，
        // 供 breakaway 失败后的第二次 spawn 复用
        let log = OpenOptions::new().create(true).append(true).open(&log_file)
            .map_err(|e| format!("打开日志文件失败 {}: {}", log_file.display(), e))?;

        let spawn_err = |e: std::io::Error| {
            let hint = if e.kind() == std::io::ErrorKind::NotFound {
                "（程序不存在或不在 PATH 中；mvn/npm 等批处理命令须写全路径，如 D:/Maven/bin/mvn.cmd，或将其目录加入系统 PATH 后重启本工具）"
            } else {
                ""
            };
            format!("启动失败: {} {}", e, hint)
        };

        // 命令构建闭包（Command 不可 Clone，flags 不同的两次 spawn 各建一次）：
        // stdout/stderr 继承直写日志文件，与本进程生命周期解耦（工具退出服务照常写日志）
        let make_cmd = |breakaway: bool| -> Command {
            let mut c = Command::new(resolve_program(&parts[0]));
            c.args(&parts[1..]).stdin(Stdio::null());
            if let Some(wd) = &wd {
                c.current_dir(wd);
            }
            for (k, v) in &cfg.env {
                c.env(k, v);
            }
            // classpath 条目非空时注入 CLASSPATH（java 默认读取该变量）；
            // 在 env 之后设置 ⇒ 确定性覆盖 env 同名项
            if !cfg.classpath.is_empty() {
                let sep = if cfg!(windows) { ";" } else { ":" };
                c.env("CLASSPATH", cfg.classpath.join(sep));
            }
            if let Ok(f) = log.try_clone() {
                c.stdout(Stdio::from(f));
            }
            if let Ok(f) = log.try_clone() {
                c.stderr(Stdio::from(f));
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                c.process_group(0); // 子进程独立进程组（整组可终止）
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // CREATE_NO_WINDOW：GUI 主程序无控制台，java/node 等控制台程序会被
                // 分配新控制台（弹黑窗），npm.cmd 经 cmd.exe 再弹——全部抑制。
                // CREATE_BREAKAWAY_FROM_JOB：AI 终端/沙箱常用 kill-on-close Job 包裹
                // 每条命令，不逃逸的服务进程会随命令结束被整树误杀（本工具的核心价值
                // 就是服务脱离终端存活）。宿主 Job 未开放 breakaway 时 CreateProcess
                // 报 ERROR_ACCESS_DENIED → 无标志重试（普通终端无 Job，标志无副作用）
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
                let mut flags = CREATE_NO_WINDOW;
                if breakaway {
                    flags |= CREATE_BREAKAWAY_FROM_JOB;
                }
                c.creation_flags(flags);
            }
            c
        };

        let mut breakaway_ok = true;
        let child = match make_cmd(true).spawn() {
            Ok(c) => c,
            Err(e) if e.raw_os_error() == Some(5) || e.kind() == std::io::ErrorKind::PermissionDenied => {
                breakaway_ok = false;
                make_cmd(false).spawn().map_err(spawn_err)?
            }
            Err(e) => return Err(spawn_err(e)),
        };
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

        let hint = if breakaway_ok {
            String::new()
        } else {
            "（宿主未开放 Job 逃逸，服务生命周期可能受宿主终端影响）".to_string()
        };
        let msg = format!(
            "服务 {} 已启动 (PID {}){}，日志: {}",
            key.display(),
            pid,
            hint,
            log_file.display()
        );
        self.running.insert(key.clone(), Running { child: Some(child), job, pid, started_at: Local::now(), exited: None });
        self.recently_stopped.remove(key);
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
        self.recently_stopped.insert(key.clone(), Instant::now());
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
        // restart 若后续 start 失败，本 key 保持「已停」语义：同样进 recently_stopped，
        // 防止 persist 把旧 state.json 条目（pid 已换）合并回来
        self.recently_stopped.insert(key.clone(), Instant::now());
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
        self.sync(data_dir)
    }

    /// 与 state.json 双向同步（幂等、可反复调用，GUI 以 ~1s 周期轮询）：
    /// - 收养：另一端（CLI/REPL/上次会话）启动、本端不知道的存活进程 → 挂新 Job 记 PID，
    ///   之后本端可 stop；这是「CLI 启动的服务在 GUI 上可见可管」的关键
    /// - 死亡检测：收养来的条目（child=None）poll 无法感知退出，用 pid_alive 兜底，
    ///   死了标记 Exited，随后不再 persist
    /// - 只有状态有变化才落盘（GUI 高频轮询不能每秒写文件）
    pub fn sync(&mut self, data_dir: &Path) -> Vec<String> {
        let mut changed = false;
        let mut attached = vec![];
        // 保护期过期的记忆清理
        self.recently_stopped.retain(|_, t| t.elapsed() < STOP_TTL);
        // 收养条目的死亡检测（-1 = 退出码未知；Exited 状态随后不再 persist）。
        // 同时记入保护期：state.json 里的旧条目 pid 可能仍存活（异步退出/被复用），
        // 不加保护会被 persist 合并复活，另一端将反复收养一个已死服务
        for (k, r) in self.running.iter_mut() {
            if r.child.is_none() && r.exited.is_none() && !win_job::pid_alive(r.pid) {
                r.exited = Some(-1);
                self.recently_stopped.insert(k.clone(), Instant::now());
                changed = true;
            }
        }
        // 收养另一端启动的进程
        if let Ok(text) = fs::read_to_string(state_path(data_dir)) {
            if let Ok(state) = serde_json::from_str::<StateFile>(&text) {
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
                    self.running
                        .insert(key.clone(), Running { child: None, job, pid: e.pid, started_at, exited: None });
                    attached.push(format!("{} (PID {}) ← 另一会话启动，已接管", key.display(), e.pid));
                    changed = true;
                }
            }
        }
        if changed {
            self.persist(data_dir);
        }
        attached
    }

    /// 落盘运行清单。合并非本端管理的存活条目：CLI/GUI 是两个独立进程、各自持有
    /// Manager，若整文件覆写，后写的一方会把刚由另一方写入的条目抹掉（随后被
    /// 对方当作「已停止」甚至重新启动造成端口冲突）。合并规则：state.json 中
    /// key 不在本端 running 且 pid 仍存活的条目原样保留，由其属主在 stop/start
    /// 时自行增删；本端刚 stop 的条目 pid 已死，自然被过滤。
    fn persist(&self, data_dir: &Path) {
        let mut entries: Vec<StateEntry> = self
            .running
            .iter()
            .filter(|(_, r)| r.exited.is_none())
            .map(|(k, r)| StateEntry { key: k.display(), pid: r.pid, started_at: r.started_at.to_rfc3339() })
            .collect();
        if let Ok(text) = fs::read_to_string(state_path(data_dir)) {
            if let Ok(state) = serde_json::from_str::<StateFile>(&text) {
                for e in state.running {
                    if entries.iter().any(|x| x.key == e.key) {
                        continue;
                    }
                    // 本端刚停的服务：即便 pid 短暂存活/被复用也不写回
                    if ServiceKey::parse(&e.key).is_some_and(|k| {
                        self.recently_stopped.get(&k).is_some_and(|t| t.elapsed() < STOP_TTL)
                    }) {
                        continue;
                    }
                    if !win_job::pid_alive(e.pid) {
                        continue;
                    }
                    entries.push(e);
                }
            }
        }
        let text = serde_json::to_string_pretty(&StateFile { running: entries }).unwrap_or_else(|_| "{}".into());
        let _ = fs::write(state_path(data_dir), text);
    }
}

// ---------------- Classpath 扫描（GUI 一键填充用） ----------------

/// 扫描候选条目：路径 + 元数据（大小/修改时间供 GUI 列表对齐展示，取不到为 None）
#[derive(Debug, Clone, serde::Serialize)]
pub struct CpEntry {
    pub path: String,
    pub size: Option<u64>,
    /// Unix 秒
    pub mtime: Option<i64>,
}

fn cp_entry(p: &Path) -> CpEntry {
    let path = p.to_string_lossy().replace('\\', "/");
    match fs::metadata(p) {
        Ok(m) => CpEntry {
            size: m.is_file().then_some(m.len()),
            mtime: m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs() as i64)),
            path,
        },
        Err(_) => CpEntry { path, size: None, mtime: None },
    }
}

/// 扫描 classpath 候选条目：root 下深度 ≤3 的 *.jar 文件与名为 classes 的输出目录
/// （如 target/classes、build/classes）。跳过所有点开头的隐藏目录与 node_modules；
/// 上限 300 条；路径统一 / 分隔，按字典序（同目录条目天然连续，前端分组即此顺序）。
/// 深度口径：root 本身 = 0，root/target = 1，root/target/lib = 2，root/target/lib/sub = 3。
pub fn scan_classpath(root: &Path) -> Vec<CpEntry> {
    const MAX: usize = 300;
    fn walk(dir: &Path, depth: u32, out: &mut Vec<CpEntry>) {
        if depth > 3 || out.len() >= MAX {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            // 点开头目录（.git/.svn/.idea/.xxx 等一切隐藏目录）与 node_modules 一律不进
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                if name == "classes" && depth >= 1 {
                    out.push(cp_entry(&p));
                    continue; // classes 目录本身作为条目，不再深入
                }
                walk(&p, depth + 1, out);
            } else if name.to_ascii_lowercase().ends_with(".jar") {
                out.push(cp_entry(&p));
            }
            if out.len() >= MAX {
                return;
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 0, &mut out);
    // 纯字典序：目录 D 的子条目共享前缀 "D/"，字典序下必然连续——
    // 前端选择面板按扫描顺序分组渲染，此顺序即分组顺序（旧版按路径长度排，
    // 不同目录的条目交错穿插，导致面板分组与条目展示错乱）
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

// ---------------- 启动前构建（可选功能） ----------------

/// 追加一行到日志（失败静默：日志写不进去不该拦住错误上报）
fn append_log_line(log_file: &Path, line: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_file) {
        use std::io::Write as _;
        let _ = f.write_all(line.as_bytes());
    }
}

/// 启动前构建：在服务工作目录同步执行 cfg.build_command，stdout/stderr 追加进服务日志。
/// 退出码非 0 或超时（cfg.build_timeout_secs 覆盖，默认 600 秒）→ kill 并返回 Err，
/// 调用方据此不启动服务。成功返回耗时秒数。
/// 设计为自由函数：CLI/GUI/一键启动共用 start_cfg 单点生效；不挂 Job Object
///（同步等待、随构建结束回收，工具进程退出最多遗留一个孤儿构建进程）。
pub fn run_build(cfg: &ServiceCfg, wd: Option<&Path>, log_file: &Path) -> Result<u64, String> {
    let command = cfg.build_command.trim();
    let parts = util::split_command(command);
    if parts.is_empty() {
        return Err("构建命令为空".into());
    }
    let mut cmd = Command::new(resolve_program(&parts[0]));
    cmd.args(&parts[1..]).stdin(Stdio::null());
    if let Some(wd) = wd {
        cmd.current_dir(wd);
    }
    for (k, v) in &cfg.env {
        cmd.env(k, v);
    }
    // 与服务启动一致：GUI 无控制台，构建命令（npm.cmd 经 cmd.exe）也不能弹黑窗
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = OpenOptions::new().create(true).append(true).open(log_file)
        .map_err(|e| format!("打开日志文件失败 {}: {}", log_file.display(), e))?;
    let err = OpenOptions::new().create(true).append(true).open(log_file)
        .map_err(|e| format!("打开日志文件失败 {}: {}", log_file.display(), e))?;
    cmd.stdout(Stdio::from(out));
    cmd.stderr(Stdio::from(err));

    let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
    append_log_line(log_file, &format!("\r\n[ServicePilot] {stamp} 启动前构建开始: {command}\r\n"));

    let timeout = cfg.build_timeout_secs.unwrap_or(600).max(1);
    let t0 = std::time::Instant::now();
    let mut child = cmd.spawn().map_err(|e| {
        let hint = if e.kind() == std::io::ErrorKind::NotFound {
            "（程序不存在或不在 PATH 中；mvn/npm 等批处理命令须写全路径，如 D:/Maven/bin/mvn.cmd，或将其目录加入系统 PATH 后重启本工具）"
        } else {
            ""
        };
        append_log_line(log_file, &format!("[ServicePilot] 构建命令启动失败: {e}{hint}\r\n"));
        format!("构建命令启动失败: {} {}", e, hint)
    })?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let secs = t0.elapsed().as_secs();
                return if status.success() {
                    append_log_line(log_file, &format!("[ServicePilot] 构建完成（耗时 {secs} 秒）\r\n"));
                    Ok(secs)
                } else {
                    let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "?".into());
                    append_log_line(log_file, &format!("[ServicePilot] 构建失败（退出码 {code}），服务不启动\r\n"));
                    Err(format!("启动前构建失败（退出码 {code}），服务未启动，详见日志"))
                };
            }
            Ok(None) => {
                if t0.elapsed().as_secs() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait(); // 回收，防僵尸
                    append_log_line(log_file, &format!("[ServicePilot] 构建超时（{timeout} 秒上限），服务不启动\r\n"));
                    return Err(format!("启动前构建超时（{timeout} 秒上限），服务未启动"));
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(e) => return Err(format!("构建进程等待失败: {e}")),
        }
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
                build_command: String::new(),
                build_timeout_secs: None,
                classpath: vec![],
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

#[cfg(all(test, windows))]
mod build_tests {
    use super::*;
    use crate::store::ServiceCfg;
    use std::collections::BTreeMap;

    fn build_cfg(command: &str, timeout: Option<u64>) -> ServiceCfg {
        ServiceCfg {
            id: "s".into(),
            name: "S".into(),
            command: "noop".into(),
            workdir: String::new(),
            env: BTreeMap::new(),
            port: None,
            depends_on: vec![],
            order: 0,
            wait_secs: None,
            build_command: command.into(),
            build_timeout_secs: timeout,
            classpath: vec![],
        }
    }

    fn tmp_log(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sp-build-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("svc.log")
    }

    #[test]
    fn start_cfg_fails_fast_when_port_busy() {
        // 端口被占：start_cfg 在 spawn 前快速失败（预检单点生效），不拉起进程
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tmp_log("busy");
        let mut mgr = Manager::new();
        let mut cfg = build_cfg("", None);
        cfg.port = Some(port);
        let key = ServiceKey::new("p-busy", "s");
        let e = mgr.start_cfg(&cfg, &dir, &key).unwrap_err();
        assert!(
            e.contains("启动前端口检测") && e.contains("占用"),
            "应报端口占用且在 spawn 前: {e}"
        );
        assert!(!mgr.running.contains_key(&key), "预检失败不应 spawn 进程");
        drop(listener);
        // 端口释放后不再报占用（command 程序不存在会报别的错，但绝不该是端口占用）
        let e2 = mgr.start_cfg(&cfg, &dir, &key).unwrap_err();
        assert!(!e2.contains("占用"), "端口已释放不应再报占用: {e2}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_build_success_returns_elapsed() {
        let log = tmp_log("ok");
        // 退出码 0 的最小构建命令
        let secs = run_build(&build_cfg("cmd /c exit 0", None), None, &log).unwrap();
        assert!(secs < 60);
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("启动前构建开始"), "日志应有构建头: {text}");
        assert!(text.contains("构建完成"), "日志应有完成标记: {text}");
        fs::remove_dir_all(log.parent().unwrap()).ok();
    }

    #[test]
    fn run_build_failure_reports_exit_code() {
        let log = tmp_log("fail");
        let e = run_build(&build_cfg("cmd /c exit 3", None), None, &log).unwrap_err();
        assert!(e.contains("退出码 3"), "错误应带退出码: {e}");
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("构建失败"), "日志应有失败标记: {text}");
        fs::remove_dir_all(log.parent().unwrap()).ok();
    }

    #[test]
    fn run_build_timeout_kills_and_errors() {
        let log = tmp_log("to");
        // 用无输出的慢命令（中文 Windows 的 ping 输出是 GBK，会污染 UTF-8 日志断言）；
        // Start-Sleep 30 秒，2 秒上限必触发超时杀
        let e = run_build(&build_cfg("powershell -Command Start-Sleep -s 30", Some(2)), None, &log).unwrap_err();
        assert!(e.contains("超时"), "错误应指明超时: {e}");
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("构建超时"), "日志应有超时标记: {text}");
        fs::remove_dir_all(log.parent().unwrap()).ok();
    }

    #[test]
    fn run_build_missing_program_errors_cleanly() {
        let log = tmp_log("nf");
        let e = run_build(&build_cfg("definitely-not-a-program-xyz", None), None, &log).unwrap_err();
        assert!(e.contains("程序不存在"), "错误应含 PATH 提示: {e}");
        fs::remove_dir_all(log.parent().unwrap()).ok();
    }

    #[test]
    fn scan_classpath_finds_jars_and_classes() {
        let dir = std::env::temp_dir().join(format!("sp-cpscan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("target/lib/deep")).unwrap();
        fs::create_dir_all(dir.join("target/classes")).unwrap();
        fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(dir.join(".hidden/lib")).unwrap();
        fs::create_dir_all(dir.join("a/b/c/d")).unwrap();
        fs::write(dir.join("target/lib/app.jar"), "12345").unwrap();
        fs::write(dir.join("target/lib/deep/x.jar"), "").unwrap();
        fs::write(dir.join("target/classes/.keep"), "").unwrap();
        fs::write(dir.join("root.jar"), "").unwrap();
        fs::write(dir.join("node_modules/pkg/skip.jar"), "").unwrap();
        fs::write(dir.join(".hidden/lib/secret.jar"), "").unwrap();
        fs::write(dir.join("a/b/c/d/toodeep.jar"), "").unwrap();
        fs::write(dir.join("README.txt"), "").unwrap();
        let got = scan_classpath(&dir);
        let paths = |v: &Vec<CpEntry>| v.iter().map(|e| e.path.clone()).collect::<Vec<_>>();
        let got = paths(&got);
        assert!(got.iter().any(|p| p.ends_with("root.jar")), "got={got:?}");
        assert!(got.iter().any(|p| p.ends_with("app.jar")), "got={got:?}");
        assert!(got.iter().any(|p| p.ends_with("x.jar")), "深度3可达: got={got:?}");
        assert!(got.iter().any(|p| p.ends_with("/classes")), "classes 目录入列: got={got:?}");
        assert!(!got.iter().any(|p| p.contains("node_modules")), "got={got:?}");
        assert!(!got.iter().any(|p| p.contains("/.hidden") || p.contains(".secret")), "点开头目录必须整树跳过: got={got:?}");
        assert!(!got.iter().any(|p| p.ends_with("toodeep.jar")), "深度4超出: got={got:?}");
        assert!(!got.iter().any(|p| p.ends_with(".txt")), "got={got:?}");
        // 全表字典序，且同目录条目必须连续（前端选择面板按此顺序分组渲染）
        assert!(got.windows(2).all(|w| w[0] <= w[1]), "必须字典序: got={got:?}");
        let dirname = |p: &str| p[..p.rfind('/').unwrap()].to_string();
        let mut prev: Option<String> = None;
        let mut seen: Vec<String> = Vec::new();
        for p in &got {
            let d = dirname(p);
            if prev.as_deref() != Some(d.as_str()) {
                assert!(!seen.contains(&d), "目录 {} 分组被打断: got={got:?}", d);
                seen.push(d.clone());
            }
            prev = Some(d);
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cp_entry_carries_metadata() {
        let dir = std::env::temp_dir().join(format!("sp-cpmeta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("a.jar");
        fs::write(&jar, b"hello world").unwrap();
        let e = cp_entry(&jar);
        assert_eq!(e.size, Some(11), "文件大小必须带出");
        assert!(e.mtime.is_some(), "修改时间必须带出");
        let classes = dir.join("classes");
        fs::create_dir_all(&classes).unwrap();
        let d = cp_entry(&classes);
        assert_eq!(d.size, None, "目录大小应为 None（仅文件有大小）");
        assert!(d.mtime.is_some());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_program_appends_extensions_per_path_dir() {        use std::ffi::OsStr;
        let dir = std::env::temp_dir().join(format!("sp-resolve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mvn.cmd"), "").unwrap();
        fs::write(dir.join("java.exe"), "").unwrap();
        // 同目录既有 x.cmd 又有 x.exe 时优先 .exe（原生程序优先于批处理包装）
        fs::write(dir.join("both.exe"), "").unwrap();
        fs::write(dir.join("both.cmd"), "").unwrap();
        let dir_str = dir.to_string_lossy().into_owned();
        let path_var = OsStr::new(dir_str.as_str());
        assert!(resolve_program_in("mvn", path_var).ends_with("mvn.cmd"));
        assert!(resolve_program_in("java", path_var).ends_with("java.exe"));
        assert!(resolve_program_in("both", path_var).ends_with("both.exe"));
        assert_eq!(resolve_program_in("nope", path_var), "nope");
        // 带扩展名/带路径分隔符的输入不做二次解析（调用方显式指定优先）
        assert_eq!(resolve_program_in("node.exe", path_var), "node.exe");
        assert_eq!(resolve_program_in("D:/x/mvn.cmd", path_var), "D:/x/mvn.cmd");
        fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sp-sync-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_state(dir: &Path, entries: &[(&str, u32)]) {
        let state = StateFile {
            running: entries
                .iter()
                .map(|(k, p)| StateEntry { key: k.to_string(), pid: *p, started_at: Local::now().to_rfc3339() })
                .collect(),
        };
        fs::write(state_path(dir), serde_json::to_string_pretty(&state).unwrap()).unwrap();
    }

    fn read_state_keys(dir: &Path) -> Vec<String> {
        let text = fs::read_to_string(state_path(dir)).unwrap();
        serde_json::from_str::<StateFile>(&text).unwrap().running.into_iter().map(|e| e.key).collect()
    }

    /// sync 收养 state.json 中存活的进程（用自身 PID 模拟存活）；死亡 PID 不收养
    #[test]
    fn sync_adopts_alive_skips_dead() {
        let dir = tmp_dir("adopt");
        let my_pid = std::process::id();
        write_state(&dir, &[("t/alive", my_pid), ("t/dead", 999_999_999)]);
        let mut mgr = Manager::new();
        let attached = mgr.sync(&dir);
        assert_eq!(attached.len(), 1, "只收养存活条目: {:?}", attached);
        assert!(attached[0].starts_with("t/alive"));
        assert!(mgr.running.contains_key(&ServiceKey::new("t", "alive")));
        let (st, pid, _) = mgr.state_of(&ServiceKey::new("t", "alive")).unwrap();
        assert!(matches!(st, RunState::Running));
        assert_eq!(pid, Some(my_pid));
        // 幂等：再次 sync 不重复收养、无新消息
        assert!(mgr.sync(&dir).is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    /// 收养条目进程死亡后，sync 标记 Exited 并从落盘清单剔除
    #[test]
    fn sync_marks_dead_adopted_as_exited() {
        let dir = tmp_dir("death");
        let my_pid = std::process::id();
        write_state(&dir, &[("t/ghost", my_pid)]);
        let mut mgr = Manager::new();
        mgr.sync(&dir);
        // 人为把 pid 换成必然不存在的值，模拟「收养后进程死亡」
        mgr.running.get_mut(&ServiceKey::new("t", "ghost")).unwrap().pid = 999_999_999;
        let attached = mgr.sync(&dir);
        assert!(attached.is_empty());
        let (st, _, _) = mgr.state_of(&ServiceKey::new("t", "ghost")).unwrap();
        assert!(matches!(st, RunState::Exited(_)), "死亡收养条目应标记 Exited");
        // persist 剔除死亡条目：state.json 收敛为空
        mgr.persist(&dir);
        assert!(read_state_keys(&dir).is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    /// persist 合并写：本端条目 + 另一端写入的存活外来条目都在；
    /// 死亡外来条目被过滤（本端 stop 后 pid 已死，不会复活）
    #[test]
    fn persist_merges_foreign_entries() {
        let dir = tmp_dir("merge");
        let my_pid = std::process::id();
        write_state(&dir, &[("t/foreign-alive", my_pid), ("t/foreign-dead", 999_999_999)]);
        let mut mgr = Manager::new();
        mgr.running.insert(
            ServiceKey::new("t", "mine"),
            Running { child: None, job: 0, pid: my_pid, started_at: Local::now(), exited: None },
        );
        mgr.persist(&dir);
        let keys = read_state_keys(&dir);
        assert!(keys.contains(&"t/mine".to_string()), "本端条目必须在");
        assert!(keys.contains(&"t/foreign-alive".to_string()), "存活外来条目必须保留");
        assert!(!keys.contains(&"t/foreign-dead".to_string()), "死亡外来条目必须过滤");
        fs::remove_dir_all(&dir).ok();
    }

    /// stop 移除自身条目后 persist 不影响外来条目（跨端互不抹除的核心保证）
    #[test]
    fn stop_own_keeps_foreign_via_merge() {
        let dir = tmp_dir("stopmerge");
        let my_pid = std::process::id();
        write_state(&dir, &[("t/foreign", my_pid)]);
        let mut mgr = Manager::new();
        mgr.running.insert(
            ServiceKey::new("t", "mine"),
            Running { child: None, job: 0, pid: my_pid, started_at: Local::now(), exited: None },
        );
        mgr.persist(&dir);
        // 模拟 stop：移除自身条目 + 记入保护期（真实 stop() 两者都做；
        // 若漏掉保护期记忆，本进程 pid 存活会被合并逻辑复活刚停的条目）
        mgr.running.remove(&ServiceKey::new("t", "mine"));
        mgr.recently_stopped.insert(ServiceKey::new("t", "mine"), Instant::now());
        mgr.persist(&dir);
        let keys = read_state_keys(&dir);
        assert_eq!(keys, vec!["t/foreign".to_string()]);
        fs::remove_dir_all(&dir).ok();
    }

    /// 空配置也能走通 sync（state.json 不存在时静默返回）
    #[test]
    fn sync_without_state_file_is_noop() {
        let dir = tmp_dir("noop");
        let mut mgr = Manager::new();
        assert!(mgr.sync(&dir).is_empty());
        // _running 字段访问兜底（BTreeMap 引用防 unused 警告）
        let _ = mgr.running.keys().count();
        fs::remove_dir_all(&dir).ok();
    }
}
