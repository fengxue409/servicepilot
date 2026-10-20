//! WebView2 渲染进程挂死自愈看门狗。
//!
//! 背景：`window.hide()` 走 WebView2 `SetIsVisible(false)`，渲染器被挂起（托盘常驻的
//! 预期行为）；但长时间运行中渲染进程可能崩溃或永久挂起（GPU 驱动重置、内存压力、
//! 遮挡计算误判等），WebView2 不会自动恢复——窗口从此黑屏，只能重启应用。
//!
//! 方案（零新依赖）：前端仅在页面可见时每 3s 发一次 `ui_heartbeat`；本模块每 5s 巡检——
//! 窗口可见且连续 15s 无心跳 ⇒ 判定渲染挂死 ⇒ 重载主视图（UI 无状态轮询型，重载即恢复）。
//! 隐藏/最小化时渲染器挂起、心跳停止是预期行为，巡检自动跳过。
//! 重载带冷却 + 滚动预算，防崩溃风暴；预算耗尽停用自动恢复并落日志（webview-recovery.log）。

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::Manager;

/// 前端心跳间隔（app.js 侧 setInterval 周期，须与 TIMEOUT 保持 1:5 余量）
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(3);
/// 巡检周期
const POLL_EVERY: Duration = Duration::from_secs(5);
/// 无心跳超过该时长视为「无近期心跳」（5 个心跳周期）
const TIMEOUT: Duration = Duration::from_secs(15);
/// 转可见/重载后等待首个心跳的宽限（覆盖渲染器从挂起恢复、页面重载初始化的耗时）
const GRACE: Duration = Duration::from_secs(15);

/// 前端存活状态（AppState 持有，`ui_heartbeat` 命令写入）
pub struct UiAlive {
    /// 最近一次心跳时刻
    pub last: Mutex<Option<Instant>>,
    /// 开始观察「无近期心跳」的时刻（None = 未在观察）
    pub armed: Mutex<Option<Instant>>,
}

impl UiAlive {
    pub fn new() -> Self {
        Self { last: Mutex::new(None), armed: Mutex::new(None) }
    }

    /// 前端心跳：刷新最近活跃时刻，解除观察态
    pub fn beat(&self) {
        *self.last.lock().unwrap() = Some(Instant::now());
        *self.armed.lock().unwrap() = None;
    }
}

// ---------------- 重载预算（纯策略，可单测） ----------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// 允许重载
    Allowed,
    /// 冷却期内（距上次重载太近，防同一次崩溃的重载风暴）
    Cooldown,
    /// 滚动窗口内重载次数已满，停用自动恢复
    BudgetExhausted,
}

#[derive(Clone, Copy)]
pub struct ReloadPolicy {
    pub cooldown: Duration,
    pub window: Duration,
    pub max_in_window: u32,
}

impl Default for ReloadPolicy {
    fn default() -> Self {
        // 冷却 30s：吸收单次崩溃连发的失败事件；窗口 10min 最多 3 次：
        // 正常偶发崩溃完全够用，若 10 分钟崩 3 次说明环境有问题，重载风暴只会雪上加霜
        Self { cooldown: Duration::from_secs(30), window: Duration::from_secs(600), max_in_window: 3 }
    }
}

/// 判定当前是否允许重载（不修改状态）
pub fn decide(reloads: &VecDeque<Instant>, policy: &ReloadPolicy, now: Instant) -> Decision {
    if let Some(&last) = reloads.back() {
        if now.duration_since(last) < policy.cooldown {
            return Decision::Cooldown;
        }
    }
    let in_window = reloads.iter().filter(|&&t| now.duration_since(t) < policy.window).count() as u32;
    if in_window >= policy.max_in_window {
        return Decision::BudgetExhausted;
    }
    Decision::Allowed
}

/// 记录一次重载，并清掉滚动窗口之外的旧记录
pub fn record(reloads: &mut VecDeque<Instant>, policy: &ReloadPolicy, now: Instant) {
    reloads.push_back(now);
    while reloads.front().is_some_and(|&t| now.duration_since(t) >= policy.window) {
        reloads.pop_front();
    }
}

// ---------------- 看门狗 ----------------

pub struct Watchdog {
    alive: Arc<UiAlive>,
    reloads: Mutex<VecDeque<Instant>>,
    policy: ReloadPolicy,
    log_path: PathBuf,
}

