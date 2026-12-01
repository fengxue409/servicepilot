//! Git Bash 定位：手动配置优先，未配置时自动检测。
//! 检测顺序：注册表安装信息 → 常见安装目录 → PATH 上的 bash.exe（排除 System32 的 WSL 启动器）。
//! 检测结果进程内缓存（安装路径不会在运行期变化），手动配置变更时失效。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 手动配置的 bash 路径（settings.json 的 git_bash_path）；空串 = 自动检测
static MANUAL: Mutex<String> = Mutex::new(String::new());
/// 自动检测结果缓存：None = 尚未检测，Some(None) = 检测过但没有
static CACHE: Mutex<Option<Option<PathBuf>>> = Mutex::new(None);

pub fn set_manual(p: &str) {
    *MANUAL.lock().unwrap() = p.trim().to_string();
}

pub fn manual() -> String {
    MANUAL.lock().unwrap().clone()
}

/// 解析结果。source：manual=手动配置 | auto=自动检测 | none=未找到（调用方回落到 PATH 上的 bash）
pub struct Resolved {
    pub configured: String,
    pub path: Option<String>,
    pub source: &'static str,
    pub error: Option<String>,
}

/// 当前生效的 bash：手动配置有效则用之（无效即报错，不静默改走自动检测），
/// 否则自动检测；都没有时 path=None，由调用方回落 PATH 上的 "bash"（保持旧行为兼容）
pub fn resolve() -> Resolved {
    let configured = manual();
    if !configured.is_empty() {
        return match validate(&configured) {
            Ok(p) => Resolved {
                configured,
                path: Some(p.to_string_lossy().to_string()),
                source: "manual",
                error: None,
            },
            Err(e) => Resolved { configured, path: None, source: "manual", error: Some(e) },
        };
    }
    match detect() {
        Some(p) => Resolved {
            configured,
            path: Some(p.to_string_lossy().to_string()),
            source: "auto",
            error: None,
        },
        None => Resolved { configured, path: None, source: "none", error: None },
    }
}

/// 校验并归一用户输入的 bash 路径：允许填 Git 安装根目录（自动补 bin/bash.exe）、
/// 允许带引号；返回规范化绝对路径
pub fn validate(input: &str) -> Result<PathBuf, String> {
    let raw = input.trim().trim_matches('"').trim();
    if raw.is_empty() {
        return Err("路径为空".into());
    }
    let p = PathBuf::from(raw);
    // 填的是 Git 安装根目录：补成 bash.exe
    let p = if p.is_dir() {
        let cand = p.join("bin").join(bash_name());
        if cand.is_file() {
            cand
        } else {
            p.join(bash_name())
        }
    } else {
        p
    };
    if !p.is_file() {
        return Err(format!("文件不存在: {}", p.display()));
    }
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name != "bash.exe" && name != "bash" {
        return Err(format!("不是 bash 可执行文件: {}", p.display()));
    }
    Ok(std::fs::canonicalize(&p)
        .map(|c| {
            // 去掉 canonicalize 附加的 \\?\ 前缀，便于回显与持久化
            let s = c.to_string_lossy().to_string();
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
        })
        .unwrap_or(p))
}

/// 自动检测（带缓存，避免每次 spawn 都扫注册表/磁盘）
pub fn detect() -> Option<PathBuf> {
    {
        let c = CACHE.lock().unwrap();
        if let Some(v) = c.as_ref() {
            return v.clone();
        }
    } // 先释放锁再扫描，否则 detect_fresh 内再次加锁会自锁
    detect_fresh()
}

/// 忽略缓存重新检测（设置界面的「重新检测」按钮），结果写回缓存供后续 spawn 使用
pub fn detect_fresh() -> Option<PathBuf> {
    let found = candidates().into_iter().find(|p| is_git_bash(p));
    *CACHE.lock().unwrap() = Some(found.clone());
    found
}

fn bash_name() -> &'static str {
    if cfg!(windows) {
        "bash.exe"
    } else {
        "bash"
    }
}

/// 候选路径：注册表安装根目录 → 常见安装目录 → PATH
fn candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let push_bash = |out: &mut Vec<PathBuf>, p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for root in install_roots() {
        push_bash(&mut out, root.join("bin").join(bash_name()));
        push_bash(&mut out, root.join("usr").join("bin").join(bash_name()));
    }
    for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            if !base.trim().is_empty() {
                push_bash(&mut out, Path::new(&base).join("Git").join("bin").join(bash_name()));
            }
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.trim().is_empty() {
            push_bash(
                &mut out,
                Path::new(&home)
                    .join("scoop")
                    .join("apps")
                    .join("git")
                    .join("current")
                    .join("bin")
                    .join(bash_name()),
            );
        }
    }
    push_bash(&mut out, PathBuf::from(format!(r"C:\Git\bin\{}", bash_name())));
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            if !dir.as_os_str().is_empty() {
                push_bash(&mut out, dir.join(bash_name()));
            }
        }
    }
    out
}

