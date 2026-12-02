//! 启动显示：窗口初始隐藏 → 页面就绪或超时后显示，消除 WebView2 首帧黑/白闪。
//!
//! 双触发 + 幂等：① 前端入口脚本执行即调用 `window_ready` → 立即显示；
//! ② 3 秒兜底定时器 → 入口脚本异常或 IPC 丢失时仍能显示（不能让用户对着
//! 隐藏窗口干等）。显示后 watchdog 才开始心跳巡检（隐藏时它自动跳过）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use tauri::Manager;

static REVEALED: AtomicBool = AtomicBool::new(false);
static PAGE_LOADED: AtomicBool = AtomicBool::new(false);

/// 页面加载完成标记（由 on_page_load(Finished) 写入）
pub fn mark_page_loaded() {
    PAGE_LOADED.store(true, Ordering::SeqCst);
}

/// 页面加载超时兜底：Tauri 2 的 PageLoadEvent 只有 Started/Finished，
/// 没有 Failed；12 秒内未完成加载即视为失败，写错误日志并退出。
/// 本地前端资源加载应在秒级完成，12 秒留足 WebView2 冷启动余量。
pub fn schedule_load_check(app: tauri::AppHandle, data_dir: PathBuf) {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(12));
        if !PAGE_LOADED.load(Ordering::SeqCst) {
            crate::crash::report(
                &app,
                &data_dir,
                "页面加载失败",
                "主视图 12 秒内未完成加载，应用即将退出",
                "",
            );
        }
    });
}

/// 取一次显示许可（纯逻辑，幂等：只有首次返回 true）
fn take_reveal(flag: &AtomicBool) -> bool {
    !flag.swap(true, Ordering::SeqCst)
}

/// 显示主窗口（幂等，可安全从页面事件 / IPC 命令 / 兜底定时器多处调用）
pub fn reveal(app: &tauri::AppHandle) {
    if !take_reveal(&REVEALED) {
        return;
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 兜底定时器：3 秒后无论如何都显示，防止前端异常导致窗口永久隐藏
pub fn schedule_fallback(app: tauri::AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(3));
        reveal(&app);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_is_idempotent() {
        let flag = AtomicBool::new(false);
        assert!(take_reveal(&flag), "首次触发应显示窗口");
        assert!(!take_reveal(&flag), "第二次触发不应重复 show");
        assert!(!take_reveal(&flag));
    }
}
