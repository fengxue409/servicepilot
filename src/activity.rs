//! 进行中任务登记与取消：「启动前构建」「启动中」这两类中间态的共享状态。
//!
//! 为什么独立于 Manager：`start` 在启动前构建期间会长期持有 Manager/Store 锁
//! （构建可达数分钟）。调用方（GUI 的 overview 轮询、CLI 的 stop）如果等锁，
//! 就只能干等到构建结束——界面进不了「构建中」，用户也没法终止。
//! 这里用一把独立的短锁登记正在进行中的服务键与阶段，做到：
//! ① overview 无阻塞读到中间态（不碰 Manager 锁）；
//! ② stop 请求不必等锁，直接给构建进程发终止信号。
//!
//! 生命周期由 `guard()` 的 RAII 守卫保证：任何返回路径（含 Err）都会清理登记，
//! 不会残留「永远构建中」的幽灵状态。

use chrono::{DateTime, Local};
use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

/// 进行中阶段
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// 启动前构建
    Building,
    /// 已 spawn，等待端口就绪 / 进程稳定
    Starting,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Building => "building",
            Phase::Starting => "starting",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Phase::Building => "构建中",
            Phase::Starting => "启动中",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Active {
    pub phase: Phase,
    pub started_at: DateTime<Local>,
    /// 构建子进程 PID（仅 Building 阶段有值），终止时按进程树结束
    pub build_pid: Option<u32>,
}

fn table() -> &'static Mutex<HashMap<String, Active>> {
    static T: OnceLock<Mutex<HashMap<String, Active>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cancels() -> &'static Mutex<HashSet<String>> {
    static C: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 登记某服务进入指定阶段（覆盖旧值）
pub fn begin(key: &str, phase: Phase) {
    table().lock().unwrap().insert(
        key.to_string(),
        Active { phase, started_at: Local::now(), build_pid: None },
    );
}

/// 切换阶段（构建中 → 启动中），未登记时视为新登记
pub fn set_phase(key: &str, phase: Phase) {
    let mut t = table().lock().unwrap();
    match t.get_mut(key) {
        Some(a) => {
            a.phase = phase;
            if phase != Phase::Building {
                a.build_pid = None;
            }
        }
        None => {
            t.insert(key.to_string(), Active { phase, started_at: Local::now(), build_pid: None });
        }
    }
}

pub fn set_build_pid(key: &str, pid: u32) {
    if let Some(a) = table().lock().unwrap().get_mut(key) {
        a.build_pid = Some(pid);
    }
}

pub fn clear_build_pid(key: &str) {
    if let Some(a) = table().lock().unwrap().get_mut(key) {
        a.build_pid = None;
    }
}

pub fn phase_of(key: &str) -> Option<Phase> {
    table().lock().unwrap().get(key).map(|a| a.phase)
}

/// 正在进行的服务键与阶段（供 overview 合并进状态行）
pub fn snapshot() -> Vec<(String, Phase)> {
    table().lock().unwrap().iter().map(|(k, a)| (k.clone(), a.phase)).collect()
}

/// 结束登记并清除取消标记（启动流程收尾时调用，不残留脏状态）
pub fn end(key: &str) {
    table().lock().unwrap().remove(key);
    cancels().lock().unwrap().remove(key);
}

/// RAII 守卫：离开作用域即 `end`
pub struct Guard {
    key: String,
}

impl Drop for Guard {
    fn drop(&mut self) {
        end(&self.key);
    }
}

/// 登记为进行中，并返回离开作用域自动清理的守卫
pub fn guard(key: &str, phase: Phase) -> Guard {
    begin(key, phase);
    Guard { key: key.to_string() }
}

/// 标记该服务应被取消（启动流程在构建/就绪等待的轮询点上检查）
pub fn request_cancel(key: &str) {
    cancels().lock().unwrap().insert(key.to_string());
}

pub fn cancel_requested(key: &str) -> bool {
    cancels().lock().unwrap().contains(key)
}

