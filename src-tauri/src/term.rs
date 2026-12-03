//! 终端会话代理执行：CMD / PowerShell / Bash / sh 多会话管理、命令提交、
//! 实时流式输出（stdout/stderr 事件推送）、执行状态与退出码、进程树中断。
//!
//! 会话是「逻辑终端」（无 PTY）：每条命令按会话类型经对应 shell 一次性执行
//! （cmd /C、powershell -Command、bash -c、sh -c），各 shell 的语法差异在
//! 后端归一——cd 类命令被拦截改写会话工作目录（目录在会话内持久）。
//! 输出经双读线程 → 合流通道 → 批量 emit `term://line` 实时推送前端；
//! 历史按 seq 保留（上限 LINE_CAP），前端用 term_read 增量回放补齐。
//! 终止复用 manager::jobctl 的 Job Object 整树杀 + taskkill 兜底。

use serde::Serialize;
use std::collections::VecDeque;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter as _};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use servicepilot::manager::jobctl;
use servicepilot::util::decode_smart;

use crate::gitbash;
use crate::termpath;

/// 每会话历史行上限（超出丢弃最旧；seq 不回退，前端按 seq 去重）
const LINE_CAP: usize = 1000;
/// flush 心跳间隔（输出稀疏时也有 ≤120ms 的流式延迟）
const FLUSH_TICK: Duration = Duration::from_millis(120);
/// 批量落档阈值：pending 达到该条数立即 flush。修复 flush 饥饿——
/// recv_timeout 只要 120ms 内来一条就走 Ok 分支，进度类命令的 \r 快照以
/// 20~60 条/秒持续到达时 Timeout 分支永不触发，若仅靠超时 flush，
/// 输出会全程积压到命令结束才一次性落档（前端看不到任何进度）
const FLUSH_MAX: usize = 100;

/// 收档后 drop master 触发 conhost 尾部冲刷，排空通道的等待上限
const DRAIN_DEADLINE: Duration = Duration::from_millis(1500);
/// 子进程退出后的收尾宽限窗：等 ConPTY 尾随输出（提示符/颜色复位序列）全部送达 pump
const EXIT_GRACE: Duration = Duration::from_millis(600);

// ---------------- 终端类型 ----------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Cmd,
    PowerShell,
    Bash,
    Sh,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Cmd => "CMD",
            Kind::PowerShell => "PowerShell",
            Kind::Bash => "Bash",
            Kind::Sh => "sh",
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Cmd => "cmd",
            Kind::PowerShell => "powershell",
            Kind::Bash => "bash",
            Kind::Sh => "sh",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "cmd" => Some(Kind::Cmd),
            "powershell" => Some(Kind::PowerShell),
            "bash" => Some(Kind::Bash),
            "sh" => Some(Kind::Sh),
            _ => None,
        }
    }
    /// 命令行包装：把用户命令按终端类型交给正确的 shell（语法差异归一）。
    /// cmd 前置 chcp 65001 统一输出编码（& 链尾生效，退出码仍取用户命令）；
    /// PowerShell 前置 UTF-8 输出编码、尾置 $LASTEXITCODE 透传（原生命令退出码保真）
    fn wrap(self, cmd: &str) -> (&'static str, Vec<String>) {
        match self {
            Kind::Cmd => ("cmd", vec!["/C".into(), format!("chcp 65001>nul & {}", cmd)]),
            Kind::PowerShell => (
                "powershell",
                vec![
                    "-NoLogo".into(),
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-ExecutionPolicy".into(),
                    "Bypass".into(),
                    "-Command".into(),
                    format!(
                        "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {}; if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}",
                        cmd
                    ),
                ],
            ),
            Kind::Bash => ("bash", vec!["-c".into(), cmd.to_string()]),
            Kind::Sh => ("sh", vec!["-c".into(), cmd.to_string()]),
        }
    }
}

// ---------------- 数据模型 ----------------

/// 一行输出。stream：out=标准输出 | err=错误输出 | sys=终端系统消息（命令回显/目录切换等）。
/// cr=true 表示本行是「\r 回车原地刷新」快照：前端应替换最后一行输出而非追加新行
/// （进度条/构建进度这类单行持续更新；历史中连续 cr 行合并为最新状态，重放终态一致）
#[derive(Clone, Serialize)]
pub struct TermLine {
    pub seq: u64,
    pub stream: String,
    pub text: String,
    pub cr: bool,
}

struct Run {
    command: String,
    pid: u32,
    started_at: Instant,
    started_ms: i64,
    killed: Arc<AtomicBool>,
    /// Ctrl+C 软信号已发送（再次 Ctrl+C 升级为硬杀）
    ctrl_sent: Arc<AtomicBool>,
    /// Ctrl+C 已按次数：1 = 软信号；≥2 = 升级硬杀（确定性升级，不依赖写入是否成功）
    ctrl_count: usize,
    /// ConPTY 输入写入端：Ctrl+C = 写 0x03（真实键盘同路径）
    pty_in: Arc<Mutex<Option<Box<dyn std::io::Write + Send>>>>,
    /// 管理员提权运行（无 PTY：无法 Ctrl+C 注入；普通权限强杀可能被拒绝）
    elevated: bool,
}

#[derive(Clone, Serialize)]
pub struct RunDto {
    pub seq: u64,
    pub command: String,
    pub pid: u32,
    pub started_ms: i64,
}

#[derive(Clone, Serialize)]
pub struct LastDto {
    pub seq: u64,
    pub command: String,
    /// success | failed | killed
    pub state: String,
    pub exit_code: Option<i32>,
    pub ms: u64,
}

/// 路径补全候选项：name 为文件/目录名，is_dir 标记类型（cd 仅返回目录）
#[derive(Serialize, Clone)]
pub struct PathEntry {
    pub name: String,
    pub is_dir: bool,
}

#[derive(Serialize, Clone)]
pub struct SessionDto {
    pub id: u64,
    pub name: String,
    pub kind: String,
    pub workdir: String,
    /// 绑定的项目 id（项目终端会话非 None；普通会话 None）
    pub proj_id: Option<String>,
    /// 管理员模式：本会话命令经 UAC 提权执行
    pub elevated: bool,
    pub running: Option<RunDto>,
    pub last: Option<LastDto>,
    /// 下一个待分配 seq（前端增量回放起点）
    pub head: u64,
    pub exec_count: u64,
}

#[derive(Serialize, Clone)]
pub struct ReadDto {
    pub head: u64,
    pub lines: Vec<TermLine>,
}

#[derive(Serialize, Clone)]
pub struct LineEvent {
    pub sid: u64,
    pub lines: Vec<TermLine>,
}

#[derive(Serialize, Clone)]
struct DoneEvent {
    sid: u64,
    seq: u64,
    state: String,
    exit_code: Option<i32>,
    ms: u64,
}

pub struct Session {
    id: u64,
    name: String,
    kind: Kind,
    workdir: String,
    /// 绑定的项目 id（项目终端：一个项目固定对应一个会话，重复打开复用）
    proj_id: Option<String>,
    /// 管理员模式：提交命令经 UAC 提权执行（runas + wrapper 脚本 + 临时文件流式）
    elevated: bool,
    lines: VecDeque<TermLine>,
    next_seq: u64,
    run: Option<Run>,
    last: Option<LastDto>,
    exec_count: u64,
}

impl Session {
    fn push_line(&mut self, stream: &str, text: String, cr: bool) -> TermLine {
        // 高频原地刷新合并：连续 cr 快照在历史里只保留最新状态（弹掉上一条 cr 行再压入），
        // 环形历史不因进度刷屏膨胀，重放（term_read since=0）按序应用得到相同终态；
        // seq 仍单调递增，前端按 seq 去重不受影响。上一条是普通行/sys 行时不合并——
        // cr 语义只覆盖「当前行」，跨行不回溯
        if cr && matches!(self.lines.back(), Some(l) if l.cr) {
            self.lines.pop_back();
        }
        let line = TermLine { seq: self.next_seq, stream: stream.to_string(), text, cr };
        self.next_seq += 1;
        self.lines.push_back(line.clone());
        while self.lines.len() > LINE_CAP {
            self.lines.pop_front();
        }
        line
    }
    fn dto(&self) -> SessionDto {
        SessionDto {
            id: self.id,
            name: self.name.clone(),
            kind: self.kind.as_str().to_string(),
            workdir: self.workdir.clone(),
            proj_id: self.proj_id.clone(),
            elevated: self.elevated,
            running: self.run.as_ref().map(|r| RunDto {
                seq: 0,
                command: r.command.clone(),
                pid: r.pid,
                started_ms: r.started_ms,
            }),
            last: self.last.clone(),
            head: self.next_seq,
            exec_count: self.exec_count,
        }
    }
}

/// 终端会话集线器：AppState 持 Arc<Mutex<TermHub>>，输出收尾线程经同一把锁写历史
pub struct TermHub {
    next_id: u64,
    sessions: Vec<Session>,
}

impl TermHub {
    pub fn new() -> TermHub {
        TermHub { next_id: 1, sessions: vec![] }
    }

