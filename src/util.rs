//! 小工具集：命令拆分、时间格式化、颜色输出、路径处理。

use std::path::{Path, PathBuf};

/// ANSI 颜色（Windows 10+ 终端与主流终端均支持）
#[allow(dead_code)]
pub mod color {
    pub const RESET: &str = "\x1b[0m";
    pub const BOLD: &str = "\x1b[1m";
    pub const DIM: &str = "\x1b[2m";
    pub const RED: &str = "\x1b[31m";
    pub const GREEN: &str = "\x1b[32m";
    pub const YELLOW: &str = "\x1b[33m";
    pub const BLUE: &str = "\x1b[34m";
    pub const CYAN: &str = "\x1b[36m";
    pub const GRAY: &str = "\x1b[90m";
}

/// 智能文本解码：先按严格 UTF-8 校验，失败再按 GBK 解码。
/// Windows 中文环境下子进程（cmd 自身、java/git 等）常输出 GBK 字节，
/// 直接 from_utf8_lossy 会变 U+FFFD 乱码；此函数两种编码都能正确还原。
/// 逐行调用（行以 \n 结尾切分）可避免跨块多字节字符被截断。
pub fn decode_smart(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::GBK.decode(bytes);
    cow.into_owned()
}

/// 把命令字符串按空白拆成 program + args，支持单双引号包裹含空格的片段。
/// 引号本身会被剥掉（std::process::Command 传参时会自行加引号转义）。
pub fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q: Option<char> = None;
    for c in s.chars() {
        match in_q {
            Some(q) => {
                if c == q {
                    in_q = None;
                } else {
                    cur.push(c);
                }
            }
            None => {
                if c == '"' || c == '\'' {
                    in_q = Some(c);
                } else if c.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else {
                    cur.push(c);
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 运行时长格式化：x d hh:mm:ss / hh:mm:ss / m:ss
pub fn fmt_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 86400 {
        format!("{}d {:02}:{:02}:{:02}", s / 86400, s % 86400 / 3600, s % 3600 / 60, s % 60)
    } else if s >= 3600 {
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// 规范化 id：只允许字母数字下划线连字符，1~64 长度
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// 确定数据目录：优先 SERVICEPILOT_HOME（兼容旧 PROJOPS_HOME），
/// 其次系统应用数据目录（Windows: %APPDATA%\ServicePilot\data；类 Unix: ~/.local/share/ServicePilot/data），
/// 兜底当前目录 servicepilot-data/。不再依赖 exe 所在位置；
/// 若旧版 exe 同级 data/ 存在且有数据、新目录为空，则自动整体迁移一次。
pub fn data_dir() -> PathBuf {
    for var in ["SERVICEPILOT_HOME", "PROJOPS_HOME"] {
        if let Ok(h) = std::env::var(var) {
            if !h.trim().is_empty() {
                let d = PathBuf::from(h);
                if ensure_ok(&d) {
                    return d;
                }
            }
        }
    }
    if let Some(root) = appdata_root() {
        let d = root.join("ServicePilot").join("data");
        if ensure_ok(&d) {
            migrate_legacy_data(&d);
            return d;
        }
    }
    let d = PathBuf::from("servicepilot-data");
    ensure_ok(&d);
    d
}

/// 系统应用数据根目录：Windows 用 %APPDATA%，缺失时（类 Unix）退回 ~/.local/share
fn appdata_root() -> Option<PathBuf> {
    if let Ok(a) = std::env::var("APPDATA") {
        if !a.trim().is_empty() {
            return Some(PathBuf::from(a));
        }
    }
    if let Ok(h) = std::env::var("HOME") {
        if !h.trim().is_empty() {
            return Some(PathBuf::from(h).join(".local").join("share"));
        }
    }
    None
}

/// 旧版数据迁移：exe 同级 data/ 有数据时，把其中目标目录缺少的文件逐项合并拷入。
/// 绝不覆盖目标已有文件（含 GUI 运行时文件 ipc.json/window.json），幂等可安全重跑；
/// 失败不阻塞主流程。
fn migrate_legacy_data(dest: &Path) {
    let Some(legacy) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.join("data")))
    else {
        return;
    };
    if !legacy.is_dir() || legacy == dest {
        return;
    }
    if !dir_has_entries(&legacy) {
        return;
    }
    let _ = copy_missing(&legacy, dest);
}

fn dir_has_entries(d: &Path) -> bool {
    std::fs::read_dir(d).map(|mut it| it.next().is_some()).unwrap_or(false)
}

/// 递归拷贝 src 下 dst 缺少的文件/目录；dst 已存在的同名文件保持不动
fn copy_missing(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_missing(&entry.path(), &to)?;
        } else if !to.exists() {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

fn ensure_ok(d: &Path) -> bool {
    std::fs::create_dir_all(d).is_ok() && d.is_dir()
}

/// 简易表格打印：cols 各列内容，widths 各列宽度（按显示近似）
pub fn print_table(rows: &[Vec<String>], widths: &[usize]) {
    for r in rows {
        let mut line = String::new();
        for (i, cell) in r.iter().enumerate() {
            let w = widths.get(i).copied().unwrap_or(20);
            line.push_str(&format!("{:<width$}  ", cell, width = w));
        }
        println!("{}", line.trim_end());
    }
}
#[cfg(test)]
mod tests {
    use super::{copy_missing, decode_smart};

    #[test]
    fn migrate_copy_missing_merges_without_overwrite() {
        let tmp = std::env::temp_dir().join(format!("sp_mig_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        let dst = tmp.join("dst");
        // 旧目录：config.json + 多层日志
        std::fs::create_dir_all(src.join("logs/demo/svc")).unwrap();
        std::fs::write(src.join("config.json"), "{\"v\":1}").unwrap();
        std::fs::write(src.join("logs/demo/svc/svc.log"), "line1\nline2").unwrap();
        std::fs::write(src.join("ipc.json"), "{\"port\":1}").unwrap();
        // 目标目录：GUI 已运行过，只有运行时文件
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("ipc.json"), "{\"port\":9}").unwrap();
        std::fs::write(dst.join("window.json"), "{}").unwrap();

        copy_missing(&src, &dst).unwrap();
        // 缺失的数据文件被补齐
        assert_eq!(std::fs::read_to_string(dst.join("config.json")).unwrap(), "{\"v\":1}");
        assert_eq!(std::fs::read_to_string(dst.join("logs/demo/svc/svc.log")).unwrap(), "line1\nline2");
        // 目标已有文件不被覆盖（含运行时 ipc.json）
        assert_eq!(std::fs::read_to_string(dst.join("ipc.json")).unwrap(), "{\"port\":9}");
        assert_eq!(std::fs::read_to_string(dst.join("window.json")).unwrap(), "{}");

        // 幂等：重跑不报错、不改变内容
        copy_missing(&src, &dst).unwrap();
        assert_eq!(std::fs::read_to_string(dst.join("config.json")).unwrap(), "{\"v\":1}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn decode_utf8_passthrough() {
        // 严格 UTF-8 的中文直接透传
        let s = "你好，终端！".as_bytes().to_vec();
        assert_eq!(decode_smart(&s), "你好，终端！");
        assert_eq!(decode_smart(b"plain ascii"), "plain ascii");
    }

    #[test]
    fn decode_gbk_fallback() {
        // GBK 编码的「你好服务」= C4 E3 BA C3 B7 FE CE F1（UTF-8 下非法）
        let gbk = [0xC4u8, 0xE3, 0xBA, 0xC3, 0xB7, 0xFE, 0xCE, 0xF1];
        assert_eq!(decode_smart(&gbk), "你好服务");
        // GBK 含 ASCII 混排：「日」= C8 D5，后接 " / log"
        let mixed = [0xC8u8, 0xD5, b' ', b'/', b' ', b'l', b'o', b'g'];
        assert_eq!(decode_smart(&mixed), "日 / log");
        // 截断的 GBK 尾字节：不 panic，替换符兜底
        assert_eq!(decode_smart(&[0xC4u8]), "\u{FFFD}");
    }
}
