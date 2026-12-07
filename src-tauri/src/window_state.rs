//! 窗口状态持久化：位置/窗口模式/尺寸/所在显示器签名（物理像素）。
//!
//! 数据结构（window.json，字段向后兼容）：
//! - v2：{ x, y, w, h, mode: "normal"|"maximized"|"fullscreen", monitor: {name,x,y,w,h} }
//! - v1（旧）：{ x, y, w, h, maximized: bool } —— 读取时 maximized 推导为 mode，
//!   新写入不再输出该字段（旧字段在解析时被忽略/吸收，损坏即整体回退默认）。
//!
//! 恢复策略（逐级回退，分两阶段执行）：
//! 1. 隐藏期间（restore）：只挪回「保存时所在的那块屏」（位置不影响栅格），
//!    尺寸/模式变化记入 PENDING，等窗口可见后应用——隐藏期间改尺寸会让
//!    WebView2 合成器停在前尺寸的最后一帧，show 后一直呈现旧帧；
//! 2. 可见后（apply_pending，由 startup::reveal 调用）：最大化/全屏/尺寸还原，
//!    可见 resize 与用户手动操作同路径，合成器逐帧跟随；
//! 3. 普通模式优先还原到「保存时所在的那块屏幕」（先按设备名匹配，再按几何匹配），
//!    尺寸按目标屏收敛（分辨率变小不致越界）；
//! 4. 目标屏不可用 → 退而校验矩形与任一当前显示器的可见交区（≥ MIN_VISIBLE）；
//! 5. 仍不可见 / 数据损坏 / 尺寸异常 → 回退默认窗口配置（tauri.conf.json：1220x800 居中）。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 窗口模式（普通/最大化/全屏）
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum WindowMode {
    Normal,
    Maximized,
    Fullscreen,
}

/// 所在显示器签名：设备名 + 几何。设备名（如 \\.\DISPLAY1）在重插显示器或
/// 驱动更新后可能重排，故恢复时先按名匹配、失败再按几何匹配，皆不中视为屏已不可用
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct MonitorSig {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// 窗口模式；旧格式文件无此字段（Option 兼容），load 时归一
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<WindowMode>,
    /// 保存时所在显示器；旧格式文件无此字段
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<MonitorSig>,
    /// v1 遗留字段：仅读取兼容（skip_serializing 保证新文件不再写出）
    #[serde(default, skip_serializing)]
    pub maximized: Option<bool>,
}

impl WindowState {
    /// 归一化模式：显式 mode 优先，旧格式按 maximized 布尔推导，皆无按普通窗口
    fn norm_mode(&self) -> WindowMode {
        self.mode.unwrap_or(if self.maximized == Some(true) {
            WindowMode::Maximized
        } else {
            WindowMode::Normal
        })
    }
}

/// 交区判定阈值：可见部分宽高都 ≥ 此值才算「用户还能找到窗口」
const MIN_VISIBLE: i32 = 120;

fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("window.json")
}

/// 读取状态：文件缺失 / JSON 损坏 / 字段类型不符 / 尺寸异常 一律 None（走默认回退）。
/// 读取成功时归一化 mode（旧格式 maximized 布尔推导），使后续写盘收敛为 v2 格式
pub fn load(data_dir: &Path) -> Option<WindowState> {
    let text = std::fs::read_to_string(state_path(data_dir)).ok()?;
    let mut st: WindowState = serde_json::from_str(&text).ok()?;
    // 明显损坏的尺寸按没有处理
    if st.w < 200 || st.h < 150 {
        return None;
    }
    st.mode = Some(st.norm_mode());
    st.maximized = None;
    Some(st)
}

pub fn save(data_dir: &Path, st: &WindowState) -> Result<(), String> {
    let json = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    std::fs::write(state_path(data_dir), json).map_err(|e| format!("写入窗口状态失败: {e}"))
}

/// 当前可用显示器快照（name, x, y, w, h）
type MonRect = (String, i32, i32, u32, u32);

