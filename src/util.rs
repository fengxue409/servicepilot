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

/// 确定数据目录：优先 SERVICEPILOT_HOME（兼容旧 PROJOPS_HOME），其次 exe 同级 data/，兜底当前目录 servicepilot-data/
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
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            let d = p.join("data");
            if ensure_ok(&d) {
                return d;
            }
        }
    }
    let d = PathBuf::from("servicepilot-data");
    ensure_ok(&d);
    d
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
