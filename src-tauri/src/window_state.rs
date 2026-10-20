//! 窗口状态持久化：位置/尺寸/最大化（物理像素）。
//! 多显示器边界：保存的矩形与任一当前显示器的可见交区过小 ⇒ 回退安全默认（居中）。
//! 最大化状态直接恢复最大化（OS 自会收敛到当前屏，无需校验位置）。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

/// 交区判定阈值：可见部分宽高都 ≥ 此值才算「用户还能找到窗口」
const MIN_VISIBLE: i32 = 120;

fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("window.json")
}

pub fn load(data_dir: &Path) -> Option<WindowState> {
    let text = std::fs::read_to_string(state_path(data_dir)).ok()?;
    let st: WindowState = serde_json::from_str(&text).ok()?;
    // 明显损坏的尺寸按没有处理
    if st.w < 200 || st.h < 150 {
        return None;
    }
    Some(st)
}

pub fn save(data_dir: &Path, st: &WindowState) -> Result<(), String> {
    let json = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    std::fs::write(state_path(data_dir), json).map_err(|e| format!("写入窗口状态失败: {e}"))
}

/// 窗口矩形 (x, y, w, h) 是否与任一显示器有足够大的可见交区
pub fn visible_on_any_monitor(x: i32, y: i32, w: u32, h: u32, monitors: &[(i32, i32, u32, u32)]) -> bool {
    if monitors.is_empty() {
        return false;
    }
    monitors.iter().any(|(mx, my, mw, mh)| {
        let ix = (x + w as i32).min(mx + *mw as i32) - x.max(*mx);
        let iy = (y + h as i32).min(my + *mh as i32) - y.max(*my);
        ix >= MIN_VISIBLE && iy >= MIN_VISIBLE
    })
}

/// 从窗口读当前状态（隐藏窗口也可读；尺寸异常返回 None 不保存）
pub fn capture(window: &tauri::WebviewWindow) -> Option<WindowState> {
    let pos = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    if size.width == 0 || size.height == 0 {
        return None;
    }
    Some(WindowState {
        x: pos.x,
        y: pos.y,
        w: size.width,
        h: size.height,
        maximized: window.is_maximized().unwrap_or(false),
    })
}

/// 启动时恢复：校验通过则还原位置/尺寸/最大化，否则居中（安全回退）
pub fn restore(window: &tauri::WebviewWindow, data_dir: &Path) {
    // 最大化恢复最稳：无论显示器怎么变，OS 都会把最大化窗口收敛到当前屏
    if let Some(st) = load(data_dir) {
        if st.maximized {
            let _ = window.maximize();
            return;
        }
        let monitors: Vec<(i32, i32, u32, u32)> = window
            .available_monitors()
            .map(|ms| {
                ms.iter()
                    .map(|m| {
                        let p = m.position();
                        let s = m.size();
                        (p.x, p.y, s.width, s.height)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if visible_on_any_monitor(st.x, st.y, st.w, st.h, &monitors) {
            let _ = window.set_position(tauri::PhysicalPosition::new(st.x, st.y));
            let _ = window.set_size(tauri::PhysicalSize::new(st.w, st.h));
            return;
        }
    }
    let _ = window.center();
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: (i32, i32, u32, u32) = (0, 0, 1920, 1080);
    const RIGHT: (i32, i32, u32, u32) = (1920, 0, 1920, 1080); // 3840 宽双屏

    #[test]
    fn visibility_scenarios() {
        // 主屏内正常
        assert!(visible_on_any_monitor(100, 100, 800, 600, &[MAIN]));
        // 副屏内正常
        assert!(visible_on_any_monitor(2000, 100, 800, 600, &[MAIN, RIGHT]));
        // 跨屏骑缝：两侧各露一半，可见
        assert!(visible_on_any_monitor(1600, 100, 800, 600, &[MAIN, RIGHT]));
        // 显示器被移除：窗口整体落在已消失的副屏区域 → 不可见
        assert!(!visible_on_any_monitor(2200, 100, 800, 600, &[MAIN]));
        // 只剩一条 10px 缝 → 不可见（阈值拦截）
        assert!(!visible_on_any_monitor(1910, 100, 800, 600, &[MAIN]));
        // 分辨率改变：窗口大部分越界、剩 150px 可见 → 可见（≥120）
        assert!(visible_on_any_monitor(1800, 0, 800, 600, &[MAIN]));
        // 完全在屏幕外
        assert!(!visible_on_any_monitor(-3000, -3000, 800, 600, &[MAIN]));
        // 没有显示器信息 → 不可见（走回退）
        assert!(!visible_on_any_monitor(100, 100, 800, 600, &[]));
    }

    #[test]
    fn save_load_roundtrip_and_sanity() {
        let dir = std::env::temp_dir().join("sp-winstate-test");
        let _ = std::fs::create_dir_all(&dir);
        let st = WindowState { x: 300, y: 200, w: 1280, h: 800, maximized: false };
        save(&dir, &st).unwrap();
        let back = load(&dir).unwrap();
        assert_eq!(back.x, 300);
        assert_eq!(back.maximized, false);
        // 尺寸过小视为损坏
        save(&dir, &WindowState { x: 0, y: 0, w: 100, h: 100, maximized: false }).unwrap();
        assert!(load(&dir).is_none(), "过小尺寸应判损坏返回 None");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
