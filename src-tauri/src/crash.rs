//! 致命错误上报：页面加载失败 / 前端未捕获异常 → 写带时间戳的错误日志 → 退出应用。
//!
//! 日志追加到 <data>/error.log，格式 `[时间] [类型] 信息` + 可选详情（堆栈）。
//! 全局去重：首个致命错误触发退出，后续错误不再重复写盘/退出；退出前短暂
//! 延迟，给 IPC 响应与日志落盘留出时间。

use chrono::Local;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// 错误日志文件名（位于 data 目录，随便携配置走）
pub const LOG_FILE: &str = "error.log";

/// 去重闸门：一旦上报过致命错误，后续调用直接返回 false
static FATAL: AtomicBool = AtomicBool::new(false);

/// 生成单条日志文本（纯函数，便于单测）
pub fn format_entry(kind: &str, message: &str, detail: &str) -> String {
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let mut s = format!("[{ts}] [{kind}] {message}\n");
    let d = detail.trim();
    if !d.is_empty() {
        s.push_str("详情: ");
        s.push_str(d);
        s.push('\n');
    }
    s
}

/// 追加写入日志；返回是否写入成功
pub fn append_log(data_dir: &Path, entry: &str) -> bool {
    if std::fs::create_dir_all(data_dir).is_err() {
        return false;
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join(LOG_FILE))
    else {
        return false;
    };
    f.write_all(entry.as_bytes()).is_ok()
}

/// 上报致命错误：写日志 + 延迟退出（返回 true 表示本次由它触发）
pub fn report(app: &tauri::AppHandle, data_dir: &Path, kind: &str, message: &str, detail: &str) -> bool {
    if FATAL.swap(true, Ordering::SeqCst) {
        return false;
    }
    let entry = format_entry(kind, message, detail);
    eprintln!("[ServicePilot][fatal] {}", entry.trim_end());
    let _ = append_log(data_dir, &entry);
    let app = app.clone();
    std::thread::spawn(move || {
        // 给 IPC 响应与退出钩子（窗口状态落盘 / 服务清扫）留出时间
        std::thread::sleep(Duration::from_millis(400));
        app.exit(1);
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_contains_kind_message_detail() {
        let s = format_entry("页面加载失败", "主视图加载失败", "  ERR_FILE_NOT_FOUND  ");
        assert!(s.starts_with('['), "应以时间戳开头: {s}");
        assert!(s.contains("[页面加载失败] 主视图加载失败"));
        assert!(s.contains("详情: ERR_FILE_NOT_FOUND"), "详情应去除首尾空白: {s}");
        // 无详情时不输出空行
        let s2 = format_entry("未捕获异常", "boom", "   ");
        assert!(!s2.contains("详情"), "空白详情不应落盘: {s2}");
    }

    #[test]
    fn append_log_creates_and_appends() {
        let dir = std::env::temp_dir().join(format!("sp-crash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(append_log(&dir, "line1\n"));
        assert!(append_log(&dir, "line2\n"));
        let text = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        assert_eq!(text, "line1\nline2\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