impl Watchdog {
    pub fn new(alive: Arc<UiAlive>, data_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&data_dir);
        Self { alive, reloads: Mutex::new(VecDeque::new()), policy: ReloadPolicy::default(), log_path: data_dir.join("webview-recovery.log") }
    }

    /// 后台巡检线程入口
    pub fn run(self: Arc<Self>, app: tauri::AppHandle) {
        loop {
            std::thread::sleep(POLL_EVERY);
            if let Some(w) = app.get_webview_window("main") {
                self.tick(&w);
            }
        }
    }

    /// 单次巡检：窗口可见且持续无心跳 ⇒ 判死 ⇒ 按预算重载
    pub fn tick(&self, w: &tauri::WebviewWindow<tauri::Wry>) {
        // 隐藏/最小化时 WebView2 挂起渲染器，心跳停止是预期行为：清观察态直接跳过
        let visible = matches!(w.is_visible(), Ok(true)) && !matches!(w.is_minimized(), Ok(true));
        if !visible {
            *self.alive.last.lock().unwrap() = None;
            *self.alive.armed.lock().unwrap() = None;
            return;
        }
        let now = Instant::now();
        let has_recent_beat = self
            .alive
            .last
            .lock()
            .unwrap()
            .is_some_and(|t| now.duration_since(t) < TIMEOUT);
        if has_recent_beat {
            *self.alive.armed.lock().unwrap() = None;
            return;
        }
        // 无近期心跳：先进入/延续观察态，宽限期内不打扰（渲染器恢复、页面初始化需要时间）
        let armed_at = *self.alive.armed.lock().unwrap();
        if armed_at.is_none() {
            *self.alive.armed.lock().unwrap() = Some(now);
            return;
        }
        if now.duration_since(armed_at.unwrap()) < GRACE {
            return;
        }
        // 判死：按预算决定是否重载
        match decide(&self.reloads.lock().unwrap(), &self.policy, now) {
            Decision::Allowed => {
                record(&mut self.reloads.lock().unwrap(), &self.policy, now);
                // 重置观察态：重载后页面重新 init，给足宽限等首个心跳
                *self.alive.last.lock().unwrap() = None;
                *self.alive.armed.lock().unwrap() = Some(now);
                let ok = w.reload().is_ok();
                self.log(format!(
                    "渲染进程无心跳超过 {:?}（窗口可见），已{}自动重载主视图",
                    TIMEOUT + GRACE,
                    if ok { "" } else { "尝试" }
                ));
            }
            d => {
                // 只在状态翻转时记一条，避免日志刷屏
                if armed_at.unwrap().elapsed() < GRACE + POLL_EVERY {
                    self.log(format!("渲染进程无心跳，重载跳过：{:?}（自动恢复已停用，请重启应用）", d));
                }
            }
        }
    }

    fn log(&self, line: String) {
        eprintln!("[ServicePilot][webview-recovery] {}", line);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.log_path) {
            let _ = writeln!(f, "{} {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_reload_allowed_then_cooldown_blocks() {
        let p = ReloadPolicy::default();
        let mut q = VecDeque::new();
        let t0 = Instant::now();
        assert_eq!(decide(&q, &p, t0), Decision::Allowed);
        record(&mut q, &p, t0);
        // 冷却期内（含边界前一瞬）拒绝
        assert_eq!(decide(&q, &p, t0 + p.cooldown - Duration::from_secs(1)), Decision::Cooldown);
        // 冷却期后允许
        assert_eq!(decide(&q, &p, t0 + p.cooldown), Decision::Allowed);
    }

    #[test]
    fn budget_exhausted_then_old_records_expire() {
        let p = ReloadPolicy { cooldown: Duration::ZERO, window: Duration::from_secs(100), max_in_window: 3 };
        let mut q = VecDeque::new();
        let t0 = Instant::now();
        for i in 0..3 {
            assert_eq!(decide(&q, &p, t0), Decision::Allowed, "第 {} 次应允许", i + 1);
            record(&mut q, &p, t0);
        }
        assert_eq!(decide(&q, &p, t0), Decision::BudgetExhausted);
        // 窗口滑走后预算恢复（长健康期重置预算：相隔数小时的失败互不挤占）
        assert_eq!(decide(&q, &p, t0 + p.window), Decision::Allowed);
        record(&mut q, &p, t0 + p.window);
        assert_eq!(q.len(), 1, "窗口外旧记录应被清掉");
    }

    #[test]
    fn beat_clears_armed_state() {
        let a = UiAlive::new();
        *a.armed.lock().unwrap() = Some(Instant::now());
        a.beat();
        assert!(a.last.lock().unwrap().is_some());
        assert!(a.armed.lock().unwrap().is_none(), "心跳到达应解除观察态");
    }
}