fn snapshot_monitors(window: &tauri::WebviewWindow) -> Vec<MonRect> {
    window
        .available_monitors()
        .map(|ms| {
            ms.iter()
                .map(|m| {
                    let p = m.position();
                    let s = m.size();
                    (m.name().map(|s| s.to_string()).unwrap_or_default(), p.x, p.y, s.width, s.height)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 窗口矩形与某显示器的交区宽高
fn intersect(wh: (i32, i32, u32, u32), mon: (i32, i32, u32, u32)) -> (i32, i32) {
    let (x, y, w, h) = wh;
    let ix = (x + w as i32).min(mon.0 + mon.2 as i32) - x.max(mon.0);
    let iy = (y + h as i32).min(mon.1 + mon.3 as i32) - y.max(mon.1);
    (ix, iy)
}

/// 窗口矩形 (x, y, w, h) 是否与任一显示器有足够大的可见交区
pub fn visible_on_any_monitor(x: i32, y: i32, w: u32, h: u32, monitors: &[(String, i32, i32, u32, u32)]) -> bool {
    if monitors.is_empty() {
        return false;
    }
    monitors
        .iter()
        .any(|m| {
            let (ix, iy) = intersect((x, y, w, h), (m.1, m.2, m.3, m.4));
            ix >= MIN_VISIBLE && iy >= MIN_VISIBLE
        })
}

/// 在可用显示器中找「保存时所在的那块屏」：先按设备名精确匹配，失败再按
/// 几何（位置+尺寸）匹配——设备名重排但显示器还在的场景靠几何兜底
fn find_saved_monitor(sig: &MonitorSig, monitors: &[MonRect]) -> Option<MonRect> {
    if let Some(m) = monitors.iter().find(|m| m.0 == sig.name) {
        return Some(m.clone());
    }
    monitors
        .iter()
        .find(|m| m.1 == sig.x && m.2 == sig.y && m.3 == sig.w && m.4 == sig.h)
        .cloned()
}

/// 从窗口读当前状态（隐藏窗口也可读；最小化时 Windows 会报告 -32000 的
/// 虚假坐标，此时不保存以免覆盖有效状态；尺寸异常返回 None 不保存）
pub fn capture(window: &tauri::WebviewWindow) -> Option<WindowState> {
    if window.is_minimized().unwrap_or(false) {
        return None;
    }
    let pos = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    if size.width == 0 || size.height == 0 {
        return None;
    }
    // 所在屏 = 与窗口矩形交区最大的显示器（跨屏骑缝时取占比更大的那块）
    let monitors = snapshot_monitors(window);
    let wh = (pos.x, pos.y, size.width, size.height);
    let monitor = monitors
        .iter()
        .map(|m| {
            let (ix, iy) = intersect(wh, (m.1, m.2, m.3, m.4));
            (i64::from(ix) * i64::from(iy), m)
        })
        .filter(|(area, _)| *area > 0)
        .max_by_key(|(area, _)| *area)
        .map(|(_, m)| MonitorSig { name: m.0.clone(), x: m.1, y: m.2, w: m.3, h: m.4 });
    let mode = if window.is_fullscreen().unwrap_or(false) {
        WindowMode::Fullscreen
    } else if window.is_maximized().unwrap_or(false) {
        WindowMode::Maximized
    } else {
        WindowMode::Normal
    };
    Some(WindowState {
        x: pos.x,
        y: pos.y,
        w: size.width,
        h: size.height,
        mode: Some(mode),
        monitor,
        maximized: None,
    })
}

/// 启动时恢复的「待可见应用项」。
///
/// 为什么存在：窗口以 visible:false 创建（默认 1220x800），隐藏期间对窗口
/// 执行 maximize()/set_size() 虽然会让 WebView2 子窗口与 DOM 按新尺寸布局，
/// 但合成器在宿主窗口隐藏期间不提交帧——show 之后持续呈现「旧尺寸最后一帧」，
/// 表现为 DOM 探针全部正确、屏幕下半截停在旧帧（用户机器 2026-12-07 实测，
/// 隐藏期间的 resync/set_bounds 全都救不回来）。
/// 因此恢复流程拆成两段：隐藏期间只做无害的挪屏（位置不影响栅格），
/// 真正的尺寸/模式变化延迟到窗口可见后由 startup::reveal 调 apply_pending 执行——
/// 可见状态下的 resize/maximize 与用户手动操作同路径，合成器逐帧跟随。
#[derive(Clone, Copy, Debug)]
pub enum PendingRestore {
    Fullscreen,
    Maximized,
    Normal { x: i32, y: i32, w: u32, h: u32 },
}

static PENDING: std::sync::Mutex<Option<PendingRestore>> = std::sync::Mutex::new(None);

/// 启动时恢复（第一阶段，窗口仍隐藏）：只挪屏 + 记录待应用项，不改尺寸/模式。
/// 窗口可见后由 `apply_pending` 完成第二阶段。
pub fn restore(window: &tauri::WebviewWindow, data_dir: &Path) {
    let Some(st) = load(data_dir) else {
        // 数据缺失/损坏/尺寸异常 → 默认窗口配置（tauri.conf.json 的居中布局）
        let _ = window.center();
        return;
    };
    match st.norm_mode() {
        WindowMode::Fullscreen => {
            // 先挪回保存时的屏幕再全屏：启动时窗口在主屏居中，OS 按「窗口当前
            // 所在屏」执行全屏/最大化，不先挪屏就会落到主屏而非上次的副屏
            move_to_saved_monitor(window, &st);
            set_pending(Some(PendingRestore::Fullscreen));
        }
        WindowMode::Maximized => {
            move_to_saved_monitor(window, &st);
            set_pending(Some(PendingRestore::Maximized));
        }
        WindowMode::Normal => {
            let monitors = snapshot_monitors(window);
            // 首选：保存时所在的那块屏仍在，位置原样还原，尺寸按屏收敛
            if let Some(sig) = st.monitor.as_ref().and_then(|m| find_saved_monitor(m, &monitors)) {
                set_pending(Some(PendingRestore::Normal {
                    x: st.x,
                    y: st.y,
                    w: st.w.min(sig.3),
                    h: st.h.min(sig.4),
                }));
                return;
            }
            // 次选：目标屏没了，但矩形与现存的某块屏仍有足够大的可见交区
            if visible_on_any_monitor(st.x, st.y, st.w, st.h, &monitors) {
                set_pending(Some(PendingRestore::Normal { x: st.x, y: st.y, w: st.w, h: st.h }));
                return;
            }
            // 兜底：默认窗口配置（居中）
            let _ = window.center();
        }
    }
}

fn set_pending(p: Option<PendingRestore>) {
    if let Ok(mut g) = PENDING.lock() {
        *g = p;
    }
}

/// 恢复第二阶段：窗口可见后应用待恢复项。可见状态下的 resize/maximize 是
/// WebView2 合成器逐帧跟随的标准路径（与用户交互同路径），不会停留旧帧。
/// 由 startup::reveal 在 show 之后调用；无待应用项时为空操作。
pub fn apply_pending(window: &tauri::WebviewWindow) {
    let pending = PENDING.lock().ok().and_then(|mut g| g.take());
    let Some(p) = pending else { return };
    match p {
        PendingRestore::Fullscreen => {
            let _ = window.set_fullscreen(true);
        }
        PendingRestore::Maximized => {
            let _ = window.maximize();
        }
        PendingRestore::Normal { x, y, w, h } => {
            let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
            let _ = window.set_size(tauri::PhysicalSize::new(w, h));
        }
    }
}

/// 最大化/全屏恢复的挪屏：优先按显示器签名找「保存时所在的那块屏」并挪到其
/// 左上角；屏不可用则仅在原矩形仍有足够可见交区时按原位置挪回；两者皆不满足
/// 则不挪（OS 按窗口当前所在屏收敛，等价于安全回退）
fn move_to_saved_monitor(window: &tauri::WebviewWindow, st: &WindowState) {
    let monitors = snapshot_monitors(window);
    let target = match st.monitor.as_ref().and_then(|m| find_saved_monitor(m, &monitors)) {
        Some(sig) => Some((sig.1, sig.2)),
        // 签名找不到屏，但保存的矩形仍可见 → 挪回原位置（分辨率变化等场景）
        None if visible_on_any_monitor(st.x, st.y, st.w, st.h, &monitors) => Some((st.x, st.y)),
        None => None,
    };
    if let Some((x, y)) = target {
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn main_mon() -> MonRect {
        ("DISPLAY1".into(), 0, 0, 1920, 1080)
    }
    fn right_mon() -> MonRect {
        ("DISPLAY2".into(), 1920, 0, 1920, 1080) // 3840 宽双屏
    }

    fn monitors(v: &[MonRect]) -> Vec<MonRect> {
        v.to_vec()
    }

    #[test]
    fn visibility_scenarios() {
        let ms = monitors(&[main_mon(), right_mon()]);
        let main_only = monitors(&[main_mon()]);
        // 主屏内正常
        assert!(visible_on_any_monitor(100, 100, 800, 600, &ms));
        // 副屏内正常
        assert!(visible_on_any_monitor(2000, 100, 800, 600, &ms));
        // 跨屏骑缝：两侧各露一半，可见
        assert!(visible_on_any_monitor(1600, 100, 800, 600, &ms));
        // 显示器被移除：窗口整体落在已消失的副屏区域 → 不可见
        assert!(!visible_on_any_monitor(2200, 100, 800, 600, &main_only));
        // 只剩一条 10px 缝 → 不可见（阈值拦截）
        assert!(!visible_on_any_monitor(1910, 100, 800, 600, &main_only));
        // 分辨率改变：窗口大部分越界、剩 150px 可见 → 可见（≥120）
        assert!(visible_on_any_monitor(1800, 0, 800, 600, &main_only));
        // 完全在屏幕外
        assert!(!visible_on_any_monitor(-3000, -3000, 800, 600, &main_only));
        // 没有显示器信息 → 不可见（走回退）
        assert!(!visible_on_any_monitor(100, 100, 800, 600, &[]));
    }

    #[test]
    fn save_load_roundtrip_and_sanity() {
        let dir = std::env::temp_dir().join("sp-winstate-test");
        let _ = std::fs::create_dir_all(&dir);
        let st = WindowState {
            x: 300,
            y: 200,
            w: 1280,
            h: 800,
            mode: Some(WindowMode::Normal),
            monitor: Some(MonitorSig { name: "DISPLAY1".into(), x: 0, y: 0, w: 1920, h: 1080 }),
            maximized: None,
        };
        save(&dir, &st).unwrap();
        let back = load(&dir).unwrap();
        assert_eq!(back.x, 300);
        assert_eq!(back.norm_mode(), WindowMode::Normal);
        assert_eq!(back.monitor.as_ref().unwrap().name, "DISPLAY1");
        // 尺寸过小视为损坏
        save(
            &dir,
            &WindowState { x: 0, y: 0, w: 100, h: 100, mode: Some(WindowMode::Normal), monitor: None, maximized: None },
        )
        .unwrap();
        assert!(load(&dir).is_none(), "过小尺寸应判损坏返回 None");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// v1 旧格式兼容：无 mode/monitor 字段，maximized 布尔推导模式，
    /// 经 load 归一化后再保存即为 v2 格式（带 mode，不带 maximized）
    #[test]
    fn legacy_v1_format_compat() {
        let dir = std::env::temp_dir().join("sp-winstate-legacy-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("window.json");
        // 最大化
        std::fs::write(&path, r#"{"x":10,"y":20,"w":1220,"h":800,"maximized":true}"#).unwrap();
        let st = load(&dir).unwrap();
        assert_eq!(st.norm_mode(), WindowMode::Maximized);
        assert!(st.monitor.is_none());
        // 非最大化
        std::fs::write(&path, r#"{"x":10,"y":20,"w":1220,"h":800,"maximized":false}"#).unwrap();
        let st2 = load(&dir).unwrap();
        assert_eq!(st2.norm_mode(), WindowMode::Normal);
        // 归一化后重新落盘：v2 格式带 mode，不再回写遗留字段
        save(&dir, &st2).unwrap();
        let json = std::fs::read_to_string(&path).unwrap();
        assert!(!json.contains("maximized"), "v2 格式不应再输出 maximized 字段: {json}");
        assert!(json.contains(r#""mode": "normal""#), "应输出 mode 字段: {json}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// JSON 损坏（截断/类型错）→ load 返回 None，走默认回退
    #[test]
    fn corrupted_json_returns_none() {
        let dir = std::env::temp_dir().join("sp-winstate-corrupt-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("window.json");
        std::fs::write(&path, r#"{"x":1,"y":2,"w":12"#).unwrap(); // 截断
        assert!(load(&dir).is_none());
        std::fs::write(&path, r#"{"x":"bad","y":2,"w":800,"h":600}"#).unwrap(); // 类型错
        assert!(load(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn monitor_matching() {
        let ms = monitors(&[main_mon(), right_mon()]);
        // 名字精确匹配
        let sig = MonitorSig { name: "DISPLAY2".into(), x: 1920, y: 0, w: 1920, h: 1080 };
        assert_eq!(find_saved_monitor(&sig, &ms).unwrap().0, "DISPLAY2");
        // 名字失效（设备重排后同名异屏）：按几何兜底
        let sig = MonitorSig { name: "DISPLAY9".into(), x: 1920, y: 0, w: 1920, h: 1080 };
        assert_eq!(find_saved_monitor(&sig, &ms).unwrap().0, "DISPLAY2");
        // 目标屏已移除：名字与几何都匹配不上 → None（回退可见性校验/默认）
        let sig = MonitorSig { name: "DISPLAY3".into(), x: 3840, y: 0, w: 1920, h: 1080 };
        assert!(find_saved_monitor(&sig, &ms).is_none());
    }
}