    fn session(&self, id: u64) -> Result<&Session, String> {
        self.sessions
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("未找到终端会话 #{id}（可能已被关闭）"))
    }

    fn session_mut(&mut self, id: u64) -> Result<&mut Session, String> {
        self.sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("未找到终端会话 #{id}（可能已被关闭）"))
    }

    pub fn list(&self) -> Vec<SessionDto> {
        self.sessions.iter().map(|s| s.dto()).collect()
    }

    /// 供前端补全：列出会话工作目录下的下级条目，按输入片段（可含路径前缀，如
    /// `.\sr`、`src/`）过滤——末段前缀匹配优先，零命中时退化为包含匹配，上限 20 个。
    ///
    /// 目录识别规则：
    /// - 片段为空 → 以会话工作目录为基准，列出全部子项；
    /// - 片段以 `\` 或 `/` **结尾** → 整体视为一个目录（前缀为空），列出该目录的全部子项
    ///   （即「路径以反斜杠结尾 ⇒ 结果视为目录」）；
    /// - 其余情况 → 按最后一个分隔符拆出父目录与待匹配末段。
    ///
    /// dirs_only=true（cd 类命令）只列目录；false（`.\`、ls/cp/mv 等）目录与文件都列，
    /// 目录在前、文件在后，类型判断以真实磁盘条目（`is_dir()`）为准
    pub fn list_children(&self, id: u64, frag: &str, dirs_only: bool) -> Result<Vec<PathEntry>, String> {
        let s = self.session(id)?;
        if s.workdir.trim().is_empty() {
            return Ok(vec![]);
        }
        let frag = frag.trim();
        // 片段拆分：以分隔符结尾 ⇒ 整段是目录（前缀为空）；否则拆出父目录与待匹配末段
        let (parent, prefix) = if frag.is_empty() {
            ("", "")
        } else if frag.ends_with('\\') || frag.ends_with('/') {
            (frag, "")
        } else {
            match frag.rsplit_once(['\\', '/']) {
                Some((p, f)) => (p, f),
                None => ("", frag),
            }
        };
        let base = if parent.is_empty() {
            std::path::PathBuf::from(s.workdir.trim())
        } else {
            resolve_cd_target(&s.workdir, parent)
        };
        let pl = prefix.to_lowercase();
        let mut dirs: Vec<String> = Vec::new();
        let mut files: Vec<String> = Vec::new();
        let mut d_contains: Vec<String> = Vec::new();
        let mut f_contains: Vec<String> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&base) {
            for e in rd.flatten() {
                let is_dir = e.path().is_dir();
                if dirs_only && !is_dir {
                    continue;
                }
                let name = e.file_name().to_string_lossy().to_string();
                let nl = name.to_lowercase();
                let (exact, contains) = if is_dir { (&mut dirs, &mut d_contains) } else { (&mut files, &mut f_contains) };
                if pl.is_empty() || nl.starts_with(&pl) {
                    exact.push(name);
                } else if nl.contains(&pl) {
                    contains.push(name);
                }
            }
        }
        // 组内：前缀命中优先于包含命中，再按字典序（不分大小写）；目录恒排在文件之前
        let mut out: Vec<PathEntry> = Vec::new();
        for (exact, contains, is_dir) in [
            (&mut dirs, &mut d_contains, true),
            (&mut files, &mut f_contains, false),
        ] {
            exact.sort_by_key(|a| a.to_lowercase());
            contains.sort_by_key(|a| a.to_lowercase());
            if exact.is_empty() {
                exact.extend(contains.iter().cloned());
            }
            out.extend(exact.iter().map(|n| PathEntry { name: n.clone(), is_dir }));
        }
        out.truncate(20);
        Ok(out)
    }

    pub fn create(&mut self, name: &str, kind: Kind, workdir: &str) -> Result<SessionDto, String> {
        self.create_bound(name, kind, workdir, None)
    }

    fn create_bound(
        &mut self,
        name: &str,
        kind: Kind,
        workdir: &str,
        proj_id: Option<&str>,
    ) -> Result<SessionDto, String> {
        let workdir = workdir.trim().to_string();
        if !workdir.is_empty() && !std::path::Path::new(&workdir).is_dir() {
            return Err(format!("工作目录不存在: {workdir}"));
        }
        // Bash 会话：创建时就校验 Git Bash 配置，避免每条命令执行时才失败
        if kind == Kind::Bash {
            bash_program()?;
        } else {
            // 其他终端：配置了自定义可执行路径时创建即校验（无效路径明确报错）
            termpath::configured(kind.as_str())?;
        }
        let id = self.next_id;
        self.next_id += 1;
        let name = if name.trim().is_empty() {
            format!("终端 {}", id)
        } else {
            name.trim().to_string()
        };
        let mut s = Session {
            id,
            name,
            kind,
            workdir,
            proj_id: proj_id.map(|p| p.to_string()),
            elevated: false,
            lines: VecDeque::new(),
            next_seq: 1,
            run: None,
            last: None,
            exec_count: 0,
        };
        s.push_line("sys", format!("[终端] 会话已创建（{}）", kind.label()), false);
        self.sessions.push(s);
        Ok(self.session(id).unwrap().dto())
    }

    /// 项目终端：一个项目固定对应一个会话（幂等复用）。已存在则原样返回，
    /// 否则按默认终端类型 + 项目工作空间目录创建。返回 (会话, 是否新建)。
    pub fn open_for_project(
        &mut self,
        proj_id: &str,
        proj_name: &str,
        kind: Kind,
        workdir: &str,
    ) -> Result<(SessionDto, bool), String> {
        let workdir = workdir.trim().to_string();
        if !workdir.is_empty() && !std::path::Path::new(&workdir).is_dir() {
            return Err(format!("项目工作空间目录不存在: {workdir}"));
        }
        if let Some(s) = self.sessions.iter().find(|s| s.proj_id.as_deref() == Some(proj_id)) {
            return Ok((s.dto(), false));
        }
        let name = format!("📁 {}", proj_name.trim());
        let dto = self.create_bound(&name, kind, &workdir, Some(proj_id))?;
        Ok((dto, true))
    }

    pub fn remove(&mut self, id: u64) -> Result<(), String> {
        if self.session(id)?.run.is_some() {
            return Err("会话有命令正在执行，请先中断".into());
        }
        let pos = self.sessions.iter().position(|s| s.id == id).unwrap();
        self.sessions.remove(pos);
        Ok(())
    }

    /// 切换会话的管理员模式（执行中禁止切换）。生效后写入一条系统消息即时提示
    pub fn set_elevated(&mut self, id: u64, on: bool, app: &AppHandle) -> Result<SessionDto, String> {
        let s = self.session_mut(id)?;
        if s.run.is_some() {
            return Err("命令执行中，请等待完成或先中断再切换管理员模式".into());
        }
        if s.elevated != on {
            s.elevated = on;
            let label = if on {
                "已开启管理员模式：后续命令将以管理员权限执行（每条命令触发 UAC 确认，取消授权则命令不执行）"
            } else {
                "已关闭管理员模式：后续命令恢复普通权限执行"
            };
            let line = s.push_line("sys", format!("[终端] {label}"), false);
            let _ = app.emit("term://line", LineEvent { sid: id, lines: vec![line] });
        }
        Ok(s.dto())
    }

    pub fn update(
        &mut self,
        id: u64,
        name: &str,
        kind: Kind,
        workdir: &str,
        app: &AppHandle,
    ) -> Result<SessionDto, String> {
        let workdir = workdir.trim().to_string();
        if !workdir.is_empty() && !std::path::Path::new(&workdir).is_dir() {
            return Err(format!("工作目录不存在: {workdir}"));
        }
        let s = self.session_mut(id)?;
        if s.run.is_some() {
            return Err("会话有命令正在执行，请先中断再编辑".into());
        }
        if !name.trim().is_empty() {
            s.name = name.trim().to_string();
        }
        s.kind = kind;
        s.workdir = workdir;
        let line = s.push_line("sys", format!("[终端] 会话配置已更新（{}）", kind.label()), false);
        let _ = app.emit("term://line", LineEvent { sid: id, lines: vec![line] });
        Ok(s.dto())
    }

    pub fn clear(&mut self, id: u64) -> Result<(), String> {
        self.session_mut(id)?.lines.clear();
        Ok(())
    }

    /// 向会话追加系统消息（按换行拆分成多行），返回追加的行供调用方 emit 事件
    pub fn push_sys_lines(&mut self, id: u64, text: &str) -> Vec<TermLine> {
        if let Ok(s) = self.session_mut(id) {
            text.lines().map(|l| s.push_line("sys", l.to_string(), false)).collect()
        } else {
            Vec::new()
        }
    }

    pub fn read_since(&self, id: u64, since: u64) -> Result<ReadDto, String> {
        let s = self.session(id)?;
        let lines: Vec<TermLine> = s.lines.iter().filter(|l| l.seq > since).cloned().collect();
        Ok(ReadDto { head: s.next_seq, lines })
    }

    /// 中断：taskkill 整树强杀。状态由收尾线程落为 killed
    pub fn kill(&mut self, id: u64) -> Result<String, String> {
        let s = self.session_mut(id)?;
        let run = s.run.as_mut().ok_or("当前没有执行中的命令")?;
        if run.killed.load(Ordering::SeqCst) {
            return Err("中断信号已发送，等待进程退出…".into());
        }
        run.killed.store(true, Ordering::SeqCst);
        run.pty_in.lock().unwrap().take(); // 关闭 PTY 输入
        let pid = run.pid;
        let elevated = run.elevated;
        // 整树强杀（ConPTY 内的进程树，taskkill /T 逐层终止）
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .creation_flags(0x0800_0000)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-9", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        for _ in 0..10 {
            if !jobctl::pid_alive(pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(if elevated {
            format!("已尝试强制终止 PID {pid}（管理员权限进程可能拒绝普通权限应用的终止请求；若仍在运行请等待其自然结束）")
        } else {
            format!("已终止 PID {pid}，状态将更新为「已终止」")
        })
    }

    /// Ctrl+C：先内核直投 CTRL_C_EVENT（AttachConsole + GenerateConsoleCtrlEvent），
    /// 失败退回 ConPTY 0x03 键入。第二次 Ctrl+C 升级为 taskkill 整树硬杀。
    pub fn ctrl_c(&mut self, id: u64) -> Result<String, String> {
        let s = self.session_mut(id)?;
        let run = s.run.as_mut().ok_or("当前没有执行中的命令")?;
        if run.killed.load(Ordering::SeqCst) {
            return Err("中断信号已发送，等待进程退出…".into());
        }
        if run.elevated {
            return Err(
                "管理员权限命令无 PTY 通道，无法发送 Ctrl+C；请用「■ 中断」尝试强制终止，或等待其自然结束".into(),
            );
        }
        run.ctrl_count += 1;
        let pid = run.pid;
        // 第二次 Ctrl+C = 确定性升级硬杀（进程忽略软信号时的唯一兜底出口）
        if run.ctrl_count >= 2 {
            return self.kill(id).map(|m| format!("再次 Ctrl+C：已强制终止进程树。{m}"));
        }
        run.ctrl_sent.store(true, Ordering::SeqCst);

        // 通道 1（首选）：内核直投——不依赖客户端 console mode，进程树内 console 应用
        // （node/java/ping 等）都会收到 SIGINT 语义的 CTRL_C_EVENT，退出钩子正常触发。
        // 非 Windows 编译目标无 console_win，恒为 false（走通道 2）
        #[cfg(windows)]
        let mut delivered = console_win::send_ctrl_c_event(pid);
        #[cfg(not(windows))]
        let mut delivered = false;
        // 通道 2（兜底）：向 ConPTY 输入写 0x03——真实键盘同路径，conhost 翻译为 Ctrl+C；
        // 依赖客户端 ENABLE_PROCESSED_INPUT，关闭 processed input 的程序收不到
        if !delivered {
            let write = {
                let mut slot = run.pty_in.lock().unwrap();
                match slot.as_mut() {
                    Some(w) => std::io::Write::write_all(w, &[0x03])
                        .and_then(|_| std::io::Write::flush(w))
                        .map(|_| slot.take()),
                    None => Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "pty closed",
                    )),
                }
            };
            delivered = write.is_ok();
        }
        if delivered {
            Ok(format!(
                "已向 PID {pid} 发送 Ctrl+C，等待进程优雅退出——应用的退出钩子会正常触发；\
若持续未退出，可再次按 Ctrl+C 或用「■ 中断」强制终止"
            ))
        } else {
            Err("Ctrl+C 发送失败（PTY 已关闭），请用「中断」强制终止".into())
        }
    }

    /// 软中断看门狗：Ctrl+C 已发送但进程仍未退出且未被强杀 → 推系统行提示升级手段。
    /// 返回是否推送了提示（main.rs 侧延迟 8s 调用）。
    pub fn warn_stuck_interrupt(&mut self, id: u64, app: &AppHandle) -> bool {
        let stuck = {
            let Ok(s) = self.session(id) else { return false };
            let Some(r) = &s.run else { return false };
            r.ctrl_sent.load(Ordering::SeqCst) && !r.killed.load(Ordering::SeqCst)
        };
        if !stuck {
            return false;
        }
        let lines = self.push_sys_lines(
            id,
            "[终端] 进程未响应 Ctrl+C：可再次按 Ctrl+C（升级为强制终止）或点「■ 中断」终止整棵进程树",
        );
        let _ = app.emit("term://line", LineEvent { sid: id, lines });
        true
    }
}

