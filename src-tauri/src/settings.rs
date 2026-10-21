//! 应用设置：持久化到 data/settings.json；开机自启写 HKCU Run 注册表项。
//! 字段全部带默认值（#[serde(default)]），旧文件缺字段自动补齐。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 开机自启（登录后启动本工具，不自动启动服务）
    pub auto_start: bool,
    /// 服务异常退出等状态变化的通知
    pub notify: bool,
    /// 关闭窗口时最小化到托盘（false = 直接退出）
    pub close_to_tray: bool,
    /// 退出时终止所有运行中的服务（正常退出显式清扫 + 异常退出由 kill-on-close Job 兜底）
    pub kill_on_exit: bool,
    /// 界面主题：dark | light
    pub theme: String,
    /// 日志字号（px）：主日志面板与首页日志卡共用，前端按钮调节
    pub log_font_size: u32,
    /// GitHub Token（私有仓库检查更新用，建议只读权限；留空则仅可检测公开仓库）
    pub github_token: String,
}

/// 日志字号合法范围（px）
pub const LOG_FONT_MIN: u32 = 10;
pub const LOG_FONT_MAX: u32 = 24;
pub const LOG_FONT_DEFAULT: u32 = 13;

/// 越界值收敛到合法范围（非法/缺失一律回默认，避免脏数据进 settings.json）
pub fn clamp_log_font_size(v: u32) -> u32 {
    if !(LOG_FONT_MIN..=LOG_FONT_MAX).contains(&v) {
        return LOG_FONT_DEFAULT;
    }
    v
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_start: false,
            notify: true,
            close_to_tray: true,
            kill_on_exit: false,
            theme: "dark".into(),
            log_font_size: LOG_FONT_DEFAULT,
            github_token: String::new(),
        }
    }
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "ServicePilot";

impl Settings {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("settings.json")
    }

    /// 读取设置；文件缺失/损坏时回退默认值（返回 warning 供上层提示）
    pub fn load(dir: &Path) -> (Self, Option<String>) {
        match std::fs::read(Self::path(dir)) {
            Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                Ok(s) => (s, None),
                Err(e) => (Self::default(), Some(format!("settings.json 解析失败，已用默认设置: {}", e))),
            },
            Err(_) => (Self::default(), None),
        }
    }

    /// 临时文件 + rename 原子写，避免写一半损坏
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let tmp = dir.join("settings.json.tmp");
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, data).map_err(|e| format!("写入设置失败: {}", e))?;
        std::fs::rename(&tmp, Self::path(dir)).map_err(|e| format!("写入设置失败: {}", e))
    }

    /// 使 auto_start 生效（与注册表当前状态不一致时才写/删）
    pub fn apply_autostart(&self) -> Result<(), String> {
        let cur = Self::autostart_enabled();
        if cur == self.auto_start {
            return Ok(());
        }
        if self.auto_start {
            let exe = std::env::current_exe().map_err(|e| format!("定位自身失败: {}", e))?;
            let val = format!("\"{}\"", exe.display());
            run_reg(&["add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &val, "/f"])
        } else {
            run_reg(&["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
        }
    }

    pub fn autostart_enabled() -> bool {
        std::process::Command::new("reg")
            .args(["query", RUN_KEY, "/v", VALUE_NAME])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

#[cfg(windows)]
fn run_reg(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("reg")
        .args(args)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|e| format!("reg 执行失败: {}", e))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("注册表操作失败: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[cfg(not(windows))]
fn run_reg(_args: &[&str]) -> Result<(), String> {
    Ok(()) // 非 Windows 平台暂不支持自启
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_values() {
        let s = Settings::default();
        assert!(!s.auto_start);
        assert!(s.notify);
        assert!(s.close_to_tray, "默认关闭窗口应最小化到托盘");
        assert!(!s.kill_on_exit, "默认退出不应终止服务（保持「工具退出服务照常运行」的设计）");
        assert_eq!(s.theme, "dark");
        assert_eq!(s.log_font_size, LOG_FONT_DEFAULT);
    }

    #[test]
    fn log_font_size_clamped() {
        assert_eq!(clamp_log_font_size(0), LOG_FONT_DEFAULT, "0/越界回默认");
        assert_eq!(clamp_log_font_size(999), LOG_FONT_DEFAULT);
        assert_eq!(clamp_log_font_size(LOG_FONT_MIN), LOG_FONT_MIN, "边界值保留");
        assert_eq!(clamp_log_font_size(LOG_FONT_MAX), LOG_FONT_MAX);
        assert_eq!(clamp_log_font_size(16), 16, "合法值原样通过");
        // 旧 settings.json 缺字段自动补默认（serde default）
        let (s, w) = Settings::load(Path::new("Z:/definitely-missing-dir"));
        assert!(w.is_none());
        assert_eq!(s.log_font_size, LOG_FONT_DEFAULT);
    }

    #[test]
    fn roundtrip_and_missing_fields() {
        let dir = std::env::temp_dir().join(format!("sp-set-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Settings::default();
        s.theme = "light".into();
        s.save(&dir).unwrap();
        // 缺字段也能加载（serde default）
        std::fs::write(Settings::path(&dir), r#"{"theme":"light"}"#).unwrap();
        let (s2, w) = Settings::load(&dir);
        assert!(w.is_none());
        assert_eq!(s2.theme, "light");
        assert!(s2.close_to_tray, "缺失字段必须补默认值");
        // 损坏文件回退默认
        std::fs::write(Settings::path(&dir), "{oops").unwrap();
        let (s3, w) = Settings::load(&dir);
        assert!(w.is_some());
        assert_eq!(s3, Settings::default());
        let _ = std::fs::remove_file(Settings::path(&dir));
    }
}