/// 按进程树强制结束（Windows: taskkill /T /F；Unix: 进程组）
pub fn terminate_tree(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW：GUI 无控制台，不弹黑窗
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        Command::new("kill")
            .args(["-9", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// 若该服务正在构建/启动中：标记取消 + 立即终止构建进程树，返回给用户看的提示。
/// 返回 None = 没有进行中的任务，调用方走正常 stop。**不加锁 Manager**，
/// 因此不会与正在构建的线程互相等待。
pub fn cancel_if_active(key: &str) -> Option<String> {
    let (phase, pid) = {
        let t = table().lock().unwrap();
        let a = t.get(key)?;
        (a.phase, a.build_pid)
    };
    request_cancel(key);
    let killed = match pid {
        Some(p) => terminate_tree(p),
        None => false,
    };
    Some(match phase {
        Phase::Building if killed => format!(
            "已终止 {} 的启动前构建（进程 PID {} 已结束），本次启动中止",
            key,
            pid.unwrap_or(0)
        ),
        Phase::Building => format!("已请求终止 {} 的启动前构建，正在中止…", key),
        Phase::Starting => format!("已请求终止 {} 的启动，正在回滚…", key),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // 各用例使用互不相同的 key：登记表是进程级全局的
    #[test]
    fn begin_phase_and_end_roundtrip() {
        let k = "t/roundtrip";
        assert_eq!(phase_of(k), None);
        {
            let _g = guard(k, Phase::Building);
            assert_eq!(phase_of(k), Some(Phase::Building));
            set_phase(k, Phase::Starting);
            assert_eq!(phase_of(k), Some(Phase::Starting));
        }
        assert_eq!(phase_of(k), None, "守卫离开作用域必须清理登记");
    }

    #[test]
    fn set_build_pid_cleared_when_phase_advances() {
        let k = "t/pid";
        let _g = guard(k, Phase::Building);
        set_build_pid(k, 4321);
        let a = snapshot();
        assert!(a.iter().any(|(key, p)| key == k && *p == Phase::Building));
        set_phase(k, Phase::Starting);
        let t = table().lock().unwrap();
        assert_eq!(t.get(k).unwrap().build_pid, None, "进入启动中后不应再持有构建 PID");
    }

    #[test]
    fn cancel_flag_lifecycle() {
        let k = "t/cancel";
        assert!(!cancel_requested(k));
        let _g = guard(k, Phase::Building);
        request_cancel(k);
        assert!(cancel_requested(k));
        drop(_g);
        assert!(!cancel_requested(k), "end 必须清除取消标记，避免影响下次启动");
    }

    #[test]
    fn cancel_if_active_only_for_inflight() {
        let k = "t/idle";
        assert!(cancel_if_active(k).is_none(), "无进行中任务时应走正常 stop");

        let g = guard(k, Phase::Starting);
        let msg = cancel_if_active(k).expect("启动中应可取消");
        assert!(msg.contains("终止") && msg.contains(k), "{msg}");
        assert!(cancel_requested(k));
        drop(g);
    }

    /// 真链路：模拟长构建进程 → 取消 → 进程树确实被结束（「停止」能终止任务的关键）
    #[test]
    #[cfg(windows)]
    fn cancel_if_active_kills_build_process_tree() {
        let k = "t/buildkill";
        let _g = guard(k, Phase::Building);
        let mut child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn 模拟构建进程");
        let pid = child.id();
        set_build_pid(k, pid);
        assert!(child.try_wait().unwrap().is_none(), "构建进程应在运行中");

        let msg = cancel_if_active(k).expect("构建中应可取消");
        assert!(msg.contains("已终止") && msg.contains(&pid.to_string()), "{msg}");
        // taskkill 是异步收尾，给一点时间后必须真的退出
        let mut gone = false;
        for _ in 0..50 {
            if child.try_wait().unwrap().is_some() {
                gone = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(gone, "取消后构建进程必须被终止（PID {pid}）");
    }
}