/// 提交命令到指定会话执行（自由函数：需要把 hub 的 Arc 克隆进收尾线程，
/// 故不能做成 &mut self 方法）。cd 类命令拦截改写会话目录；输出/完成经事件推送
pub fn submit(
    hub: &Arc<Mutex<TermHub>>,
    id: u64,
    command: &str,
    app: &AppHandle,
) -> Result<String, String> {
    let cmd = command.trim().to_string();
    if cmd.is_empty() {
        return Err("命令不能为空".into());
    }
    let mut h = hub.lock().unwrap();
    let s = h.session_mut(id)?;
    if let Some(r) = &s.run {
        return Err(format!(
            "上一条命令仍在执行中（PID {}），请等待完成或先「中断」",
            r.pid
        ));
    }
    let kind = s.kind;
    // cd 拦截：目录在会话内持久，等价于真终端里的 cd 效果（各 shell 语法差异在此归一）
    if let Some(target) = parse_cd(kind, &cmd) {
        let dir = match target {
            Some(p) => p,
            // cmd 的裸 cd 是打印当前目录；PowerShell/sh 的裸 cd 回 home
            None if kind == Kind::Cmd => {
                let wd = s.workdir.clone();
                let text = if wd.is_empty() { "（默认）".to_string() } else { wd };
                let line = s.push_line("sys", format!("[终端] 当前目录: {text}"), false);
                s.exec_count += 1;
                let _ = app.emit("term://line", LineEvent { sid: id, lines: vec![line] });
                return Ok("已显示当前目录".into());
            }
            None => home_dir().ok_or("无法定位用户主目录")?,
        };
        let path = resolve_cd_target(&s.workdir, &dir);
        if !path.is_dir() {
            let cur = if s.workdir.is_empty() { "（默认）" } else { &s.workdir };
            return Err(format!("目录不存在: {dir}（当前目录: {cur}）"));
        }
        let abs = std::fs::canonicalize(path)
            .map(|p| p.to_string_lossy().trim_start_matches(r"\\?\").to_string())
            .unwrap_or_else(|_| dir.clone());
        s.workdir = abs.clone();
        s.exec_count += 1;
        let line = s.push_line("sys", format!("[终端] 工作目录 → {abs}"), false);
        let _ = app.emit("term://line", LineEvent { sid: id, lines: vec![line] });
        return Ok(format!("工作目录已切换为 {abs}"));
    }

    // 命令回显带真实提示符（贴近 cmd / PowerShell / sh 原生观感）
    let prompt = match kind {
        Kind::Cmd => format!("{}>", s.workdir),
        Kind::PowerShell => format!("PS {}>", s.workdir),
        Kind::Bash | Kind::Sh => format!("{} $", s.workdir),
    };
    let echo = s.push_line("sys", format!("{prompt} {cmd}"), false);
    let echo_seq = echo.seq;
    let _ = app.emit("term://line", LineEvent { sid: id, lines: vec![echo] });

    let wd = s.workdir.clone();
    // 管理员模式：提权进程无法挂入当前用户的 ConPTY，走独立管线
    //（ShellExecute runas + wrapper 脚本 + 临时文件流式回传）
    if s.elevated {
        drop(h); // 提权路径自持锁：先释放，避免与 watcher 线程死锁
        return run_elevated(hub, id, &cmd, kind, &wd, echo_seq, app);
    }

    let (pty_in, child, pty_out, pty_master) =
        spawn_shell_pty(kind, &cmd, &wd).map_err(|e| {
            let msg = format!("启动失败: {e}");
            let line = s.push_line("err", msg.clone(), false);
            s.exec_count += 1;
            s.last = Some(LastDto {
                seq: echo_seq,
                command: cmd.clone(),
                state: "failed".into(),
                exit_code: None,
                ms: 0,
            });
            let _ = app.emit("term://line", LineEvent { sid: id, lines: vec![line] });
            msg
        })?;

    let pid = child.process_id().unwrap_or(0);
    let killed = Arc::new(AtomicBool::new(false));
    let ctrl_sent = Arc::new(AtomicBool::new(false));
    let started_at = Instant::now();
    s.run = Some(Run {
        command: cmd.clone(),
        pid,
        started_at,
        started_ms: chrono::Local::now().timestamp_millis(),
        killed: killed.clone(),
        ctrl_sent: ctrl_sent.clone(),
        pty_in: Arc::new(Mutex::new(Some(pty_in))),
        ctrl_count: 0,
        elevated: false,
    });
    s.exec_count += 1;
    let name = s.name.clone();

    // 输出管线：ConPTY 单输出流（stdout/stderr 已在 PTY 内合流，PS/cmd 错误自带 ANSI 颜色）
    // → 读线程 → 合流通道 → 收尾线程（批量 flush + 等退出 + 落状态）
    let (tx, rx) = mpsc::channel::<(u8, String, bool)>();
    pump(pty_out, b'o', tx.clone());
    drop(tx); // 读线程持有克隆，全部退出后通道断开 → 收尾线程收档

    let hub2 = hub.clone();
    let app2 = app.clone();
    let cmd2 = cmd.clone();
    let killed2 = killed.clone();
    let ctrl2 = ctrl_sent.clone();
    // pty_master 随收尾线程持有（传入 finalize 内部）：命令结束后先收档、
    // 再 drop master 触发 conhost 尾部冲刷并排空通道，最后落状态
    std::thread::spawn(move || {
        finalize(rx, child, hub2, id, echo_seq, cmd2, killed2, ctrl2, app2, pty_master);
    });

    Ok(format!("已提交到 {} 会话「{name}」(PID {pid})", kind.label()))
}

// ---------------- 内部实现 ----------------

/// 输出行边界种类（配合光标行号追踪）：
/// - Cr / Erase / Move：「原地刷新」语义——当前行快照送出后，后续内容**替换**该行
///   （进度条/构建进度的单行持续更新）
/// - Lf：行结束，内容落档为独立行
/// - Clear：光标**跨行**移动（绝对定位到新行/清屏）——当前行落档，后续内容**开新行追加**
/// - Up：相对行移动（上/下 n 行）——当前行有内容则落档；无内容则保留替换链
///   （conhost 重绘上一行时先 `\x1b[1A` 再擦写，重写的正是刚快照过的那一行）
#[derive(Debug, PartialEq, Eq)]
enum Bound {
    Cr,
    Lf,
    Erase,
    Clear,
    Up,
    Move,
}

/// 在字节流中找下一个输出边界，同时维护光标行号（`row`：0 基，初始 -1 表示未知）。
///
/// ConPTY（conhost VT 渲染器）按**行粒度**重绘屏幕：整行内容变化时先移动光标到目标行
/// 再重写整行，移动方式混合使用绝对定位与相对移动——若只认 `\r`/`\n`，重绘的多行文本
/// 会串进同一个累积缓冲（**本应换行的输出被合并成一条线**，已显示的行被替换链吞掉）。
/// 因此以下序列都按行边界处理：
/// - `\r` / `\n`：基础行边界
/// - `\x1b[K`（擦行）、`\x1b[G`（列定位，重写起点）→ **Erase**：该行将被重写
/// - `\x1b[A`/`\x1b[B`（上/下移 n 行）、`\x1b[E`/`\x1b[F`（下/上行首）→ **Up**
/// - `\x1b[H`/`\x1b[f`（绝对定位）：目标行 ≠ 当前行 → **Clear**；目标行相同 → **Move**
///   （同一行的整行重绘，替换语义，进度刷新不断流）
/// - `\x1b[J`（清屏）→ **Clear**
/// 列内定位（`\x1b[nC`/`\x1b[nD`/`\x1b[?25h` 等）与 SGR 不是边界，跳过。
/// 返回 (起点, 终点排他, 种类)；ESC 序列被截断（尾部悬空）时返回 None 等待更多字节。
fn find_boundary(raw: &[u8], row: &mut i64) -> Option<(usize, usize, Bound)> {
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'\r' => return Some((i, i + 1, Bound::Cr)),
            b'\n' => {
                *row += 1;
                return Some((i, i + 1, Bound::Lf));
            }
            0x1b if i + 1 < raw.len() && raw[i + 1] == b'[' => {
                // CSI：参数字节 0x30-0x3F，中间字节 0x20-0x2F，最终字节 0x40-0x7E
                let mut j = i + 2;
                while j < raw.len() && (0x20..=0x3f).contains(&raw[j]) {
                    j += 1;
                }
                if j >= raw.len() {
                    return None; // 序列被截断，等下一个读块补齐
                }
                let final_b = raw[j];
                let params = std::str::from_utf8(&raw[i + 2..j]).unwrap_or("");
                let n = || {
                    params
                        .trim_start_matches('?')
                        .parse::<u32>()
                        .unwrap_or(1)
                        .max(1) as i64
                };
                match final_b {
                    b'K' | b'G' => {
                        // Erase in Line / CHA：该行将被重写 → 替换语义边界
                        return Some((i, j + 1, Bound::Erase));
                    }
                    b'A' => {
                        *row -= n();
                        return Some((i, j + 1, Bound::Up));
                    }
                    b'B' => {
                        *row += n();
                        return Some((i, j + 1, Bound::Up));
                    }
                    b'E' => {
                        *row += n();
                        return Some((i, j + 1, Bound::Up));
                    }
                    b'F' => {
                        *row -= n();
                        return Some((i, j + 1, Bound::Up));
                    }
                    b'H' | b'f' => {
                        // CUP/HVP：(行, 列)。目标行 ≠ 当前行 → 跨行 → Clear；同行 → Move
                        let mut it = params.trim_start_matches('?').split(';');
                        let r = it.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(1).max(1);
                        let new_row = r - 1;
                        if new_row != *row {
                            *row = new_row;
                            return Some((i, j + 1, Bound::Clear));
                        }
                        return Some((i, j + 1, Bound::Move));
                    }
                    b'J' => {
                        // Erase in Display：屏幕内容被清 → 当前行落档，后续内容开新行
                        return Some((i, j + 1, Bound::Clear));
                    }
                    _ => {}
                }
                i = j + 1; // 非边界序列（SGR/C/D/私有模式等）：整体跳过，继续扫描
            }
            0x1b => {
                i += 2; // 非 CSI 转义（OSC 等单/双字节开头）：跳过 ESC 与类型字节
            }
            _ => i += 1,
        }
    }
    None
}

/// 从行文本中剥离**非 SGR** 的 CSI 序列（光标移动/绝对定位/擦屏/模式设置等，最终字节 ≠ 'm'）。
/// 行式输出模型下这些序列没有可表达的含义；若不剥离，ConPTY 重绘夹带的光标序列会混进
/// 快照文本，前端剥离后渲染成空内容，把正在展示的进度行“替换没了”（闪现即消失）。
/// SGR（`\x1b[...m`，颜色/样式）保留，由前端转成带样式的 span。
/// ESC 不会出现在 UTF-8/GBK 多字节序列内部（GBK 尾字节 ≥0x40），按字节扫描是安全的。
fn strip_cursor_csi(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == 0x1b && i + 1 < b.len() && b[i + 1] == b'[' {
            let mut j = i + 2;
            while j < b.len() && (0x20..=0x3f).contains(&b[j]) {
                j += 1;
            }
            if j < b.len() {
                if b[j] == b'm' {
                    out.extend_from_slice(&b[i..=j]); // SGR：保留
                }
                i = j + 1; // 其余 CSI：整体丢弃（含最终字节）
                continue;
            }
            // 序列截断（理论不会出现：截断序列在 find_boundary 已挡住）：原样保留尾部
            out.extend_from_slice(&b[i..]);
            break;
        }
        let step = if b[i] < 0x80 { 1 } else { utf8_char_len(b[i]) };
        let end = (i + step).min(b.len());
        out.extend_from_slice(&b[i..end]);
        i = end;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// UTF-8 首字节对应的字符总长度（非法首字节按 1 处理）
fn utf8_char_len(first: u8) -> usize {
    match first {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    }
}

/// 读线程：字节级增量读取，按「输出边界」切分。边界包括 `\r`、`\n`，以及擦行/回行首的
/// CSI 序列（`\x1b[K`/`\x1b[nK`、`\x1b[G`/`\x1b[1G`，见 find_boundary）——vite 等构建
/// 工具的原地进度刷新是 clearLine+写文本，全程无 `\r`/`\n`，不识别擦行会把多次刷新
/// 累积成一行。0x0D/0x0A/0x1B 不会出现在 UTF-8/GBK 多字节序列内部（GBK 尾字节 ≥0x40），
/// 按边界切段解码不会劈开多字节字符。逐段智能解码（严格 UTF-8 → GBK 兜底），维护
/// 「当前行」状态机支持原地刷新（进度条/构建进度等单行持续更新），送入合流通道
/// `(stream, text, cr)`：
/// - `\r` / 擦行边界：当前行累积内容作为快照送出——首次为普通新行（cr=false），
///   后续标记 cr=true 供前端**替换最后一行**而非追加；无内容时跳过（防抖动）。
///   擦行序列本身被消费，不出现在产出文本里（颜色类 SGR 保留给前端渲染）
/// - `\n`：行结束落最终态。已被快照过的行（line_ow）仅在有新内容时送最终替换，
///   否则该行停留在最后一次快照；普通行照旧追加
/// - EOF：残行（无换行结尾）落档
fn pump(r: impl Read + Send + 'static, stream: u8, tx: Sender<(u8, String, bool)>) {
    std::thread::spawn(move || {
        let mut br = std::io::BufReader::new(r);
        let mut raw: Vec<u8> = Vec::new(); // 未消费字节：最后一个边界之后的内容（可能含未完成的多字节尾部）
        let mut chunk = [0u8; 4096];
        let mut cur = String::new(); // 当前行累积（已解码，不含分隔符）
        let mut line_ow = false; // 当前行是否已送出快照（进入原地刷新状态）
        let mut row: i64 = -1; // 光标行号追踪（0 基，-1 = 未知；conhost 重绘按绝对行定位）
        loop {
            match br.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    // 消费所有完整边界段
                    while let Some((s0, s1, kind)) = find_boundary(&raw, &mut row) {
                        let seg = strip_cursor_csi(&decode_smart(&raw[..s0]));
                        raw.drain(..s1);
                        match kind {
                            Bound::Lf => {
                                cur.push_str(&seg);
                                if line_ow {
                                    // 快照过的行结束：有新内容才送最终替换（否则停留在最后快照）
                                    if !cur.is_empty() {
                                        if tx.send((stream, std::mem::take(&mut cur), true)).is_err() {
                                            return;
                                        }
                                    }
                                } else if tx.send((stream, std::mem::take(&mut cur), false)).is_err() {
                                    return;
                                }
                                cur.clear();
                                line_ow = false;
                            }
                            Bound::Cr | Bound::Erase | Bound::Move => {
                                // 原地刷新：当前行快照送出，后续重写内容替换该行
                                cur.push_str(&seg);
                                if !cur.is_empty() {
                                    if tx.send((stream, std::mem::take(&mut cur), line_ow)).is_err() {
                                        return;
                                    }
                                    line_ow = true;
                                }
                            }
                            Bound::Up => {
                                // 相对行移动：当前行有内容 → 落档（完整行被光标离开）；
                                // 无内容 → 保留替换链（conhost 重绘刚快照过的行：先上移再擦写）
                                cur.push_str(&seg);
                                if !cur.is_empty() {
                                    if tx.send((stream, std::mem::take(&mut cur), line_ow)).is_err() {
                                        return;
                                    }
                                    line_ow = false;
                                }
                            }
                            Bound::Clear => {
                                // 跨行绝对定位/清屏：当前行落档为独立行，后续内容开新行
                                cur.push_str(&seg);
                                if !cur.is_empty() {
                                    if tx.send((stream, std::mem::take(&mut cur), line_ow)).is_err() {
                                        return;
                                    }
                                }
                                cur.clear();
                                line_ow = false;
                            }
                        }
                    }
                }
            }
        }
        // EOF 收尾：剩余无边界内容落档（decode_smart 对截断的多字节尾部做 lossy 兜底）
        if !raw.is_empty() {
            cur.push_str(&decode_smart(&raw));
        }
        if !cur.is_empty() {
            let _ = tx.send((stream, cur, line_ow));
        }
    });
}

