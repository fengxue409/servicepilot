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

/// 把 WebView2 的控制器边界重新对齐到窗口当前客户区。
///
/// 为什么需要：窗口以 `visible: false` 创建、期间按上次状态 restore 尺寸/最大化，
/// 以及自绘标题栏的 8 向缩放走 `start_resize_dragging`，这两种路径下 Windows 上
/// WebView2 子窗口可能不跟随窗口尺寸——DOM 仍按旧尺寸布局（卡片按旧高度收口、
/// 下方整片空白），只有再手动拉一下窗口才恢复。这里显式重置一次边界。
pub fn resync_webview(w: &tauri::WebviewWindow) {
    let Ok(sz) = w.inner_size() else { return };
    if sz.width < 4 || sz.height < 4 {
        return;
    }
    let set = |width: u32, height: u32| {
        let _ = w.as_ref().set_bounds(tauri::Rect {
            position: tauri::Position::Physical(tauri::PhysicalPosition::new(0, 0)),
            size: tauri::Size::Physical(tauri::PhysicalSize::new(width, height)),
        });
    };
    // 关键：传相同尺寸时 wry/WebView2 直接 no-op，只有边界**真的变化**才会
    // 触发 WM_SIZE → 控制器重建后备缓冲并整帧重画。所以先小 1px 再还原。
    // 且两次调用之间必须隔出真实时间（≥一帧）：背靠背执行会被合成器在同一
    // vsync 内合并成「净变化为零」，不产生任何中间帧（2026-12-07 用户机器
    // 实测 3 次 resync 全部无效的根因之一）。
    set(sz.width - 1, sz.height);
    thread::sleep(Duration::from_millis(40));
    set(sz.width, sz.height);
    // 非最大化时再补一次窗口级抖动，覆盖 WebView2 忽略 webview 级 bounds 的版本
    if !w.is_maximized().unwrap_or(false) {
        let _ = w.set_size(tauri::PhysicalSize::new(sz.width + 1, sz.height));
        let _ = w.set_size(tauri::PhysicalSize::new(sz.width, sz.height));
    }
    log_resync(sz);
}

/// 表面重建落盘（与前端心跳共用同一日志，便于定位「界面停在旧帧」类问题）
fn log_resync(sz: tauri::PhysicalSize<u32>) {
    use std::io::Write;
    let p = servicepilot::util::data_dir().join("webview-size.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{t} resync webview -> {}x{}", sz.width, sz.height);
    }
}

/// 显示主窗口（幂等，可安全从页面事件 / IPC 命令 / 兜底定时器多处调用）
pub fn reveal(app: &tauri::AppHandle) {
    // 主视图可能尚未创建：Tauri 的 setup 先于配置窗口执行，冷启动时 WebView2
    // 初始化可能超过兜底 3 秒——此时不消耗显示许可，把显示机会留给下一次
    // 触发（window_ready 在 webview 内执行，届时窗口必然存在）
    let Some(w) = app.get_webview_window("main") else {
        note_reveal(app, "no-window-yet");
        return;
    };
    if !take_reveal(&REVEALED) {
        note_reveal(app, "flag-already-taken");
        return;
    }
    let shown = w.show();
    note_reveal(app, &format!("show called ok={}", shown.is_ok()));
    let _ = w.unminimize();
    let _ = w.set_focus();
    std::thread::sleep(Duration::from_millis(300));
    note_reveal(app, &format!("is_visible_after_show={:?}", w.is_visible()));
    // 窗口状态恢复分两阶段：隐藏期间只挪了屏（见 window_state::restore），
    // 真正的尺寸/模式变化在这里——窗口**可见后**——才应用。隐藏期间
    // maximize/set_size 会让 WebView2 合成器停在前尺寸的最后一帧，show 后
    // 一直呈现旧帧；可见 resize 与用户手动最大化同路径，合成器逐帧跟随。
    std::thread::spawn(move || {
        // 先给创建尺寸的首帧留一拍呈现时间，再执行可见恢复，
        // 避免首帧未提交就切到最大化、合成器直接沿用旧表面
        thread::sleep(Duration::from_millis(120));
        crate::window_state::apply_pending(&w);
        // 启动期不再做任何无条件自愈（resync 抖动 / 窗口级 +2px 循环 /
        // webview 隐显切换均已移除）：GPU 合成已默认恢复（进程内移除了
        // WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS），这些 blanket 自愈在健康
        // 环境下全部是肉眼可见的闪烁（2026-12-07 连拍实测 17 次跳变）。
        // 兜底职责交给心跳探针：verify_webview_size 检出 >8px 失配时
        // 才做 resync_webview，健康时零干预、零闪烁。
    });
}

/// reveal 路径取证日志（追加到 data/startup-debug.log，失败静默）
fn note_reveal(app: &tauri::AppHandle, line: &str) {
    use std::io::Write;
    let dir = app
        .try_state::<crate::AppState>()
        .map(|s| s.data_dir.clone())
        .unwrap_or_else(|| std::env::temp_dir());
    let p = dir.join("startup-debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{t} {line}");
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