/// 注册表里的 Git 安装根目录（HKLM/HKCU，含 32 位视图）
fn install_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !cfg!(windows) {
        return out;
    }
    for key in [
        r"HKLM\SOFTWARE\GitForWindows",
        r"HKCU\SOFTWARE\GitForWindows",
        r"HKLM\SOFTWARE\WOW6432Node\GitForWindows",
    ] {
        if let Some(p) = reg_query_install_path(key) {
            out.push(p);
        }
    }
    out
}

#[cfg(windows)]
fn reg_query_install_path(key: &str) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("reg")
        .args(["query", key, "/v", "InstallPath"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut it = line.split_whitespace();
        if it.next() == Some("InstallPath") && it.next() == Some("REG_SZ") {
            let v: Vec<&str> = it.collect();
            if !v.is_empty() {
                let p = PathBuf::from(v.join(" "));
                if p.is_dir() {
                    return Some(p);
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn reg_query_install_path(_key: &str) -> Option<PathBuf> {
    None
}

/// 是否为可用的 Git Bash：文件存在、名字是 bash，且不在 System32（那是 WSL 启动器）
fn is_git_bash(p: &Path) -> bool {
    if !p.is_file() {
        return false;
    }
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name != bash_name() {
        return false;
    }
    !is_wsl_stub(p)
}

fn is_wsl_stub(p: &Path) -> bool {
    let s = p.to_string_lossy().to_lowercase().replace('/', "\\");
    s.contains(r"\windows\system32\") || s.contains(r"\windows\sysnative\")
}

/// Git Bash 的非登录 shell 不读 profile，继承的 Windows PATH 未必含 git/coreutils，
/// 故把安装目录下的 bin 目录前置到子进程 PATH。非 Git 安装布局返回 None。
pub fn path_prefix(bash: &Path) -> Option<String> {
    let bin = bash.parent()?;
    if !bin.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("bin")).unwrap_or(false) {
        return None;
    }
    let up = bin.parent()?;
    let root = if up.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("usr")).unwrap_or(false) {
        up.parent()?
    } else {
        up
    };
    let mut parts: Vec<String> = Vec::new();
    for sub in ["mingw64", "usr", "bin"] {
        let d = if sub == "bin" { root.join("bin") } else { root.join(sub).join("bin") };
        if d.is_dir() {
            parts.push(d.to_string_lossy().to_string());
        }
    }
    if parts.is_empty() {
        return None;
    }
    let old = std::env::var("PATH").unwrap_or_default();
    let prefix = parts.join(";");
    Some(if old.is_empty() { prefix } else { format!("{prefix};{old}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_bad_input() {
        assert!(validate("").is_err(), "空路径");
        assert!(validate("   ").is_err(), "纯空白");
        assert!(validate(r"C:\__sp_no_such_dir__\bash.exe").is_err(), "不存在的文件");
        // 存在但不是 bash
        let me = std::env::current_exe().unwrap();
        assert!(validate(&me.to_string_lossy()).is_err(), "非 bash 可执行文件");
    }

    #[test]
    fn validate_accepts_real_bash_and_normalizes_quotes() {
        // 只在本机确有 Git Bash 时断言，避免 CI/无 Git 环境失败
        let Some(p) = detect() else { return };
        let quoted = format!("\"{}\"", p.display());
        let got = validate(&quoted).expect("带引号路径应被接受");
        assert_eq!(got.file_name().unwrap().to_string_lossy().to_lowercase(), bash_name());
        // 传安装根目录也能补成 bash.exe
        let root = p.parent().unwrap().parent().unwrap();
        assert!(validate(&root.to_string_lossy()).is_ok(), "应接受 Git 安装根目录");
    }

    #[test]
    fn manual_overrides_auto_detect() {
        let Some(real) = detect() else { return };
        set_manual(&real.to_string_lossy());
        let r = resolve();
        assert_eq!(r.source, "manual");
        assert!(r.path.is_some());
        // 手动填了无效路径：报错而不是悄悄回落到自动检测
        set_manual(r"C:\__sp_no_such__\bash.exe");
        let r = resolve();
        assert_eq!(r.source, "manual");
        assert!(r.path.is_none());
        assert!(r.error.is_some());
        // 清空后回到自动检测
        set_manual("");
        assert_ne!(resolve().source, "manual");
    }

    #[test]
    fn wsl_stub_excluded() {
        assert!(is_wsl_stub(Path::new(r"C:\Windows\System32\bash.exe")));
        assert!(!is_wsl_stub(Path::new(r"C:\Program Files\Git\bin\bash.exe")));
    }

    #[test]
    fn path_prefix_only_for_git_layout() {
        assert!(path_prefix(Path::new(r"C:\Windows\System32\bash.exe")).is_none());
        if let Some(p) = detect() {
            if let Some(pre) = path_prefix(&p) {
                assert!(pre.contains("bin"));
            }
        }
    }
}