/// 收尾线程：合流通道 → 批量落历史 + emit；子进程退出（宽限窗收尾随输出）或通道断开后、
/// 等子进程退出码、落最终状态。master 在此线程内持有，收档前 drop 触发 conhost
/// 冲刷剩余渲染输出，再排空通道——**尾部输出一行不丢**。
#[allow(clippy::too_many_arguments)]
fn finalize(
    rx: mpsc::Receiver<(u8, String, bool)>,
    mut child: Box<dyn portable_pty::Child + Send>,
    hub: Arc<Mutex<TermHub>>,
    sid: u64,
    seq: u64,
    command: String,
    killed: Arc<AtomicBool>,
    ctrl_sent: Arc<AtomicBool>,
    app: AppHandle,
    master: Box<dyn portable_pty::MasterPty + Send>,
) {
    let mut pending: Vec<(u8, String, bool)> = Vec::new();
    // ConPTY 关键：master 句柄由本线程持有到收尾结束（提前 drop 会截断尾部输出），
    // 子进程退出后输出管道不会 EOF → pump 阻塞、通道永不断开。因此不能只等通道断开，
    // 必须轮询子进程退出：退出后给一个宽限窗收尾随输出，窗满（或通道断开）即收档。
    let mut exited_at: Option<Instant> = None;
    let mut last_flush = Instant::now();
    loop {
        match rx.recv_timeout(FLUSH_TICK) {
            Ok(item) => {
                pending.push(item);
                // 宽限窗内有新数据 → 顺延窗口，确保尾部输出全部落档
                if exited_at.is_some() {
                    exited_at = Some(Instant::now());
                }
                // 饥饿防护：持续高频输出下 Timeout 分支永远不触发，
                // 按条数/时间阈值主动 flush，保证 ≤120ms 批量节奏不断流
                if pending.len() >= FLUSH_MAX || last_flush.elapsed() >= FLUSH_TICK {
                    flush(&hub, sid, &mut pending, &app);
                    last_flush = Instant::now();
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                flush(&hub, sid, &mut pending, &app);
                last_flush = Instant::now();
                match rx.try_recv() {
                    Ok(item) => pending.push(item),
                    Err(TryRecvError::Disconnected) => break,
                    Err(TryRecvError::Empty) => {
                        if exited_at.is_none() {
                            if let Ok(Some(_)) = child.try_wait() {
                                exited_at = Some(Instant::now());
                            }
                        } else if exited_at.unwrap().elapsed() >= EXIT_GRACE {
                            break;
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    flush(&hub, sid, &mut pending, &app);

    let status = child.wait();

    // master 关闭 → ClosePseudoConsole → conhost 把尚未投递的渲染输出冲刷进管道并 EOF。
    // 此处 rx 仍然存活，pump 能把尾部数据送达——**必须在 rx 被 drop 前排空**，
    // 否则最后一块输出（如 pwd 表格的路径值行）随通道断开被永久丢弃。
    drop(master);
    let deadline = Instant::now() + DRAIN_DEADLINE;
    let mut tail: Vec<(u8, String, bool)> = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(item) => tail.push(item),
            Err(RecvTimeoutError::Timeout) => break, // 冲刷超时：不再等（防 conhost 异常挂住）
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    flush(&hub, sid, &mut tail, &app);

    let code = status.ok().map(|s| s.exit_code() as i32);
    let was_killed = killed.load(Ordering::SeqCst);
    // Ctrl+C 软中断的退出码通常非 0（PowerShell 停管道返回 1），归为「已终止」而非「失败」
    let was_interrupted = !was_killed && ctrl_sent.load(Ordering::SeqCst) && code != Some(0);
    let state = if was_killed || was_interrupted {
        "killed"
    } else if code == Some(0) {
        "success"
    } else {
        "failed"
    };
    let duration_ms = {
        let mut h = hub.lock().unwrap();
        match h.sessions.iter_mut().find(|s| s.id == sid) {
            Some(s) => {
                let ms = s
                    .run
                    .as_ref()
                    .map(|r| r.started_at.elapsed().as_millis() as u64)
                    .unwrap_or(0);
                s.run = None;
                s.last = Some(LastDto {
                    seq,
                    command: command.clone(),
                    state: state.to_string(),
                    exit_code: code,
                    ms,
                });
                ms
            }
            None => 0,
        }
    };
    // ConPTY 模型无 Job Object：句柄回收由 child.wait 完成
    let _ = app.emit(
        "term://done",
        DoneEvent { sid, seq, state: state.to_string(), exit_code: code, ms: duration_ms },
    );
}

/// 把积压行落进会话历史（分配 seq、套上限、cr 合并）并批量推送前端
fn flush(hub: &Arc<Mutex<TermHub>>, sid: u64, pending: &mut Vec<(u8, String, bool)>, app: &AppHandle) {
    if pending.is_empty() {
        return;
    }
    let batch: Vec<(u8, String, bool)> = std::mem::take(pending);
    let mut lines = Vec::with_capacity(batch.len());
    {
        let mut h = hub.lock().unwrap();
        let Some(s) = h.sessions.iter_mut().find(|s| s.id == sid) else { return };
        for (stream, text, cr) in batch {
            let stream = match stream {
                b'e' => "err",
                _ => "out",
            };
            lines.push(s.push_line(stream, text, cr));
        }
    }
    let _ = app.emit("term://line", LineEvent { sid, lines });
}

/// 多行命令按终端类型归一：cmd.exe 命令行不接受换行，按行合并为 `&` 链
/// （顺序执行，与多行逐条提交语义一致）；PowerShell/bash/sh 换行即语句分隔，原样保留。
/// \r\n 统一归一为 \n；空行剔除。
fn cmd_for_shell(kind: Kind, cmd: &str) -> String {
    let has_nl = cmd.contains('\n') || cmd.contains('\r');
    if !has_nl {
        return cmd.to_string();
    }
    let lines: Vec<&str> = cmd
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    match kind {
        Kind::Cmd => lines.join(" & "),
        _ => lines.join("\n"),
    }
}

// ---------------- 管理员提权执行（Windows runas + wrapper 脚本 + 临时文件流式） ----------------

/// 提权 wrapper 脚本内容：把用户命令写进临时脚本，输出/退出码重定向到临时文件。
/// 输出统一 UTF-8：cmd 前置 chcp 65001、PowerShell 用 Out-File -Encoding utf8（PS5.1 默认
/// 重定向为 UTF-16 会破坏解码）、bash 原生 UTF-8。返回 (扩展名, 脚本内容)。
/// **wd 非空时脚本首行自置工作目录**：UAC 提权进程由系统 broker 创建，会忽略
/// ShellExecuteEx 的 lpDirectory（工作目录回落 System32），必须由脚本自己 cd 保证
/// `.`/相对路径语义正确（如 `code .`）。
fn elevated_script(kind: Kind, cmd: &str, wd: &str, out: &str, code: &str) -> (&'static str, String) {
    let wd = wd.trim();
    match kind {
        Kind::Cmd => {
            let cd = if wd.is_empty() {
                String::new()
            } else {
                format!("cd /d \"{wd}\"\r\n")
            };
            (
                "cmd",
                format!(
                    "@echo off\r\nchcp 65001>nul\r\n{cd}( {cmd} ) > \"{out}\" 2>&1\r\necho %errorlevel% > \"{code}\"\r\n"
                ),
            )
        }
        Kind::PowerShell => {
            // 单引号字符串里的单引号翻倍转义
            let cd = if wd.is_empty() {
                String::new()
            } else {
                format!("Set-Location -LiteralPath '{}'\n", wd.replace('\'', "''"))
            };
            (
                "ps1",
                format!(
                    "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8\n{cd}& {{\n{cmd}\n}} 2>&1 | ForEach-Object {{ \"$_\" }} | Out-File -FilePath \"{out}\" -Encoding utf8\n$c = 0\nif ($null -ne $LASTEXITCODE) {{ $c = $LASTEXITCODE }} elseif (-not $?) {{ $c = 1 }}\nSet-Content -Path \"{code}\" -Value $c\n"
                ),
            )
        }
        Kind::Bash | Kind::Sh => {
            // bash 的重定向路径用正斜杠（msys 对反斜杠路径兼容不稳）
            let out = out.replace('\\', "/");
            let code = code.replace('\\', "/");
            let cd = if wd.is_empty() {
                String::new()
            } else {
                format!("cd '{}' || true\n", wd.replace('\\', "/").replace('\'', "'\\''"))
            };
            ("sh", format!("{cd}( {cmd} ) > '{out}' 2>&1\necho $? > '{code}'\n"))
        }
    }
}

/// 退出码文件内容 → 退出码（`echo %errorlevel%` 带尾随空白；空/非法 → None）
fn parse_code_text(text: &str) -> Option<i32> {
    text.trim().split_whitespace().next()?.parse::<i32>().ok()
}

#[cfg(windows)]
mod elev_win {
    use std::ffi::c_void;

    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    const SEE_MASK_NOASYNC: u32 = 0x0000_1000;
    const SW_MINIMIZE: i32 = 6;
    const WAIT_OBJECT_0: u32 = 0;
    const ERROR_CANCELLED: u32 = 1223;

    #[repr(C)]
    struct ShellExecuteInfoW {
        cb_size: u32,
        f_mask: u32,
        hwnd: isize,
        lp_verb: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show: i32,
        h_inst_app: isize,
        lp_id_list: *mut c_void,
        lp_class: *const u16,
        hkey_class: isize,
        dw_hot_key: u32,
        h_icon: isize,
        h_process: isize,
    }

    extern "system" {
        fn ShellExecuteExW(psei: *mut ShellExecuteInfoW) -> i32;
        fn GetLastError() -> u32;
        fn WaitForSingleObject(h: isize, ms: u32) -> u32;
        fn GetProcessId(h: isize) -> u32;
        fn CloseHandle(h: isize) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// runas 提权启动（ShellExecuteExW）。成功返回 (pid, 进程句柄)；
    /// 用户取消 UAC → 明确报「已取消管理员授权」。
    pub fn runas(file: &str, params: &str, wd: &str) -> Result<(u32, isize), String> {
        let mut verb = wide("runas");
        let mut f = wide(file);
        let mut p = wide(params);
        let d = if wd.trim().is_empty() { None } else { Some(wide(wd.trim())) };
        let mut sei = ShellExecuteInfoW {
            cb_size: std::mem::size_of::<ShellExecuteInfoW>() as u32,
            f_mask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: 0,
            lp_verb: verb.as_mut_ptr(),
            lp_file: f.as_mut_ptr(),
            lp_parameters: p.as_mut_ptr(),
            lp_directory: d.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
            n_show: SW_MINIMIZE, // 提权 console 窗口最小化呈现（系统限制无法完全隐藏）
            h_inst_app: 0,
            lp_id_list: std::ptr::null_mut(),
            lp_class: std::ptr::null(),
            hkey_class: 0,
            dw_hot_key: 0,
            h_icon: 0,
            h_process: 0,
        };
        let ok = unsafe { ShellExecuteExW(&mut sei) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(if err == ERROR_CANCELLED {
                "已取消管理员授权（UAC），命令未执行".into()
            } else {
                format!("管理员权限启动失败（Win32 错误码 {err}）：可能被 UAC 拒绝或系统策略禁止")
            });
        }
        if sei.h_process == 0 {
            return Err("管理员权限启动失败：未取得提权进程句柄".into());
        }
        let pid = unsafe { GetProcessId(sei.h_process) };
        Ok((pid, sei.h_process))
    }

    /// 等待进程退出或超时；true = 已退出
    pub fn wait_exited(h: isize, ms: u32) -> bool {
        unsafe { WaitForSingleObject(h, ms) == WAIT_OBJECT_0 }
    }

    pub fn close(h: isize) {
        unsafe { CloseHandle(h) };
    }
}

/// 管理员模式提交：写 wrapper 脚本 → UAC 提权启动 → 轮询临时输出文件流式回传 →
/// 退出码落状态 → 清理临时文件。提权进程无 PTY/Job：无法 Ctrl+C 注入，强杀可能被拒。
fn run_elevated(
    hub: &Arc<Mutex<TermHub>>,
    id: u64,
    cmd: &str,
    kind: Kind,
    wd: &str,
    echo_seq: u64,
    app: &AppHandle,
) -> Result<String, String> {
    let token = format!(
        "sp-elev-{}-{}-{}",
        std::process::id(),
        id,
        chrono::Local::now().timestamp_subsec_nanos() as u64 + chrono::Local::now().timestamp_millis() as u64,
    );
    let base = std::env::temp_dir().join(token);
    let out = std::path::PathBuf::from(format!("{}.out.log", base.display()));
    let code = std::path::PathBuf::from(format!("{}.code.txt", base.display()));
    let (ext, content) = elevated_script(kind, cmd, wd, &out.display().to_string(), &code.display().to_string());
    let script = std::path::PathBuf::from(format!("{}.{}", base.display(), ext));
    std::fs::write(&script, content).map_err(|e| format!("写入提权脚本失败: {e}"))?;

    // 失败统一处理：清理脚本 + 落失败状态（与普通 spawn 失败同语义）+ 返回错误给前端 toast
    let fail = |msg: String, script: &std::path::Path| -> String {
        let _ = std::fs::remove_file(script);
        let mut h = hub.lock().unwrap();
        if let Ok(s) = h.session_mut(id) {
            if s.run.is_none() {
                s.exec_count += 1;
                s.last = Some(LastDto {
                    seq: echo_seq,
                    command: cmd.to_string(),
                    state: "failed".into(),
                    exit_code: None,
                    ms: 0,
                });
                let line = s.push_line("err", msg.clone(), false);
                let _ = app.emit("term://line", LineEvent { sid: id, lines: vec![line] });
            }
        }
        msg
    };

    #[cfg(windows)]
    let (pid, hproc) = {
        let program = match kind {
            Kind::Cmd => "cmd".to_string(),
            Kind::PowerShell => "powershell".to_string(),
            // Bash 用 Git Bash 定位结果（提权进程继承 SP 环境，PATH 上未必有 bash）
            Kind::Bash => match bash_program() {
                Ok((p, _)) => p,
                Err(e) => return Err(fail(e, &script)),
            },
            Kind::Sh => "sh".to_string(),
        };
        let program = match kind {
            Kind::Bash => program,
            // 其他终端：配置了自定义可执行文件则优先使用，无效路径明确报错
            _ => match termpath::configured(kind.as_str()) {
                Ok(Some(p)) => p,
                Ok(None) => format!("{program}.exe"),
                Err(e) => return Err(fail(e, &script)),
            },
        };
        let params = match kind {
            Kind::Cmd => format!("/C \"{}\"", script.display()),
            Kind::PowerShell => format!(
                "-NoLogo -NoProfile -ExecutionPolicy Bypass -File \"{}\"",
                script.display()
            ),
            Kind::Bash | Kind::Sh => format!("\"{}\"", script.to_string_lossy().replace('\\', "/")),
        };
        match elev_win::runas(&program, &params, wd) {
            Ok(v) => v,
            Err(msg) => return Err(fail(msg, &script)),
        }
    };
    #[cfg(not(windows))]
    {
        let _ = wd;
        return Err(fail("管理员权限运行仅支持 Windows".into(), &script));
    }

    // 登记运行态（竞态防御：ShellExecute 期间会话可能被关闭或已有命令在跑）
    let (killed, ctrl_sent) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let started_at = Instant::now();
    let name;
    {
        let mut h = match hub.lock() {
            Ok(h) => h,
            Err(_) => {
                elev_win::close(hproc);
                return Err(fail("会话状态异常，命令未登记".into(), &script));
            }
        };
        let s = match h.session_mut(id) {
            Ok(s) => s,
            Err(_) => {
                drop(h);
                elev_win::close(hproc);
                return Err(fail("会话已被关闭，命令未执行".into(), &script));
            }
        };
        if s.run.is_some() {
            drop(h);
            elev_win::close(hproc);
            return Err(fail("会话已有命令在执行，提权命令未启动".into(), &script));
        }
        name = s.name.clone();
        s.run = Some(Run {
            command: cmd.to_string(),
            pid,
            started_at,
            started_ms: chrono::Local::now().timestamp_millis(),
            killed: killed.clone(),
            ctrl_sent: ctrl_sent.clone(),
            pty_in: Arc::new(Mutex::new(None)),
            ctrl_count: 0,
            elevated: true,
        });
        s.exec_count += 1;
    }

    // 收尾线程：轮询输出文件增量推流 → 等退出 → 退出码落状态 → 清理
    let hub2 = hub.clone();
    let app2 = app.clone();
    let cmd2 = cmd.to_string();
    let out2 = out.clone();
    let code2 = code.clone();
    let script2 = script.clone();
    std::thread::spawn(move || {
        finalize_elevated(hub2, id, echo_seq, cmd2, out2, code2, script2, hproc, killed, ctrl_sent, app2);
    });

    Ok(format!("已提交到 {} 会话「{name}」(PID {pid}，管理员权限)", kind.label()))
}

/// 提权命令收尾：增量读临时输出文件（120ms 轮询 → flush 事件推送），
/// 进程退出后等退出码文件（最多 2s），落最终状态并清理临时文件。
#[allow(clippy::too_many_arguments)]
fn finalize_elevated(
    hub: Arc<Mutex<TermHub>>,
    sid: u64,
    seq: u64,
    command: String,
    out: std::path::PathBuf,
    code: std::path::PathBuf,
    script: std::path::PathBuf,
    hproc: isize,
    killed: Arc<AtomicBool>,
    ctrl_sent: Arc<AtomicBool>,
    app: AppHandle,
) {
    use std::io::Seek;
    let mut off: u64 = 0;
    let mut rem: Vec<u8> = Vec::new();
    let mut pending: Vec<(u8, String, bool)> = Vec::new();
    let mut first_chunk = true;
    loop {
        let exited = elev_win::wait_exited(hproc, FLUSH_TICK.as_millis() as u32);
        // 增量读输出文件（提权进程持续写入；按 \n 切行，末段残行留到下轮）
        if let Ok(meta) = std::fs::metadata(&out) {
            let len = meta.len();
            if len > off {
                if let Ok(mut f) = std::fs::File::open(&out) {
                    if f.seek(std::io::SeekFrom::Start(off)).is_ok() {
                        let mut data = Vec::new();
                        if f.read_to_end(&mut data).is_ok() {
                            off = len;
                            // PS5.1 的 utf8 带 BOM：首块剥掉，避免混进首行
                            if first_chunk && data.starts_with(&[0xEF, 0xBB, 0xBF]) {
                                data.drain(..3);
                            }
                            first_chunk = false;
                            rem.extend_from_slice(&data);
                            let mut start = 0;
                            for i in 0..rem.len() {
                                if rem[i] == b'\n' {
                                    let line = decode_smart(&rem[start..i]).trim_end_matches('\r').to_string();
                                    pending.push((b'o', line, false));
                                    start = i + 1;
                                }
                            }
                            rem.drain(..start);
                        }
                    }
                }
            }
        }
        flush(&hub, sid, &mut pending, &app);
        if exited {
            break;
        }
    }
    // 残行收档
    if !rem.is_empty() {
        let line = decode_smart(&rem).trim_end_matches('\r').to_string();
        pending.push((b'o', line, false));
    }
    flush(&hub, sid, &mut pending, &app);

    // 退出码：进程退出后 shell 才写 code 文件，最多再等 2s
    let mut exit_code = None;
    for _ in 0..20 {
        match std::fs::read_to_string(&code) {
            Ok(text) => {
                exit_code = parse_code_text(&text);
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    elev_win::close(hproc);
    // 临时文件清理（提权进程/杀软可能短暂占用句柄，重试忽略失败；残留在 %TEMP% 无害）
    for p in [&script, &out, &code] {
        for _ in 0..3 {
            if std::fs::remove_file(p).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    let was_killed = killed.load(Ordering::SeqCst);
    let interrupted = !was_killed && ctrl_sent.load(Ordering::SeqCst) && exit_code != Some(0);
    let state = if was_killed || interrupted {
        "killed"
    } else if exit_code == Some(0) {
        "success"
    } else {
        "failed"
    };
    let duration_ms = {
        let mut h = hub.lock().unwrap();
        match h.sessions.iter_mut().find(|s| s.id == sid) {
            Some(s) => {
                let ms = s
                    .run
                    .as_ref()
                    .map(|r| r.started_at.elapsed().as_millis() as u64)
                    .unwrap_or(0);
                s.run = None;
                s.last = Some(LastDto { seq, command, state: state.to_string(), exit_code, ms });
                ms
            }
            None => 0,
        }
    };
    let _ = app.emit(
        "term://done",
        DoneEvent { sid, seq, state: state.to_string(), exit_code, ms: duration_ms },
    );
}


/// Windows 控制台直投 CTRL_C_EVENT：attach 到目标进程的控制台后 GenerateConsoleCtrlEvent(0)
/// 投递到该控制台的全部进程组——内核级直达，**不依赖客户端 console mode**（0x03 键入
/// 依赖 ENABLE_PROCESSED_INPUT，重定向 stdin / 关闭 processed input 的程序收不到）。
/// ConPTY 的 console 是真实 conhost 实例，attach 可行；GUI 进程本无 console，用完即 detach。
#[cfg(windows)]
mod console_win {
    use std::ffi::c_void;

    const CTRL_C_EVENT: u32 = 0;

    extern "system" {
        fn AttachConsole(pid: u32) -> i32;
        fn FreeConsole() -> i32;
        fn SetConsoleCtrlHandler(handler: *const c_void, add: i32) -> i32;
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }

    /// 成功返回 true（失败调用方退回 0x03 键入路径）。
    pub fn send_ctrl_c_event(pid: u32) -> bool {
        unsafe {
            if AttachConsole(pid) == 0 {
                return false;
            }
            // SetConsoleCtrlHandler(NULL, TRUE)：给自身加「忽略 CTRL_C」标志，
            // 防止广播事件波及自身（GUI 进程无处理例程，忽略标志必须先置）
            SetConsoleCtrlHandler(std::ptr::null(), 1);
            let ok = GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) != 0;
            FreeConsole();
            ok
        }
    }
}

/// 解析 Bash 会话实际要启动的程序：Git Bash 手动配置优先，其次自动检测；
/// 都不可用时回落到 PATH 上的 "bash"（旧行为，兼容 WSL/自建环境）
fn bash_program() -> Result<(String, Option<String>), String> {
    let r = gitbash::resolve();
    if let Some(e) = r.error {
        return Err(format!(
            "Git Bash 路径配置无效（{}）：{}。请在设置中修正或清空以自动检测",
            r.configured, e
        ));
    }
    match r.path {
        Some(p) => {
            let prefix = gitbash::path_prefix(std::path::Path::new(&p));
            Ok((p, prefix))
        }
        None => Ok(("bash".to_string(), None)),
    }
}

/// spawn 对应 shell 于 ConPTY 伪终端中（stdout/stderr 经 PTY 合流，输入写入端用于 Ctrl+C 注入）。
/// 返回 (写入端, 子进程, 读取端, master)。**master 必须持有到命令结束**：
/// master drop = ClosePseudoConsole，会立即回收子进程的 console 导致输出 EOF。
fn spawn_shell_pty(
    kind: Kind,
    cmd: &str,
    wd: &str,
) -> Result<
    (
        Box<dyn std::io::Write + Send>,
        Box<dyn portable_pty::Child + Send>,
        Box<dyn std::io::Read + Send>,
        Box<dyn portable_pty::MasterPty + Send>,
    ),
    String,
> {
    let (program, args) = kind.wrap(&cmd_for_shell(kind, cmd));
    // Bash 走 Git Bash 定位结果（未配置时自动检测，找不到才回落 PATH 上的 bash）
    let (program, path_prefix) = if kind == Kind::Bash {
        let (p, prefix) = bash_program()?;
        (p, prefix)
    } else {
        // 配置了自定义可执行文件（如 pwsh、msys2 sh）则优先使用；未配置用 wrap 的默认程序名
        (termpath::configured(kind.as_str())?.unwrap_or_else(|| program.to_string()), None)
    };
    let mut c = CommandBuilder::new(program);
    // cmd /C：整串命令作为单参数传递；参数含空格时 portable-pty 自动整体加引号，
    // 最终命令行为标准的 `cmd /C "<整串>"`（与真实终端一致，避免手动引号被二次转义）
    match kind {
        Kind::Cmd => c.arg(format!("/C {}", args[1])),
        _ => {
            for a in &args {
                c.arg(a);
            }
        }
    }
    // Git Bash 非登录 shell 不读 profile，补上安装目录 bin（git/coreutils 可解析）
    if let Some(prefix) = path_prefix {
        c.env("PATH", prefix);
    }
    if !wd.trim().is_empty() {
        c.cwd(wd.trim());
    }
    let pair = native_pty_system()
        .openpty(PtySize { rows: 30, cols: 120, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| e.to_string())?;
    let child = pair.slave.spawn_command(c).map_err(|e| e.to_string())?;
    drop(pair.slave); // slave 仅是 inner 引用克隆，master 仍持有 conpty 生命周期
    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    Ok((writer, child, reader, pair.master))
}

/// 识别「切换目录」类命令并归一各 shell 语法差异。
/// 返回 Some(Some(目录)) = cd 到指定目录；Some(None) = 裸 cd（语义由调用方按类型区分）；
/// None = 不是 cd 命令
fn parse_cd(kind: Kind, cmd: &str) -> Option<Option<String>> {
    let t = cmd.trim();
    let (name, rest) = match t.split_once(char::is_whitespace) {
        Some((a, b)) => (a, b.trim()),
        None => (t, ""),
    };
    let names: &[&str] = match kind {
        Kind::Cmd => &["cd", "chdir"],
        Kind::PowerShell => &["cd", "chdir", "set-location", "sl"],
        Kind::Bash | Kind::Sh => &["cd"],
    };
    let lower = name.to_ascii_lowercase();
    if !names.iter().any(|n| *n == lower) {
        // cmd 盘符切换：D:
        if kind == Kind::Cmd
            && t.len() == 2
            && t.as_bytes()[1] == b':'
            && t.as_bytes()[0].is_ascii_alphabetic()
        {
            return Some(Some(t.to_string() + "\\"));
        }
        return None;
    }
    // cmd 的 cd /d 前缀（跨盘切换）
    if kind == Kind::Cmd {
        let rl = rest.to_ascii_lowercase();
        if rl.starts_with("/d") && (rl.len() == 2 || rl.as_bytes()[2] == b' ') {
            let path = rest[2..].trim();
            return Some(Some(path.trim_matches('"').to_string()));
        }
    }
    if rest.is_empty() {
        return Some(None);
    }
    Some(Some(rest.trim_matches('"').to_string()))
}

fn home_dir() -> Option<String> {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .filter(|p| !p.trim().is_empty())
}

/// 把 cd 目标解析为绝对目录路径：相对路径（.\src、..\x、裸名）按**会话工作目录**展开
/// （原实现按进程 CWD 解析，导致 `cd .\src` 报「目录不存在」）；`~` 展开为用户主目录；
/// 绝对路径原样；会话无绑定工作目录时按进程 CWD 解析（维持旧行为）
fn resolve_cd_target(workdir: &str, dir: &str) -> std::path::PathBuf {
    let d = dir.trim();
    // ~ 展开（PowerShell/bash 的 cd ~ 语法；拦截执行不走真实 shell，需自行展开）
    if let Some(home) = home_dir() {
        if d == "~" {
            return std::path::PathBuf::from(home);
        }
        for pre in ["~/", "~\\"] {
            if let Some(rest) = d.strip_prefix(pre) {
                return std::path::Path::new(&home).join(rest);
            }
        }
    }
    let raw = std::path::Path::new(d);
    if raw.is_absolute() {
        raw.to_path_buf()
    } else if workdir.trim().is_empty() {
        raw.to_path_buf()
    } else {
        std::path::Path::new(workdir.trim()).join(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cd(kind: Kind, cmd: &str) -> Option<Option<String>> {
        parse_cd(kind, cmd)
    }

    fn temp_dir(tag: &str) -> String {
        let d = std::env::temp_dir().join(format!("sp-term-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().to_string()
    }

    #[test]
    fn resolve_cd_target_relative_to_workdir() {
        let wd = temp_dir("res");
        // 相对路径按会话工作目录展开（修复：原按进程 CWD 解析导致 cd .\src 报不存在）
        let got = resolve_cd_target(&wd, r".\src").to_string_lossy().to_string();
        assert!(got.to_lowercase().contains("sp-term-res"), "相对路径应展开到会话工作目录: {got}");
        assert!(got.contains("src"));
        // 裸名与 .. 同理
        assert!(resolve_cd_target(&wd, "node_modules").is_absolute());
        let up = resolve_cd_target(&wd, "..");
        assert_ne!(up, std::path::PathBuf::from(&wd));
        // 绝对路径原样
        assert_eq!(resolve_cd_target(&wd, "D:/works"), std::path::PathBuf::from("D:/works"));
        // ~ 展开为用户主目录
        if let Some(home) = home_dir() {
            assert_eq!(resolve_cd_target(&wd, "~"), std::path::PathBuf::from(&home));
            assert!(resolve_cd_target(&wd, "~/docs").to_string_lossy().contains(&home));
        }
        // 会话无绑定目录：原样返回相对路径，由调用点按进程 CWD 解析（维持旧行为）
        assert_eq!(resolve_cd_target("", r".\x"), std::path::PathBuf::from(r".\x"));
    }

    #[test]
    fn list_children_filters_by_fragment() {
        let wd = temp_dir("dirs");
        for d in ["Alpha", "beta", "gamma"] {
            std::fs::create_dir_all(std::path::Path::new(&wd).join(d)).unwrap();
        }
        std::fs::write(std::path::Path::new(&wd).join("readme.txt"), "x").unwrap();
        let mut hub = TermHub::new();
        let s = hub.create("", Kind::PowerShell, &wd).unwrap();
        // 空片段（dirs_only）：列出全部子目录（排序不分大小写）
        let all = hub.list_children(s.id, "", true).unwrap();
        assert_eq!(
            all.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["Alpha", "beta", "gamma"]
        );
        // 前缀匹配不分大小写
        let a = hub.list_children(s.id, "a", true).unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "Alpha");
        // 片段含路径前缀（.\）：解析父目录后匹配末段
        let p = hub.list_children(s.id, r".\B", true).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].name, "beta");
        // 无命中：空列表
        assert!(hub.list_children(s.id, "zzz", true).unwrap().is_empty());
        // 会话无绑定目录：空列表
        let s2 = hub.create("", Kind::Cmd, "").unwrap();
        assert!(hub.list_children(s2.id, "", true).unwrap().is_empty());
    }

    #[test]
    fn list_children_trailing_slash_means_directory() {
        let wd = temp_dir("trail");
        std::fs::create_dir_all(std::path::Path::new(&wd).join("src").join("inner")).unwrap();
        std::fs::write(std::path::Path::new(&wd).join("src").join("main.rs"), "x").unwrap();
        let mut hub = TermHub::new();
        let s = hub.create("", Kind::PowerShell, &wd).unwrap();
        // 片段以 \ 结尾 → 整体视为目录：列出 src 下全部子项（含目录与文件）
        let kids = hub.list_children(s.id, r"src\", false).unwrap();
        let names: Vec<&str> = kids.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["inner", "main.rs"], "目录在前、文件在后");
        assert!(kids[0].is_dir && !kids[1].is_dir);
        // 正斜杠结尾同理（跨 shell 风格）
        let kids2 = hub.list_children(s.id, "src/", false).unwrap();
        assert_eq!(kids2.len(), 2);
        // dirs_only=true 时只列目录（cd 语义）
        let only_dirs = hub.list_children(s.id, r"src\", true).unwrap();
        assert_eq!(only_dirs.len(), 1);
        assert_eq!(only_dirs[0].name, "inner");
        // `.\` 结尾 → 视为当前工作目录，列出其子项
        let dot = hub.list_children(s.id, r".\", false).unwrap();
        assert!(dot.iter().any(|e| e.name == "src"));
        // 裸片段 `src`（不以 \ 结尾）按前缀匹配，同样命中 src 目录
        let bare = hub.list_children(s.id, "src", true).unwrap();
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].name, "src");
    }

    #[test]
    fn pump_handles_carriage_return_progress() {
        let (tx, rx) = std::sync::mpsc::channel();
        pump(
            std::io::Cursor::new(
                b"p1\rp2\rp3\nplain\r\nonly-lf\nblank\r\n\r\nresidual".to_vec(),
            ),
            b'o',
            tx,
        );
        let mut got: Vec<(u8, String, bool)> = Vec::new();
        while let Ok(item) = rx.recv_timeout(Duration::from_millis(500)) {
            got.push(item);
        }
        // 规则：\r 首次快照=普通新行(false)，后续快照=原地替换(true)；\n 落最终态；
        // CRLF 普通行只出一行；LF-only 照常流式；空行保留；EOF 残行落档
        assert_eq!(
            got,
            vec![
                (b'o', "p1".to_string(), false),
                (b'o', "p2".to_string(), true),
                (b'o', "p3".to_string(), true),
                (b'o', "plain".to_string(), false),
                (b'o', "only-lf".to_string(), false),
                (b'o', "blank".to_string(), false),
                (b'o', "".to_string(), false),
                (b'o', "residual".to_string(), false),
            ]
        );
    }

    #[test]
    fn pump_handles_erase_line_progress() {
        // vite 式原地刷新：clearLine(`\x1b[2K`)+回行首(`\x1b[1G`)+写文本，全程无 \r/\n。
        // 每次擦行都应作为行边界切分：首次快照=普通新行(false)，后续=原地替换(true)；
        // 擦行序列本身不进入产出文本，颜色 SGR（\x1b[2m 等）保留给前端渲染
        let (tx, rx) = std::sync::mpsc::channel();
        pump(
            std::io::Cursor::new(
                b"build started\n\x1b[2K\x1b[1Gtransforming (1) \x1b[2mpath1\x1b[22m\
\x1b[2K\x1b[1Gtransforming (2) \x1b[2mpath2\x1b[22m\n"
                    .to_vec(),
            ),
            b'o',
            tx,
        );
        let mut got: Vec<(u8, String, bool)> = Vec::new();
        while let Ok(item) = rx.recv_timeout(Duration::from_millis(500)) {
            got.push(item);
        }
        assert_eq!(
            got,
            vec![
                (b'o', "build started".to_string(), false),
                (
                    b'o',
                    "transforming (1) \x1b[2mpath1\x1b[22m".to_string(),
                    false
                ),
                (
                    b'o',
                    "transforming (2) \x1b[2mpath2\x1b[22m".to_string(),
                    true
                ),
            ]
        );
    }

    #[test]
    fn pump_find_boundary_scans_csi_safely() {
        // 非边界 CSI（光标定位/颜色）不切断文本；截断的 ESC 序列等待更多字节而不是误切；
        // G（列定位）一律视为重写起点 → Erase
        let mut row: i64 = -1;
        assert_eq!(find_boundary(b"abc\x1b[2Kdef", &mut row), Some((3, 7, Bound::Erase)));
        assert_eq!(find_boundary(b"abc\x1b[Gx", &mut row), Some((3, 6, Bound::Erase)));
        assert_eq!(find_boundary(b"abc\x1b[1Gx", &mut row), Some((3, 7, Bound::Erase)));
        assert_eq!(find_boundary(b"abc\x1b[5Gx", &mut row), Some((3, 7, Bound::Erase)));
        assert_eq!(find_boundary(b"\x1b[38;5;196mred", &mut row), None); // 颜色序列非边界
        assert_eq!(find_boundary(b"\x1b[2", &mut row), None); // 序列截断等待补齐
        assert_eq!(find_boundary(b"a\x1bb", &mut row), None); // 非 CSI 转义跳过
        assert_eq!(find_boundary(b"a\r\n", &mut row), Some((1, 2, Bound::Cr)));
        assert_eq!(find_boundary(b"abc", &mut row), None);
    }

    #[test]
    fn strip_cursor_csi_keeps_sgr_only() {
        // 光标移动/定位/模式序列剥离；SGR（颜色）保留；普通文本与多字节字符不受影响
        assert_eq!(
            strip_cursor_csi("\x1b[1Atransforming (2) \x1b[2m路径.js\x1b[22m"),
            "transforming (2) \x1b[2m路径.js\x1b[22m"
        );
        assert_eq!(strip_cursor_csi("\x1b[0m\x1b[?25h"), "\x1b[0m"); // 属性复位是 SGR 保留；纯转义空渲染由前端兜底跳过
        assert_eq!(strip_cursor_csi("\x1b[3;5H\x1b[2Jabc"), "abc");
        assert_eq!(strip_cursor_csi("中文\x1b[94m蓝色\x1b[0m"), "中文\x1b[94m蓝色\x1b[0m");
        assert_eq!(strip_cursor_csi("plain"), "plain");
    }

    #[test]
    fn pump_cursor_csi_cannot_blank_visible_line() {
        // 复现「闪现即消失」：快照 text1 已可见，下一次擦行边界 flush 的内容只剩
        // 光标移动序列（ConPTY 重绘夹带）——剥离后为空，不得送出替换可见行
        let (tx, rx) = std::sync::mpsc::channel();
        pump(
            std::io::Cursor::new(
                b"transforming (1) path1\r\x1b[1A\x1b[2Ktransforming (2) path2\r\n".to_vec(),
            ),
            b'o',
            tx,
        );
        let mut got: Vec<(u8, String, bool)> = Vec::new();
        while let Ok(item) = rx.recv_timeout(Duration::from_millis(500)) {
            got.push(item);
        }
        assert_eq!(
            got,
            vec![
                (b'o', "transforming (1) path1".to_string(), false),
                (b'o', "transforming (2) path2".to_string(), true),
            ]
        );
    }

    #[test]
    fn pump_col1_reposition_keeps_lines() {
        // 复现「本应换行的输出被合并成单行」：ConPTY 重绘用列 1 的光标定位改写多行，
        // 旧行为（非边界 + strip 剥离）把多行重绘文本串进同一累积缓冲合并成一条。
        // 修复后每个列 1 定位都是 Clear 边界：前行落档，重绘文本各自成行
        let (tx, rx) = std::sync::mpsc::channel();
        pump(
            std::io::Cursor::new(
                b"first row\n\x1b[2;1Hre-paint row2\x1b[1;1Hre-paint row1\n".to_vec(),
            ),
            b'o',
            tx,
        );
        let mut got: Vec<(u8, String, bool)> = Vec::new();
        while let Ok(item) = rx.recv_timeout(Duration::from_millis(500)) {
            got.push(item);
        }
        assert_eq!(
            got,
            vec![
                (b'o', "first row".to_string(), false),
                (b'o', "re-paint row2".to_string(), false),
                (b'o', "re-paint row1".to_string(), false),
            ]
        );
    }

    #[test]
    fn pump_erase_display_separates_residual() {
        // 清屏（\x1b[2J）前的残行落档为独立行，清屏后的内容是新屏的新行，不与残行合并；
        // 刷新态下遇到清屏：终态按替换语义送出后复位，后续内容不再替换该行
        let (tx, rx) = std::sync::mpsc::channel();
        pump(
            std::io::Cursor::new(b"residual text\x1b[2Jafter clear\nmore\n".to_vec()),
            b'o',
            tx,
        );
        let mut got: Vec<(u8, String, bool)> = Vec::new();
        while let Ok(item) = rx.recv_timeout(Duration::from_millis(500)) {
            got.push(item);
        }
        assert_eq!(
            got,
            vec![
                (b'o', "residual text".to_string(), false),
                (b'o', "after clear".to_string(), false),
                (b'o', "more".to_string(), false),
            ]
        );
    }

    #[test]
    fn find_boundary_clear_bounds() {
        // 绝对定位跨行 / 清屏 → Clear；相对行移动 → Up；同行绝对定位 → Move；
        // 私有模式（小写 h）与列内移动（C/D）非边界
        let mut row: i64 = -1;
        assert_eq!(find_boundary(b"a\x1b[Hb", &mut row), Some((1, 4, Bound::Clear)));
        assert_eq!(row, 0);
        assert_eq!(find_boundary(b"a\x1b[2;1Hb", &mut row), Some((1, 7, Bound::Clear)));
        assert_eq!(row, 1);
        assert_eq!(find_boundary(b"a\x1b[10Hb", &mut row), Some((1, 6, Bound::Clear))); // 仅行号，列缺省 1
        assert_eq!(row, 9);
        assert_eq!(find_boundary(b"\x1b[10;1Hc", &mut row), Some((0, 7, Bound::Move))); // 同行重定位
        assert_eq!(row, 9);
        assert_eq!(find_boundary(b"a\x1b[5f b", &mut row), Some((1, 5, Bound::Clear))); // HVP 同语义
        assert_eq!(find_boundary(b"a\x1b[2Eb", &mut row), Some((1, 5, Bound::Up)));
        assert_eq!(find_boundary(b"a\x1b[Fb", &mut row), Some((1, 4, Bound::Up)));
        assert_eq!(find_boundary(b"a\x1b[1Ab", &mut row), Some((1, 5, Bound::Up)));
        assert_eq!(find_boundary(b"a\x1b[1Bb", &mut row), Some((1, 5, Bound::Up)));
        assert_eq!(find_boundary(b"a\x1b[2Jb", &mut row), Some((1, 5, Bound::Clear)));
        assert_eq!(find_boundary(b"a\x1b[?25hb", &mut row), None); // 私有模式（小写 h）非边界
        assert_eq!(find_boundary(b"a\x1b[3Cb", &mut row), None); // 列内前移非边界
        assert_eq!(find_boundary(b"a\x1b[3Db", &mut row), None); // 列内后移非边界
    }

    #[test]
    fn pump_row_move_keeps_lines() {
        // 复现「build started... 被吞」：conhost 重绘用相对行移动（\x1b[1B/A）做行转换，
        // 旧行为（非边界 + strip 剥离）把多行重绘文本串进同一累积缓冲合并，
        // build started... 行被并入替换链后消失。修复后相对行移动是边界：
        // 各行独立落档，随后同行的擦行重绘走替换链
        let (tx, rx) = std::sync::mpsc::channel();
        pump(
            std::io::Cursor::new(
                b"build started...\r\n\x1b[1Btransforming (1) a.js\x1b[2Ktransforming (2) b.js\r\n"
                    .to_vec(),
            ),
            b'o',
            tx,
        );
        let mut got: Vec<(u8, String, bool)> = Vec::new();
        while let Ok(item) = rx.recv_timeout(Duration::from_millis(500)) {
            got.push(item);
        }
        assert_eq!(
            got,
            vec![
                (b'o', "build started...".to_string(), false),
                (b'o', "transforming (1) a.js".to_string(), false),
                (b'o', "transforming (2) b.js".to_string(), true),
            ]
        );
    }

    #[test]
    fn push_line_merges_consecutive_cr_snapshots() {
        let wd = temp_dir("crmerge");
        let mut hub = TermHub::new();
        let s = hub.create("", Kind::PowerShell, &wd).unwrap();
        {
            let sm = hub.session_mut(s.id).unwrap();
            sm.push_line("out", "transforming (1) a.js".into(), false);
            sm.push_line("out", "transforming (2) b.js".into(), true);
            sm.push_line("out", "transforming (3) c.js".into(), true);
            sm.push_line("out", "build done".into(), false);
            sm.push_line("out", "final 100%".into(), true);
        }
        let sm = hub.session(s.id).unwrap();
        let texts: Vec<(&str, bool)> = sm.lines.iter().map(|l| (l.text.as_str(), l.cr)).collect();
        // 连续 cr 快照合并为最新状态；跨过普通行后 cr 不回溯合并（首条为建会话 sys 行）
        assert_eq!(
            texts,
            vec![
                ("[终端] 会话已创建（PowerShell）", false),
                ("transforming (1) a.js", false),
                ("transforming (3) c.js", true),
                ("build done", false),
                ("final 100%", true),
            ]
        );
        // seq 保持单调递增
        let seqs: Vec<u64> = sm.lines.iter().map(|l| l.seq).collect();
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        assert_eq!(seqs, sorted);
    }

    #[test]
    fn project_terminal_idempotent() {
        let wd = temp_dir("proj");
        let mut hub = TermHub::new();
        // 首次打开：新建并绑定项目 + 起始目录
        let (s1, created1) = hub.open_for_project("p1", "演示项目", Kind::Cmd, &wd).unwrap();
        assert!(created1);
        assert_eq!(s1.proj_id.as_deref(), Some("p1"));
        assert_eq!(s1.workdir, wd);
        assert_eq!(s1.kind, "cmd");
        assert!(s1.name.contains("演示项目"));
        // 再次打开：复用同一会话（id、目录不变），不重复创建
        let (s2, created2) = hub.open_for_project("p1", "演示项目", Kind::PowerShell, &wd).unwrap();
        assert!(!created2, "同一项目重复打开必须复用现有会话");
        assert_eq!(s2.id, s1.id);
        assert_eq!(s2.kind, "cmd", "复用时不应改类型");
        // 不同项目互不影响
        let (s3, created3) = hub.open_for_project("p2", "另一个项目", Kind::Bash, &wd).unwrap();
        assert!(created3);
        assert_ne!(s3.id, s1.id);
        // 普通会话不绑定项目
        let s4 = hub.create("", Kind::Sh, &wd).unwrap();
        assert_eq!(s4.proj_id, None);
        // 目录不存在时拒绝
        let e = match hub.open_for_project("p3", "坏目录项目", Kind::Cmd, "Z:/no-such-dir-xyz") {
            Err(e) => e,
            Ok(_) => panic!("目录不存在必须报错"),
        };
        assert!(e.contains("工作空间目录不存在"));
    }

    #[test]
    fn cd_syntax_normalized() {
        // cmd：cd / cd /d / 盘符切换；大小写不敏感
        assert_eq!(cd(Kind::Cmd, "cd /d D:/works"), Some(Some("D:/works".into())));
        assert_eq!(cd(Kind::Cmd, "CD /D D:/works"), Some(Some("D:/works".into())));
        assert_eq!(cd(Kind::Cmd, r#"chdir "C:\Program Files""#), Some(Some(r"C:\Program Files".into())));
        assert_eq!(cd(Kind::Cmd, "D:"), Some(Some("D:\\".into())));
        assert_eq!(cd(Kind::Cmd, "cd"), Some(None)); // 裸 cd → 打印当前目录
        // PowerShell：cd/chdir/Set-Location/sl；裸 cd → home
        assert_eq!(cd(Kind::PowerShell, "cd D:/x"), Some(Some("D:/x".into())));
        assert_eq!(cd(Kind::PowerShell, "Set-Location D:/x"), Some(Some("D:/x".into())));
        assert_eq!(cd(Kind::PowerShell, "SL D:/x"), Some(Some("D:/x".into())));
        assert_eq!(cd(Kind::PowerShell, "cd"), Some(None));
        // sh：cd；裸 cd → home
        assert_eq!(cd(Kind::Bash, "cd /tmp"), Some(Some("/tmp".into())));
        assert_eq!(cd(Kind::Sh, "cd ../x"), Some(Some("../x".into())));
        assert_eq!(cd(Kind::Bash, "cd"), Some(None));
        // 非 cd 命令不拦截
        assert_eq!(cd(Kind::Cmd, "dir"), None);
        assert_eq!(cd(Kind::PowerShell, "Get-ChildItem"), None);
        assert_eq!(cd(Kind::Bash, "ls -la"), None);
        assert_eq!(cd(Kind::Cmd, "cdx D:/x"), None); // 前缀不算
        // cmd 的 cd /dx（非法参数）不应误判为 /d
        assert_eq!(cd(Kind::Cmd, "cd /dx D:/x"), Some(Some("/dx D:/x".into())));
    }

    #[test]
    #[cfg(windows)]
    fn spawn_shell_streams_output() {
        // 端到端冒烟：整串命令经 cmd /C 于 ConPTY 内执行，输出流可正常接管读取
        let (_in, mut child, mut out, _master) =
            spawn_shell_pty(Kind::Cmd, "echo sp_term_ok", "").unwrap();
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut out, &mut raw).unwrap();
        let st = child.wait().unwrap();
        let buf = String::from_utf8_lossy(&raw);
        assert!(buf.contains("sp_term_ok"), "输出应含回显：{buf}");
        assert!(st.success(), "退出码应为 0（实际 {:?}）", st.exit_code());
    }

    /// ConPTY Ctrl+C 端到端：PTY 内 PowerShell 长命令写 0x03 后应立即提前退出
    /// （真实键盘同路径），退出码非 0
    #[test]
    #[cfg(windows)]
    fn conpty_ctrlc_interrupts_powershell() {
        let (mut pty_in, mut child, reader, _master) =
            spawn_shell_pty(Kind::PowerShell, "Start-Sleep -Seconds 30", "").unwrap();
        // 消费输出流（防管道满阻塞）
        std::thread::spawn(move || {
            let mut r = reader;
            let mut buf = [0u8; 4096];
            loop {
                match r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
        std::thread::sleep(Duration::from_millis(1500)); // 等 PS 就绪
        let start = Instant::now();
        std::io::Write::write_all(&mut pty_in, &[0x03]).expect("write 0x03");
        let st = child.wait().unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "Ctrl+C 后应立即退出（实际耗时 {:?}）",
            start.elapsed()
        );
        assert_ne!(st.exit_code(), 0, "Ctrl+C 中断的退出码应为非 0");
    }

    /// ConPTY 可行性验证：PTY 内跑 powershell → node(SIGINT 钩子)，向 PTY 写 0x03，
    /// node 的 SIGINT 处理器应被触发（写标记文件）——真实键盘同路径的 Ctrl+C 注入。
    /// 运行：cargo test conpty_ctrlc -- --ignored --nocapture
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn conpty_ctrlc_reaches_node_sigint() {
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        use std::io::{Read, Write};

        let flag = std::env::temp_dir().join("sp_conpty_sigint_flag.txt");
        let _ = std::fs::remove_file(&flag);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize { rows: 30, cols: 120, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let ps = format!(
            "node -e \"const fs=require('fs');process.on('SIGINT',()=>{{fs.writeFileSync('{}','YES');process.exit(7)}});setInterval(()=>{{}},100)\"; Start-Sleep -Seconds 60",
            flag.to_string_lossy().replace('\\', "/")
        );
        let mut c = CommandBuilder::new("powershell");
        c.args(["-NoProfile", "-Command", &ps]);
        let mut child = pair.slave.spawn_command(c).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        let reader_thread = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut total = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => total.extend_from_slice(&buf[..n]),
                }
            }
            total
        });
        std::thread::sleep(Duration::from_millis(2500));
        let start = Instant::now();
        writer.write_all(&[0x03]).unwrap(); // Ctrl+C 注入
        let mut reached = false;
        for _ in 0..40 {
            if flag.exists() {
                reached = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = child.kill();
        let _ = child.wait();
        drop(writer);
        let _ = reader_thread.join();
        assert!(reached, "ConPTY 内写 0x03 应触发 node 的 SIGINT 钩子（耗时 {:?}）", start.elapsed());
    }

    #[test]
    fn multiline_normalized_by_kind() {
        // cmd：多行 → & 链（\r\n 归一、空行剔除）
        assert_eq!(
            cmd_for_shell(Kind::Cmd, "echo a\r\necho b\n\n  echo c  "),
            "echo a & echo b & echo c"
        );
        // 其他 shell：换行保留为语句分隔
        assert_eq!(cmd_for_shell(Kind::Bash, "echo a\necho b"), "echo a\necho b");
        assert_eq!(cmd_for_shell(Kind::PowerShell, "Get-Date\r\nGet-Location"), "Get-Date\nGet-Location");
        // 单行原样
        assert_eq!(cmd_for_shell(Kind::Cmd, "dir /w"), "dir /w");
    }

    #[test]
    #[cfg(windows)]
    fn cmd_echo_chinese_end_to_end() {
        // 端到端：中文命令行 → cmd /C 执行于 ConPTY → 输出接管 → 解码还原
        let (_in, mut child, mut out, _master) =
            spawn_shell_pty(Kind::Cmd, "echo 你好终端测试", "").unwrap();
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut out, &mut raw).unwrap();
        let st = child.wait().unwrap();
        let text = decode_smart(&raw);
        assert!(text.contains("你好终端测试"), "实际输出: {:?}", text);
        assert!(st.success());
    }

    #[test]
    #[cfg(windows)]
    fn powershell_echo_chinese_end_to_end() {
        let (_in, mut child, mut out, _master) =
            spawn_shell_pty(Kind::PowerShell, "Write-Output 中文输出正常", "").unwrap();
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut out, &mut raw).unwrap();
        let st = child.wait().unwrap();
        let text = decode_smart(&raw);
        assert!(text.contains("中文输出正常"), "实际输出: {:?}", text);
        assert!(st.success());
    }

    #[test]
    #[cfg(windows)]
    fn gbk_output_decoded() {
        // GBK 输出兜底：让 cmd 输出 GBK 字节（chcp 回 936 再 echo），验证解码链路
        let (_in, mut child, mut out, _master) =
            spawn_shell_pty(Kind::Cmd, "chcp 936>nul & echo GBK中文内容", "").unwrap();
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut out, &mut raw).unwrap();
        let _ = child.wait();
        let text = decode_smart(&raw);
        assert!(text.contains("GBK中文内容"), "实际输出: {:?}", text);
    }

    #[test]
    fn elevated_script_by_kind() {
        // cmd：chcp 前置 + cd 自置工作目录 + 圆括号包裹（& 链整体重定向）+ errorlevel 落盘
        let (ext, s) =
            elevated_script(Kind::Cmd, "echo 你好 & dir", r"D:\w x", "C:/t/a.out.log", "C:/t/a.code.txt");
        assert_eq!(ext, "cmd");
        assert!(s.contains("chcp 65001>nul"));
        assert!(s.contains("cd /d \"D:\\w x\"\r\n"), "UAC 会忽略 lpDirectory，脚本必须自置工作目录");
        assert!(s.contains("( echo 你好 & dir ) > \"C:/t/a.out.log\" 2>&1"));
        assert!(s.contains("echo %errorlevel% > \"C:/t/a.code.txt\""));
        // wd 为空时不产生 cd 行
        let (_, s) = elevated_script(Kind::Cmd, "dir", "", "C:/t/a.out.log", "C:/t/a.code.txt");
        assert!(!s.contains("cd /d"));
        // PowerShell：UTF8 输出 + Set-Location + 重定向编码 utf8 + $LASTEXITCODE 透传
        let (ext, s) = elevated_script(
            Kind::PowerShell,
            "code .",
            r"D:\it's\demo",
            "C:\\t\\b.out.log",
            "C:\\t\\b.code.txt",
        );
        assert_eq!(ext, "ps1");
        assert!(s.contains("Set-Location -LiteralPath 'D:\\it''s\\demo'"), "单引号翻倍转义");
        assert!(s.contains("Out-File -FilePath \"C:\\t\\b.out.log\" -Encoding utf8"));
        assert!(s.contains("$LASTEXITCODE"));
        assert!(s.contains("Set-Content -Path \"C:\\t\\b.code.txt\""));
        assert!(s.contains("code ."));
        // bash：路径转正斜杠（msys 兼容）+ cd 透传 + $? 透传
        let (ext, s) = elevated_script(Kind::Bash, "ls -la", r"C:\t\w", "C:\\t\\c.out.log", "C:\\t\\c.code.txt");
        assert_eq!(ext, "sh");
        assert!(s.contains("cd 'C:/t/w' || true"));
        assert!(s.contains("( ls -la ) > 'C:/t/c.out.log' 2>&1"));
        assert!(s.contains("echo $? > 'C:/t/c.code.txt'"));
        assert!(!s.contains('\\'), "bash 脚本不应残留反斜杠路径");
    }

    #[test]
    fn parse_code_text_variants() {
        assert_eq!(parse_code_text("0\r\n"), Some(0));
        assert_eq!(parse_code_text(" 1 "), Some(1));
        assert_eq!(parse_code_text("-1073741510"), Some(-1073741510));
        assert_eq!(parse_code_text(""), None);
        assert_eq!(parse_code_text("abc"), None);
    }

    #[test]
    fn shell_wrap_by_kind() {
        let (p, a) = Kind::Cmd.wrap("dir /w");
        assert_eq!(p, "cmd");
        assert!(a[0] == "/C" && a[1].starts_with("chcp 65001>nul & dir"));
        let (p, a) = Kind::PowerShell.wrap("Get-ChildItem");
        assert_eq!(p, "powershell");
        assert!(a.contains(&"-Command".to_string()));
        assert!(a[6].contains("[Console]::OutputEncoding"));
        assert!(a[6].ends_with("if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }"));
        let (p, a) = Kind::Bash.wrap("ls");
        assert_eq!(p, "bash");
        assert_eq!(a, vec!["-c".to_string(), "ls".to_string()]);
    }
}
