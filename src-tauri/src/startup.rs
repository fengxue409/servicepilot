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

/// 窗口级自愈：制造两次**真实的窗口尺寸变化**，强制 WebView2 全量重光栅。
///
/// 为什么存在：本机 WebView2 合成器存在「持续产帧但按陈旧视口布局」的顽疾
/// （2026-12-07 10:31 实测：DOM/心跳全程 js=1920x1032 card bottom=1008 零变化、
/// 屏幕却呈现按 ~610 高排版的帧，内容还是新会话的）——webview 级 set_bounds
/// 抖动（哪怕带真实间隔）对它无效。历史经验里唯一有效的恢复手段是用户手动
/// 拖一下窗口：窗口级的真实尺寸变化。这里把它程序化：
/// 最大化态下 set_size(+2px) 会被 OS 拉回普通态（实测记录），紧接 maximize()
/// 还原——两次真实 WM_SIZE，+2px 肉眼不可辨。非最大化走原有的 ±1px 抖动。
pub fn window_level_heal(w: &tauri::WebviewWindow) {
    let Ok(sz) = w.inner_size() else { return };
    if sz.width < 8 || sz.height < 8 {
        return;
    }
    if w.is_maximized().unwrap_or(false) {
        // 最大化：set_size 触发退出最大化（真实窗口变化 #1），再最大化回来（#2）
        let _ = w.set_size(tauri::PhysicalSize::new(sz.width + 2, sz.height + 2));
        thread::sleep(Duration::from_millis(120));
        let _ = w.maximize();
    } else {
        let _ = w.set_size(tauri::PhysicalSize::new(sz.width - 1, sz.height));
        thread::sleep(Duration::from_millis(80));
        let _ = w.set_size(tauri::PhysicalSize::new(sz.width, sz.height));
    }
    log_resync(sz);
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
        // 窗口状态恢复分两阶段：隐藏期间只挪了屏（见 window_state::restore），
        // 真正的尺寸/模式变化在这里——窗口**可见后**——才应用。隐藏期间
        // maximize/set_size 会让 WebView2 合成器停在前尺寸的最后一帧，show 后
        // 一直呈现旧帧（DOM 尺寸正确、屏幕下半截停在旧布局，resync 无效）；
        // 可见 resize 与用户手动最大化同路径，合成器逐帧跟随。
        std::thread::spawn(move || {
            // 先给创建尺寸的首帧留一拍呈现时间，再执行可见恢复，
            // 避免首帧未提交就切到最大化、合成器直接沿用旧表面
            thread::sleep(Duration::from_millis(120));
            crate::window_state::apply_pending(&w);
            // 显示后补一次边界对齐，覆盖 WebView2 不跟随可见 resize 的版本
            resync_webview(&w);
            // 本机合成器顽疾（见 window_level_heal 注释）：可见 maximize 之后
            // 仍可能按陈旧视口持续产帧。启动期无条件做两次窗口级自愈循环，
            // 与用户手动拖窗口同效；350ms/2.4s 覆盖慢机器的动画与加载时长。
            for delay in [350u64, 2400] {
                thread::sleep(Duration::from_millis(delay));
                window_level_heal(&w);
            }
            thread::sleep(Duration::from_millis(700));
            resync_webview(&w);
        });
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
