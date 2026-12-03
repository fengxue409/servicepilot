//! 其他终端的可执行文件路径配置（CMD / PowerShell / sh；Bash 走 gitbash 模块保持兼容）。
//! settings.json 的 term_paths 保存 {id, kind, path} 列表，每类终端最多一条；
//! 启动会话 / 提权执行时优先使用配置路径，路径无效时明确报错（不静默回退默认 shell）。
//! 内存映射为进程级静态注册表：set_settings / 启动加载时整体刷新。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// kind → 可执行文件路径（仅存归一后的非空配置）
static CUSTOM: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// 用 settings 的 term_paths 整体刷新内存映射（覆盖式：删除条目即立即失效）
pub fn set_all(entries: &[crate::settings::TermPathEntry]) {
    let mut map = CUSTOM.lock().unwrap();
    map.clear();
    for e in entries {
        let kind = e.kind.trim().to_lowercase();
        let path = e.path.trim().trim_matches('"').trim().to_string();
        if !kind.is_empty() && !path.is_empty() {
            map.insert(kind, path);
        }
    }
}

/// 读取某终端类型当前配置的原始路径
pub fn get(kind: &str) -> Option<String> {
    CUSTOM.lock().unwrap().get(kind).cloned()
}

fn label(kind: &str) -> &'static str {
    match kind {
        "cmd" => "CMD",
        "powershell" => "PowerShell",
        "sh" => "sh",
        _ => "终端",
    }
}

/// kind 当前配置的可执行路径：未配置 → Ok(None)；已配置且有效 → Ok(Some(规范化路径))；
/// 已配置但无效 → Err（明确报错，由调用方在终端/前端提示，不静默回退）
pub fn configured(kind: &str) -> Result<Option<String>, String> {
    let Some(cfg) = get(kind) else { return Ok(None) };
    match validate(&cfg) {
        Ok(p) => Ok(Some(p.to_string_lossy().to_string())),
        Err(e) => Err(format!(
            "{} 路径配置无效（{}）：{}。请在设置中修正或删除该终端路径",
            label(kind),
            cfg,
            e
        )),
    }
}

/// 校验并归一用户输入的可执行文件路径：允许带引号；必须是存在的文件（目录报错）。
/// 返回去掉 \\?\ 前缀的规范化绝对路径（回显/持久化风格与 gitbash::validate 一致）
pub fn validate(input: &str) -> Result<PathBuf, String> {
    let raw = input.trim().trim_matches('"').trim();
    if raw.is_empty() {
        return Err("路径为空".into());
    }
    let p = PathBuf::from(raw);
    if p.is_dir() {
        return Err(format!("是目录而非可执行文件: {}（请填写 exe 完整路径）", p.display()));
    }
    if !p.is_file() {
        return Err(format!("文件不存在: {}", p.display()));
    }
    Ok(std::fs::canonicalize(&p)
        .map(|c| {
            let s = c.to_string_lossy().to_string();
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
        })
        .unwrap_or(p))
}

/// 按类型自动检测系统里的终端可执行文件（设置界面「检测」按钮；结果不落库，仅供用户确认）。
/// cmd/powershell：System32 已知位置优先 → PATH；sh：msys2/Git 安装目录 → PATH（排除 Windows 目录）
pub fn detect(kind: &str) -> Option<PathBuf> {
    match kind {
        "cmd" => {
            if let Ok(sys) = std::env::var("SystemRoot") {
                let p = Path::new(&sys).join("System32").join("cmd.exe");
                if p.is_file() {
                    return Some(p);
                }
            }
            from_path("cmd.exe", false)
        }
        "powershell" => {
            if let Ok(sys) = std::env::var("SystemRoot") {
                let p = Path::new(&sys)
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe");
                if p.is_file() {
                    return Some(p);
                }
            }
            from_path("powershell.exe", false)
        }
        "sh" => {
            let mut cands: Vec<PathBuf> = vec![PathBuf::from(r"C:\msys64\usr\bin\sh.exe")];
            // Git 安装目录下的 usr\bin\sh.exe（复用 Git Bash 定位结果推安装根）
            if let Some(bash) = crate::gitbash::detect() {
                if let (Some(bin), Some(root)) = (bash.parent(), bash.parent().and_then(Path::parent)) {
                    let _ = bin;
                    cands.push(root.join("usr").join("bin").join("sh.exe"));
                }
            }
            if let Some(p) = cands.into_iter().find(|p| p.is_file()) {
                return Some(p);
            }
            from_path("sh.exe", true)
        }
        _ => None,
    }
}

/// PATH 扫描（exclude_windows=true 时跳过 Windows 目录下的启动器 stub，如 WSL）
fn from_path(name: &str, exclude_windows: bool) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok()?;
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let p = dir.join(name);
        if p.is_file() && !(exclude_windows && is_windows_dir(&p)) {
            return Some(p);
        }
    }
    None
}

fn is_windows_dir(p: &Path) -> bool {
    let s = p.to_string_lossy().to_lowercase().replace('/', "\\");
    s.contains(r"\windows\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_by_kind() {
        assert!(detect("unknown").is_none(), "未知类型不检测");
        if cfg!(windows) {
            assert!(detect("cmd").is_some(), "Windows 上必能找到 cmd.exe");
            let found = detect("cmd").unwrap();
            assert!(found.to_string_lossy().to_lowercase().ends_with("cmd.exe"));
        }
    }

    #[test]
    fn validate_rejects_bad_input() {
        assert!(validate("").is_err(), "空路径");
        assert!(validate("   ").is_err(), "纯空白");
        assert!(validate(r"C:\__sp_no_such_dir__\pwsh.exe").is_err(), "不存在的文件");
        // 存在但是目录 → 报错（与 gitbash 不同：这里不允许填目录自动补全）
        assert!(validate(std::env::temp_dir().to_string_lossy().as_ref()).is_err(), "目录应被拒绝");
    }

    #[test]
    fn validate_accepts_real_file_and_normalizes_quotes() {
        let me = std::env::current_exe().unwrap();
        let quoted = format!("\"{}\"", me.display());
        let got = validate(&quoted).expect("带引号路径应被接受");
        assert!(got.is_file());
        assert_eq!(got, me);
    }

    #[test]
    fn set_all_and_configured_roundtrip() {
        // 未配置 → None
        set_all(&[]);
        assert_eq!(configured("powershell"), Ok(None));
        // 配置了本机真实文件 → Some（normalize 后）
        let me = std::env::current_exe().unwrap().to_string_lossy().to_string();
        set_all(&[crate::settings::TermPathEntry {
            id: 1,
            kind: "powershell".into(),
            path: me.clone(),
        }]);
        let r = configured("powershell").unwrap().expect("有效路径应返回 Some");
        assert!(r.to_lowercase().ends_with(".exe"));
        // 无效路径 → Err（明确提示，不回退）
        set_all(&[crate::settings::TermPathEntry {
            id: 1,
            kind: "cmd".into(),
            path: r"C:\__sp_no_such__\cmd.exe".into(),
        }]);
        let err = configured("cmd").unwrap_err();
        assert!(err.contains("CMD 路径配置无效"), "错误信息应包含终端名: {err}");
        assert!(err.contains("请在设置中修正或删除"));
        // 空路径条目不入表
        set_all(&[crate::settings::TermPathEntry { id: 1, kind: "sh".into(), path: "  ".into() }]);
        assert_eq!(configured("sh"), Ok(None));
    }
}
