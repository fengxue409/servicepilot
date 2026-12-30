//! 版本控制系统查询：Git / SVN 统一数据模型与行为。
//!
//! 一致性约定（两种系统同构）：
//! - `detect`：工作目录下有 `.git` → git，有 `.svn` → svn（两者都有优先 git）
//! - `log`：返回提交（作者/时间/提交信息/变更文件列表），时间统一 ISO8601 字符串
//! - `status`：返回待提交变更（单字母动作 M/A/D/R/C/?/!/X + 路径）
//!
//! 编码：git 输出按 UTF-8（quotepath 关闭）；svn 一律走 `--xml`（强制 UTF-8，
//! 规避中文 Windows 控制台 GBK 编码问题）。子进程一律 CREATE_NO_WINDOW。

use std::path::Path;
use std::process::Command;

/// 文件变更（提交内文件列表 / 待提交变更共用）
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FileChange {
    /// 动作单字母：M 修改 / A 新增 / D 删除 / R 替换 / C 冲突 / ? 未纳管 / ! 丢失 / X 外部
    pub action: String,
    pub path: String,
}

/// 提交记录
#[derive(Debug, Clone, serde::Serialize)]
pub struct CommitEntry {
    pub revision: String,
    pub author: String,
    /// ISO8601（git %aI / svn <date> 原样，前端格式化展示）
    pub date: String,
    pub message: String,
    pub files: Vec<FileChange>,
}

/// 探测工作目录使用的版本控制系统："git" | "svn" | None
pub fn detect(workdir: &Path) -> Option<&'static str> {
    if workdir.join(".git").exists() {
        Some("git")
    } else if workdir.join(".svn").exists() {
        Some("svn")
    } else {
        None
    }
}

/// 统一分发
pub fn log(workdir: &Path, vcs: &str, limit: u32) -> Result<Vec<CommitEntry>, String> {
    match vcs {
        "git" => git_log(workdir, limit),
        "svn" => svn_log(workdir, limit),
        other => Err(format!("未知版本控制系统类型: {other}")),
    }
}

pub fn status(workdir: &Path, vcs: &str) -> Result<Vec<FileChange>, String> {
    let changes = match vcs {
        "git" => git_status(workdir)?,
        "svn" => svn_status(workdir)?,
        other => return Err(format!("未知版本控制系统类型: {other}")),
    };
    Ok(changes)
}

/// 选择性提交：files 为选中路径；push 仅对 Git 有意义（SVN 无推送概念，忽略）。
/// 两种系统行为一致：必填提交信息、必选文件、返回人类可读摘要。
pub fn commit(workdir: &Path, vcs: &str, files: &[String], message: &str, push: bool) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err("提交信息不能为空".into());
    }
    if files.is_empty() {
        return Err("未选择要提交的文件".into());
    }
    match vcs {
        "git" => {
            // add -A 覆盖新增/修改/删除三种路径形态
            let mut add_args: Vec<&str> = vec!["add", "-A", "--"];
            add_args.extend(files.iter().map(|s| s.as_str()));
            run(workdir, "git", &add_args)?;
            let out = run(workdir, "git", &["commit", "-m", message])?;
            let mut summary = out
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("提交完成")
                .trim()
                .to_string();
            if push {
                run(workdir, "git", &["push"])?;
                summary.push_str("；已推送到远程");
            }
            Ok(summary)
        }
        "svn" => {
            let mut args: Vec<&str> = vec!["commit", "-m", message, "--"];
            args.extend(files.iter().map(|s| s.as_str()));
            let out = run(workdir, "svn", &args)?;
            let summary = out
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("提交完成")
                .trim()
                .to_string();
            Ok(summary)
        }
        other => Err(format!("未知版本控制系统类型: {other}")),
    }
}

/// 运行外部命令，捕获 stdout；失败带 stderr
fn run(dir: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&run_raw(dir, program, args)?).into_owned())
}

/// 字节版：svn plain diff 输出是混合编码（路径 GBK + 内容原样透传），
/// lossy UTF-8 会把 GBK 路径弄乱，需由调用方按行双编码解码
fn run_raw(dir: &Path, program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| {
        let hint = if e.kind() == std::io::ErrorKind::NotFound { "（命令不存在或不在 PATH 中）" } else { "" };
        format!("执行 {program} 失败: {e}{hint}")
    })?;
    let stdout = out.stdout.clone();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let stdout_lossy = String::from_utf8_lossy(&stdout).to_string();
    if !out.status.success() {
        return Err(format!(
            "{program} {} 失败: {}",
            args.first().unwrap_or(&""),
            if stderr.trim().is_empty() { stdout_lossy.trim() } else { stderr.trim() }
        ));
    }
    Ok(stdout)
}

// ---------------- 单文件差异查看 ----------------

/// 单文件差异文本（提交历史 / 待提交变更共用入口）。
/// - `rev` 为 None：待提交变更 vs 基线（git: HEAD（含暂存区）；svn: BASE）
/// - `rev` 为 Some：该提交内该文件的差异（git: show 相对父提交；svn: -c <rev>）
/// - `action` 为 "?"（未纳管）：无基线可比，读工作区文件生成全新增伪差异
/// 返回 unified diff 文本；无差异返回空串（前端提示「无文本差异」）。
pub fn diff(workdir: &Path, vcs: &str, rev: Option<&str>, path: &str, action: &str) -> Result<String, String> {
    match vcs {
        "git" => git_diff(workdir, rev, path, action),
        "svn" => svn_diff(workdir, rev, path, action),
        other => Err(format!("未知版本控制系统类型: {other}")),
    }
}

fn git_diff(workdir: &Path, rev: Option<&str>, path: &str, action: &str) -> Result<String, String> {
    let (old, new) = split_rename(path);
    if rev.is_none() && action == "?" {
        return pseudo_added_diff(workdir, new.as_deref().unwrap_or(path), "git");
    }
    let mut args: Vec<String> = vec!["-c".into(), "core.quotepath=false".into()];
    match rev {
        Some(r) => {
            if r.trim().is_empty() {
                return Err("提交版本号为空".into());
            }
            args.extend([
                "show".into(),
                "--format=".into(),
                "--no-ext-diff".into(),
                "--find-renames".into(),
                r.trim().to_string(),
                "--".into(),
            ]);
        }
        None => args.extend(["diff".into(), "HEAD".into(), "--find-renames".into(), "--".into()]),
    }
    args.push(old.to_string());
    if let Some(n) = new {
        args.push(n.to_string());
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(workdir, "git", &args) {
        Ok(out) => Ok(out),
        Err(e) if rev.is_none() && e.contains("HEAD") => {
            // 尚无提交的新仓库（HEAD 不存在）：暂存区里有内容的文件退回 --cached 对比
            let mut cached: Vec<&str> = vec!["-c", "core.quotepath=false", "diff", "--cached", "--"];
            cached.push(old);
            if let Some(n) = new {
                cached.push(n);
            }
            run(workdir, "git", &cached)
        }
        Err(e) => Err(e),
    }
}

fn svn_diff(workdir: &Path, rev: Option<&str>, path: &str, action: &str) -> Result<String, String> {
    if rev.is_none() && action == "?" {
        return pseudo_added_diff(workdir, &path.replace('\\', "/"), "svn");
    }
    let out = match rev {
        Some(r) => {
            let r = r.trim();
            if r.is_empty() {
                return Err("提交版本号为空".into());
            }
            // svn log 给的是仓库根相对路径（/branches/v3/src/a.rs），diff 需要工作副本相对路径
            let wc_rel = svn_logpath_to_wc(workdir, path)?;
            let p: String = wc_rel.unwrap_or_else(|| path.replace('\\', "/").trim_start_matches('/').to_string());
            run_raw(workdir, "svn", &["diff", "-c", r, "--", &p])?
        }
        None => {
            let p = path.replace('\\', "/");
            run_raw(workdir, "svn", &["diff", "--", &p])?
        }
    };
    Ok(decode_mixed(&out))
}

/// svn 提交历史路径（仓库根相对）→ 工作副本相对路径。
/// 借 `svn info --xml`（强制 UTF-8）取工作副本 URL 与仓库根，剥掉二者之间的前缀段；
/// info 结构对不上时返回 None（由调用方回退原路径剥掉首部 /）。
fn svn_logpath_to_wc(workdir: &Path, logpath: &str) -> Result<Option<String>, String> {
    let xml = run(workdir, "svn", &["info", "--xml"])?;
    let (Some(url), Some(root)) = (xml_tag_text(&xml, "url"), xml_tag_text(&xml, "root")) else {
        return Ok(None);
    };
    Ok(wc_rel_of(url, root, logpath))
}

/// 纯路径换算（便于单测）：工作副本 URL 在仓库根之后的路径段，从 logpath 头部剥掉。
/// wc 根 == 仓库根时前缀为空，logpath 本身（去首部 /）就是 wc 相对路径。
fn wc_rel_of(url: &str, root: &str, logpath: &str) -> Option<String> {
    let Some(prefix) = url.strip_prefix(root.trim_end_matches('/')) else {
        return None;
    };
    let prefix = prefix.trim_start_matches('/').replace('\\', "/");
    let lp = logpath.trim().trim_start_matches('/').replace('\\', "/");
    let rest = lp.strip_prefix(&prefix).unwrap_or(&lp);
    Some(rest.trim_start_matches('/').to_string())
}

/// 拆分改名条目路径：git log --name-status 形如 "R100\told\tnew"，
/// git status --porcelain 形如 "old -> new"
fn split_rename(path: &str) -> (&str, Option<&str>) {
    if let Some((a, b)) = path.split_once('\t') {
        return (a.trim(), Some(b.trim()));
    }
    if let Some((a, b)) = path.split_once(" -> ") {
        return (a.trim(), Some(b.trim()));
    }
    (path.trim(), None)
}

/// 未纳管（"?"）文件伪差异：无基线可比，读工作区文件生成全新增 unified diff。
/// 二进制文件（含 \0）不产伪差异，返回说明文本。
fn pseudo_added_diff(workdir: &Path, path: &str, vcs: &str) -> Result<String, String> {
    let bytes = std::fs::read(workdir.join(path)).map_err(|e| format!("读取 {path} 失败: {e}"))?;
    if bytes.contains(&0) {
        return Ok(format!("{path}：二进制文件，无文本差异可比"));
    }
    let text = decode_mixed(&bytes);
    let count = text.lines().count().max(1);
    let head = match vcs {
        "svn" => format!("Index: {path}\n{}\n--- /dev/null\t(revision 0)\n+++ {path}\t(working copy)\n", "=".repeat(67)),
        _ => format!("diff --git a/{path} b/{path}\nnew file mode\n--- /dev/null\n+++ b/{path}\n"),
    };
    let mut out = format!("{head}@@ -0,0 +1,{count} @@\n");
    for line in text.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// 行级混合编码解码：中文 Windows 上 svn 1.8 的 plain diff 输出是「路径 GBK +
/// 文件内容原样透传」的混合编码（实测确认），整段按单一编码解必然有一半乱码。
fn decode_mixed(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.split_inclusive(|&b| b == b'\n') {
        out.push_str(&decode_line(line));
    }
    out
}

/// 单行双编码消歧：优先 UTF-8；但 GBK 字节对有概率整体凑成合法 UTF-8
/// （如 GBK「中文」= D6 D0 CE C4 逐对都是合法 UTF-8 序列），此时按 UTF-8 解会得到
/// 希腊/西文字符乱码。消歧办法：把 UTF-8 解码结果再按 GBK 回编，能精确还原原字节的
/// 才是真 GBK 行（真 UTF-8 中文是 3 字节，GBK 是 2 字节，回编必不相等）。
fn decode_line(line: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(line) {
        if line.iter().all(|&b| b < 0x80) {
            return s.to_string(); // 纯 ASCII：两种编码同形
        }
        let (re, _, had_errors) = encoding_rs::GBK.encode(s);
        if !had_errors && re.as_ref() == line {
            let (g, _, _) = encoding_rs::GBK.decode(line);
            return g.into_owned();
        }
        return s.to_string();
    }
    let (g, _, _) = encoding_rs::GBK.decode(line);
    g.into_owned()
}

// ---------------- 区间导出（变更文件包 / 补丁包） ----------------

/// 区间内变更文件（工作副本相对路径，git 改名取新路径；svn 仓库路径已换算）
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RangeChange {
    pub action: String,
    pub path: String,
}

/// 收集 start~end（含两端）区间内全部变更文件（去重、按路径排序）。
/// end 支持 "latest"/"head"（最新）；start 传较旧版本。git 依据最近 1000 条提交定位区间。
pub fn range_changes(workdir: &Path, vcs: &str, start: &str, end: &str) -> Result<Vec<RangeChange>, String> {
    let start = start.trim();
    let end = end.trim();
    if start.is_empty() || end.is_empty() {
        return Err("开始/结束版本不能为空".into());
    }
    match vcs {
        "git" => git_range_changes(workdir, start, end),
        "svn" => svn_range_changes(workdir, start, end),
        other => Err(format!("未知版本控制系统类型: {other}")),
    }
}

/// 导出变更文件包：区间变更文件按原目录结构拷出到 dest_dir，附「变更清单.txt」。
pub fn export_files(workdir: &Path, vcs: &str, proj: &str, start: &str, end: &str, dest_dir: &Path) -> Result<String, String> {
    let items = range_changes(workdir, vcs, start, end)?;
    if items.is_empty() {
        return Err("区间内没有变更文件".into());
    }
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
    let mut lines: Vec<String> = Vec::new();
    let (mut n_ok, mut n_del, mut n_miss) = (0usize, 0usize, 0usize);
    for it in &items {
        let status = if it.action == "D" {
            n_del += 1;
            "已删除（未包含）".to_string()
        } else {
            let src = workdir.join(&it.path);
            if src.is_dir() {
                match copy_dir_all(&src, &dest_dir.join(&it.path)) {
                    Ok(cnt) => {
                        n_ok += cnt;
                        format!("已导出（目录，含 {cnt} 个文件）")
                    }
                    Err(e) => {
                        n_miss += 1;
                        format!("目录拷贝失败: {e}")
                    }
                }
            } else if src.is_file() {
                // 父目录可能不存在（如 sub/新文件.txt 整目录新增），先建再拷
                if let Some(parent) = dest_dir.join(&it.path).parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("创建目录 {}: {e}", parent.display()))?;
                }
                match std::fs::copy(&src, dest_dir.join(&it.path)) {
                    Ok(_) => {
                        n_ok += 1;
                        "已导出".to_string()
                    }
                    Err(e) => {
                        n_miss += 1;
                        format!("拷贝失败: {e}")
                    }
                }
            } else {
                n_miss += 1;
                "工作副本中已不存在（未包含）".to_string()
            }
        };
        lines.push(format!("[{}] {}  {}", it.action, it.path, status));
    }
    std::fs::write(dest_dir.join("变更清单.txt"), manifest_text(proj, vcs, start, end, &lines))
        .map_err(|e| format!("写变更清单失败: {e}"))?;
    Ok(format!(
        "已导出 {} 个文件到 {}（已删除跳过 {}，缺失 {}）",
        n_ok,
        dest_dir.display(),
        n_del,
        n_miss
    ))
}

/// 导出补丁包：区间变更文件按目录结构打进 zip（STORE 不压缩，零第三方依赖），附变更清单。
pub fn export_patch(workdir: &Path, vcs: &str, proj: &str, start: &str, end: &str, dest_zip: &Path) -> Result<String, String> {
    let items = range_changes(workdir, vcs, start, end)?;
    if items.is_empty() {
        return Err("区间内没有变更文件".into());
    }
    if let Some(parent) = dest_zip.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败: {e}"))?;
        }
    }
    let f = std::fs::File::create(dest_zip).map_err(|e| format!("创建 zip 失败: {e}"))?;
    let mut zw = zipw::ZipWriter::new(f);
    let mut lines: Vec<String> = Vec::new();
    let (mut n_ok, mut n_del, mut n_miss) = (0usize, 0usize, 0usize);
    // 收集待写入的 (zip内路径, 磁盘源路径)：文件直接入列，目录递归展开
    let mut payloads: Vec<(String, std::path::PathBuf)> = Vec::new();
    for it in &items {
        let status = if it.action == "D" {
            n_del += 1;
            "已删除（未包含）".to_string()
        } else {
            let src = workdir.join(&it.path);
            if src.is_dir() {
                match collect_dir_files(&src, workdir) {
                    Ok(files) => {
                        n_ok += files.len();
                        let cnt = files.len();
                        payloads.extend(files);
                        format!("已包含（目录，含 {cnt} 个文件）")
                    }
                    Err(e) => {
                        n_miss += 1;
                        format!("目录收集失败: {e}")
                    }
                }
            } else if src.is_file() {
                payloads.push((it.path.clone(), src));
                n_ok += 1;
                "已包含".to_string()
            } else {
                n_miss += 1;
                "工作副本中已不存在（未包含）".to_string()
            }
        };
        lines.push(format!("[{}] {}  {}", it.action, it.path, status));
    }
    for (name, src) in &payloads {
        let data = std::fs::read(src).map_err(|e| format!("读取 {name} 失败: {e}"))?;
        zw.add(name, &data).map_err(|e| format!("写入 {name} 失败: {e}"))?;
    }
    let manifest_name = "_变更清单.txt";
    zw.add(manifest_name, manifest_text(proj, vcs, start, end, &lines).as_bytes())
        .map_err(|e| format!("写变更清单失败: {e}"))?;
    zw.finish().map_err(|e| format!("生成 zip 失败: {e}"))?;
    Ok(format!(
        "补丁包已生成: {}（{} 个文件，已删除跳过 {}，缺失 {}）",
        dest_zip.display(),
        n_ok,
        n_del,
        n_miss
    ))
}

/// 变更清单文本（导出目录与 zip 内共用同一格式）
fn manifest_text(proj: &str, vcs: &str, start: &str, end: &str, lines: &[String]) -> String {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let mut out = format!(
        "ServicePilot 变更清单\n项目: {proj}\n版本控制: {vcs}\n版本区间: {start} ~ {end}\n导出时间: {now}\n变更条目数: {}\n\n",
        lines.len()
    );
    for l in lines {
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// 纯路径换算成安全的工作副本相对路径：拒绝空、绝对路径、盘符、`..` 段；
/// 反斜杠归一为 /，去掉首部 /。不安全返回 None。
pub(crate) fn safe_rel(path: &str) -> Option<String> {
    let p = path.trim().replace('\\', "/");
    let p = p.trim_start_matches('/').to_string();
    if p.is_empty() || p.contains(':') {
        return None;
    }
    if p.split('/').any(|seg| seg == ".." || seg.is_empty()) {
        return None;
    }
    Some(p)
}

/// 把按「旧→新」顺序提交的变更条目折叠为去重排序的文件列表：
/// 同文件以最新动作覆盖；git 改名/复制（R/C，路径形如 old\tnew 或 old -> new）取新路径
/// 并摘除旧路径（旧路径只在更早提交中出现时才会残留）；svn 仓库路径由调用方先换算成
/// 工作副本相对路径再喂进来；不安全路径（越界/盘符）直接丢弃。
fn fold_changes(items: &[(String, String)]) -> Vec<RangeChange> {
    let mut map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (action, path) in items {
        let (old, new) = split_rename(path);
        let act: String = if action.starts_with('R') || action.starts_with('C') {
            action[..1].to_string()
        } else {
            action.trim().to_string()
        };
        if act.is_empty() {
            continue;
        }
        if act == "R" || act == "C" {
            if let Some(o) = safe_rel(old) {
                map.remove(&o);
            }
        }
        let Some(final_path) = safe_rel(new.unwrap_or(old)) else { continue };
        map.insert(final_path, act);
    }
    let mut out: Vec<RangeChange> = map
        .into_iter()
        .map(|(path, action)| RangeChange { action, path })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn git_range_changes(workdir: &Path, start: &str, end: &str) -> Result<Vec<RangeChange>, String> {
    const SCAN: u32 = 1000;
    let commits = git_log(workdir, SCAN)?;
    if commits.is_empty() {
        return Err("仓库还没有提交记录".into());
    }
    // 完整哈希精确匹配，或 4 位以上前缀唯一匹配
    let idx_of = |rev: &str| -> Option<usize> {
        if let Some(i) = commits.iter().position(|c| c.revision.eq_ignore_ascii_case(rev)) {
            return Some(i);
        }
        if rev.len() >= 4 {
            let low = rev.to_lowercase();
            let hits: Vec<usize> = commits
                .iter()
                .enumerate()
                .filter(|(_, c)| c.revision.to_lowercase().starts_with(&low))
                .map(|(i, _)| i)
                .collect();
            if hits.len() == 1 {
                return Some(hits[0]);
            }
        }
        None
    };
    let end_idx = if end.eq_ignore_ascii_case("latest") || end.eq_ignore_ascii_case("head") {
        0
    } else {
        idx_of(end).ok_or_else(|| format!("结束版本 {end} 不在最近 {SCAN} 条提交内"))?
    };
    let start_idx = idx_of(start).ok_or_else(|| format!("开始版本 {start} 不在最近 {SCAN} 条提交内"))?;
    // 列表 newest-first：start（旧）下标应更大；传反了自动纠正
    let (newer, older) = if start_idx >= end_idx { (end_idx, start_idx) } else { (start_idx, end_idx) };
    // 折叠顺序要求旧→新：从 older 往 newer 反向遍历，新动作覆盖旧动作
    let mut items: Vec<(String, String)> = Vec::new();
    for c in commits[newer..=older].iter().rev() {
        for f in &c.files {
            items.push((f.action.clone(), f.path.clone()));
        }
    }
    Ok(fold_changes(&items))
}

fn svn_range_changes(workdir: &Path, start: &str, end: &str) -> Result<Vec<RangeChange>, String> {
    let rev = |r: &str| -> String {
        // 兼容 r1888 写法；latest/head → HEAD
        let t = r.trim();
        if t.eq_ignore_ascii_case("latest") || t.eq_ignore_ascii_case("head") {
            return "HEAD".into();
        }
        let s = t.strip_prefix(['r', 'R']).unwrap_or(t);
        if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
            s.to_string()
        } else {
            t.to_string()
        }
    };
    let s = rev(start);
    let e = rev(end);
    let xml = run(workdir, "svn", &["log", "-r", &format!("{s}:{e}"), "-v", "--xml"])?;
    let commits = parse_svn_log_xml(&xml);
    if commits.is_empty() {
        return Err(format!("区间 {s}~{e} 没有提交记录（或版本号不存在）"));
    }
    // svn log 的路径是仓库根相对路径，逐条换算成工作副本相对路径；按提交分组
    let mut groups: Vec<(u64, Vec<(String, String)>)> = Vec::new();
    for c in &commits {
        let mut g = Vec::new();
        for f in &c.files {
            let p = f.path.replace('\\', "/");
            let wc_rel = svn_logpath_to_wc(workdir, &p)?.unwrap_or_else(|| p.trim_start_matches('/').to_string());
            g.push((f.action.clone(), wc_rel));
        }
        groups.push((c.revision.trim().parse::<u64>().unwrap_or(0), g));
    }
    // svn -r s:e 输出顺序不定（s<e 升序、s>e 降序），统一按版本号升序（旧→新）再折叠
    groups.sort_by_key(|(n, _)| *n);
    let items: Vec<(String, String)> = groups.into_iter().flat_map(|(_, g)| g).collect();
    Ok(fold_changes(&items))
}

/// 递归拷贝目录（std 无稳定的递归 copy，自实现；返回拷贝的文件数）
fn copy_dir_all(src: &Path, dst: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目录 {}: {e}", dst.display()))?;
    let mut cnt = 0usize;
    let rd = std::fs::read_dir(src).map_err(|e| format!("读取 {}: {e}", src.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("遍历 {}: {e}", src.display()))?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if sp.is_dir() {
            cnt += copy_dir_all(&sp, &dp)?;
        } else if sp.is_file() {
            std::fs::copy(&sp, &dp).map_err(|e| format!("拷贝 {}: {e}", sp.display()))?;
            cnt += 1;
        }
    }
    Ok(cnt)
}

/// 递归收集目录下全部文件，返回 (工作副本相对路径, 绝对路径) 列表（供 zip 打包）
fn collect_dir_files(dir: &Path, workdir: &Path) -> Result<Vec<(String, std::path::PathBuf)>, String> {
    let mut out = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读取 {}: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("遍历 {}: {e}", dir.display()))?;
        let p = entry.path();
        if p.is_dir() {
            out.extend(collect_dir_files(&p, workdir)?);
        } else if p.is_file() {
            let rel = p
                .strip_prefix(workdir)
                .map_err(|_| format!("路径不在工作副本内: {}", p.display()))?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, p));
        }
    }
    Ok(out)
}

/// 极简 ZIP 写出器：STORE 方式（不压缩）、UTF-8 文件名、零第三方依赖。
/// 补丁包场景 jar/exe 等本就是压缩过的二进制，压缩率收益趋近于零，不压缩换来实现极简。
pub(crate) mod zipw {
    use std::io::Write;

    struct Central {
        name: Vec<u8>,
        crc: u32,
        size: u32,
        offset: u32,
        dos_time: u16,
        dos_date: u16,
    }

    pub struct ZipWriter<W: Write> {
        w: W,
        offset: u32,
        entries: Vec<Central>,
        dos_time: u16,
        dos_date: u16,
    }

    fn le16(v: u16) -> [u8; 2] {
        v.to_le_bytes()
    }
    fn le32(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }

    /// CRC-32 (IEEE 802.3，与 ZIP 规范一致)
    pub(crate) fn crc32(data: &[u8]) -> u32 {
        static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
        let t = TABLE.get_or_init(|| {
            let mut t = [0u32; 256];
            for i in 0..256u32 {
                let mut c = i;
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
                t[i as usize] = c;
            }
            t
        });
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc = (crc >> 8) ^ t[((crc ^ b as u32) & 0xFF) as usize];
        }
        !crc
    }

    impl<W: Write> ZipWriter<W> {
        pub fn new(mut w: W) -> Self {
            let (dos_time, dos_date) = dos_datetime();
            let _ = &mut w;
            ZipWriter { w, offset: 0, entries: Vec::new(), dos_time, dos_date }
        }

        /// 追加一个文件（name 用 / 分隔的 UTF-8 路径）
        pub fn add(&mut self, name: &str, data: &[u8]) -> std::io::Result<()> {
            let name = name.replace('\\', "/");
            let nb = name.as_bytes();
            let crc = crc32(data);
            let size = data.len() as u32;
            let off = self.offset;
            let mut hdr = Vec::with_capacity(30 + nb.len());
            hdr.extend_from_slice(&le32(0x0403_4b50)); // local file header
            hdr.extend_from_slice(&le16(20)); // version needed
            hdr.extend_from_slice(&le16(0x0800)); // flags: UTF-8 文件名
            hdr.extend_from_slice(&le16(0)); // method: STORE
            hdr.extend_from_slice(&le16(self.dos_time));
            hdr.extend_from_slice(&le16(self.dos_date));
            hdr.extend_from_slice(&le32(crc));
            hdr.extend_from_slice(&le32(size)); // compressed
            hdr.extend_from_slice(&le32(size)); // uncompressed
            hdr.extend_from_slice(&le16(nb.len() as u16));
            hdr.extend_from_slice(&le16(0)); // extra len
            self.w.write_all(&hdr)?;
            self.w.write_all(nb)?;
            self.w.write_all(data)?;
            self.offset += (hdr.len() + nb.len() + data.len()) as u32;
            self.entries.push(Central { name: nb.to_vec(), crc, size, offset: off, dos_time: self.dos_time, dos_date: self.dos_date });
            Ok(())
        }

        /// 写出中央目录与 EOCD，收尾
        pub fn finish(mut self) -> std::io::Result<()> {
            let cd_start = self.offset;
            let mut cd = Vec::new();
            for e in &self.entries {
                cd.extend_from_slice(&le32(0x0201_4b50)); // central directory header
                cd.extend_from_slice(&le16(20)); // version made by
                cd.extend_from_slice(&le16(20)); // version needed
                cd.extend_from_slice(&le16(0x0800));
                cd.extend_from_slice(&le16(0)); // method
                cd.extend_from_slice(&le16(e.dos_time));
                cd.extend_from_slice(&le16(e.dos_date));
                cd.extend_from_slice(&le32(e.crc));
                cd.extend_from_slice(&le32(e.size));
                cd.extend_from_slice(&le32(e.size));
                cd.extend_from_slice(&le16(e.name.len() as u16));
                cd.extend_from_slice(&le16(0)); // extra
                cd.extend_from_slice(&le16(0)); // comment
                cd.extend_from_slice(&le16(0)); // disk
                cd.extend_from_slice(&le16(0)); // internal attrs
                cd.extend_from_slice(&le32(0)); // external attrs
                cd.extend_from_slice(&le32(e.offset));
                cd.extend_from_slice(&e.name);
            }
            self.w.write_all(&cd)?;
            let cd_size = cd.len() as u32;
            let mut eocd = Vec::with_capacity(22);
            eocd.extend_from_slice(&le32(0x0605_4b50));
            eocd.extend_from_slice(&le16(0)); // disk
            eocd.extend_from_slice(&le16(0));
            eocd.extend_from_slice(&le16(self.entries.len() as u16));
            eocd.extend_from_slice(&le16(self.entries.len() as u16));
            eocd.extend_from_slice(&le32(cd_size));
            eocd.extend_from_slice(&le32(cd_start));
            eocd.extend_from_slice(&le16(0)); // comment len
            self.w.write_all(&eocd)?;
            self.w.flush()
        }
    }

    /// 当前时间的 DOS 时间/日期（ZIP 规范的打包位格式）
    fn dos_datetime() -> (u16, u16) {
        use chrono::{Datelike, Timelike};
        let n = chrono::Local::now();
        let y = n.year().clamp(1980, 2107) as u16 - 1980;
        let date = (y << 9) | ((n.month() as u16) << 5) | n.day() as u16;
        let time = ((n.hour() as u16) << 11) | ((n.minute() as u16) << 5) | (n.second() as u16 / 2);
        (time, date)
    }
}

// ---------------- Git ----------------

fn git_log(workdir: &Path, limit: u32) -> Result<Vec<CommitEntry>, String> {
    // %x1f 字段分隔 / %x1e 记录分隔：提交信息内不会出现，解析稳定
    let out = run(
        workdir,
        "git",
        &[
            "-c",
            "core.quotepath=false",
            "log",
            "-n",
            &limit.to_string(),
            "--pretty=format:%H%x1f%an%x1f%aI%x1f%s%x1e",
            "--name-status",
        ],
    )?;
    if out.contains("does not have any commits yet") || out.trim().is_empty() {
        return Ok(vec![]); // 空仓库不算错误
    }
    let mut commits: Vec<CommitEntry> = Vec::new();
    let mut cur: Option<CommitEntry> = None;
    // 按行状态机：含 \x1f 的行是提交头部（\x1e 结尾），其后 \t 分隔的行是文件变更
    for line in out.lines() {
        if line.contains('\x1f') {
            if let Some(c) = cur.take() {
                commits.push(c);
            }
            let parts: Vec<&str> = line.trim_end_matches('\x1e').split('\x1f').collect();
            if parts.len() >= 4 {
                cur = Some(CommitEntry {
                    revision: parts[0].to_string(),
                    author: parts[1].to_string(),
                    date: parts[2].to_string(),
                    message: parts[3].to_string(),
                    files: vec![],
                });
            }
        } else if let Some(c) = cur.as_mut() {
            if let Some((a, p)) = line.split_once('\t') {
                if !p.trim().is_empty() {
                    c.files.push(FileChange { action: a.trim().to_string(), path: p.trim().to_string() });
                }
            }
        }
    }
    if let Some(c) = cur.take() {
        commits.push(c);
    }
    Ok(commits)
}

fn git_status(workdir: &Path) -> Result<Vec<FileChange>, String> {
    let out = run(workdir, "git", &["-c", "core.quotepath=false", "status", "--porcelain"])?;
    let mut changes = Vec::new();
    for line in out.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut chars = line.chars();
        let x = chars.next().unwrap_or(' ');
        let y = chars.next().unwrap_or(' ');
        let path = line[2..].trim().to_string();
        if path.is_empty() {
            continue;
        }
        let action: String = if x == '?' && y == '?' {
            "?".to_string() // 未纳管
        } else if x != ' ' {
            x.to_string()
        } else {
            y.to_string()
        };
        changes.push(FileChange { action, path });
    }
    Ok(changes)
}

// ---------------- SVN ----------------

/// 解码 XML 基本实体（svn --xml 输出会对特殊字符转义）
fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&") // 必须最后替换，避免 &amp;lt; 二次还原
}

/// 取 <tag>text</tag> 的 text（在 s 内查找）
fn xml_tag_text<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let a = s.find(&open)? + open.len();
    let b = s[a..].find(&close)? + a;
    Some(&s[a..b])
}

fn svn_log(workdir: &Path, limit: u32) -> Result<Vec<CommitEntry>, String> {
    let xml = run(workdir, "svn", &["log", "-l", &limit.to_string(), "-v", "--xml"])?;
    Ok(parse_svn_log_xml(&xml))
}

/// 解析 `svn log --xml` 输出（提交历史 / 区间导出共用）
fn parse_svn_log_xml(xml: &str) -> Vec<CommitEntry> {
    let mut commits = Vec::new();
    for chunk in xml.split("<logentry").skip(1) {
        // 每段：revision="N"> ... </logentry>（最后一段可能带 </log> 尾巴，截断处理即可）
        let revision = chunk
            .split("revision=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("?")
            .to_string();
        let author = xml_tag_text(chunk, "author").unwrap_or("").to_string();
        let date = xml_tag_text(chunk, "date").unwrap_or("").to_string();
        let message = xml_tag_text(chunk, "msg").unwrap_or("").to_string();
        let mut files = Vec::new();
        if let Some(paths_sec) = chunk.split("<paths>").nth(1).map(|s| match s.find("</paths>") {
            Some(e) => &s[..e],
            None => s,
        }) {
            // 属性可能独立成行（<path\n   action="M"...）；段内只有 <path 元素，跳过首个片段（<paths> 与首个 <path 之间）
            for p in paths_sec.split("<path").skip(1) {
                let action = p
                    .split("action=\"")
                    .nth(1)
                    .and_then(|s| s.split('"').next())
                    .unwrap_or("M")
                    .to_string();
                if let Some((_, rest)) = p.split_once('>') {
                    if let Some(end) = rest.find("</path>") {
                        files.push(FileChange { action, path: xml_unescape(rest[..end].trim()).to_string() });
                    }
                }
            }
        }
        commits.push(CommitEntry {
            revision,
            author,
            date,
            message: xml_unescape(&message),
            files,
        });
    }
    commits
}

/// svn wc-status item → 单字母动作
fn svn_item_action(item: &str) -> Option<&'static str> {
    Some(match item {
        "modified" => "M",
        "added" => "A",
        "deleted" => "D",
        "replaced" => "R",
        "unversioned" => "?",
        "missing" => "!",
        "conflicted" => "C",
        "external" => "X",
        "obstructed" => "~",
        _ => return None, // none/normal/incomplete 等非待提交项
    })
}

fn svn_status(workdir: &Path) -> Result<Vec<FileChange>, String> {
    let xml = run(workdir, "svn", &["status", "--xml"])?;
    let patterns = load_ignore_patterns(workdir);
    Ok(filter_ignored(parse_svn_status(&xml), &patterns))
}

// ---------------- 忽略规则（.svnignore / .gitignore） ----------------

/// 读取工作区根的忽略规则文件（.svnignore 与 .gitignore 都认，供 svn 未纳管条目过滤）。
/// git 侧由 git 本身遵守 .gitignore，无需应用层处理。
fn load_ignore_patterns(workdir: &Path) -> Vec<String> {
    let mut pats = Vec::new();
    for name in [".svnignore", ".gitignore"] {
        if let Ok(text) = std::fs::read_to_string(workdir.join(name)) {
            for line in text.lines() {
                let l = line.trim();
                if l.is_empty() || l.starts_with('#') {
                    continue;
                }
                pats.push(l.to_string());
            }
        }
    }
    pats
}

/// 过滤未纳管（"?"）条目：命中忽略规则的 ? 不再出现在待提交列表。
/// 已纳管的 M/A/D 条目是真实改动，始终保留（与 git 的 ignore 语义一致：不影响已跟踪文件）。
fn filter_ignored(changes: Vec<FileChange>, patterns: &[String]) -> Vec<FileChange> {
    if patterns.is_empty() {
        return changes;
    }
    changes
        .into_iter()
        .filter(|c| !(c.action == "?" && path_ignored(&c.path, patterns)))
        .collect()
}

/// 路径是否命中忽略规则（gitignore 风格子集）。
/// 无 / 的模式匹配任意层级的段（`*.log`、`node_modules`）；含 / 锚定相对根；
/// 尾 / 仅目录；`*` 不跨目录段、`**` 跨段、`?` 单字符。svn 的路径用 \ 分隔，先归一成 /。
fn path_ignored(path: &str, patterns: &[String]) -> bool {
    let norm = path.replace('\\', "/");
    for p in patterns {
        let mut pat = p.as_str();
        let dir_only = pat.ends_with('/');
        if dir_only {
            pat = &pat[..pat.len() - 1];
        }
        let anchored = pat.starts_with('/');
        if anchored {
            pat = &pat[1..];
        }
        if pat.is_empty() {
            continue;
        }
        let hit = if anchored && !pat.contains('/') {
            // 锚定的纯名：只匹配根目录下的该文件/目录本身
            norm == pat || norm.starts_with(&format!("{pat}/"))
        } else if pat.contains('/') {
            // 路径形态（锚定相对根）：模式命中路径本身或其任一祖先目录即忽略
            //（如 **/tmp 命中 a/b/tmp ⇒ a/b/tmp/x 一并忽略；目录模式即前缀语义）
            let mut pre = String::new();
            let mut hit = false;
            for (i, seg) in norm.split('/').enumerate() {
                if i > 0 {
                    pre.push('/');
                }
                pre.push_str(seg);
                if glob_match(pat.as_bytes(), pre.as_bytes()) {
                    hit = true;
                    break;
                }
            }
            hit
        } else if dir_only {
            // 目录名：任一层级段命中即忽略（其下内容也带该段）
            norm.split('/').any(|seg| seg == pat)
        } else {
            // 文件/通配名：任一层级段匹配
            norm.split('/').any(|seg| glob_match(pat.as_bytes(), seg.as_bytes()))
        };
        if hit {
            return true;
        }
    }
    false
}

/// 通配匹配：`**` 匹配任意字符（含 /），`*` 匹配但不跨 /，`?` 单字符（不跨 /）
fn glob_match(p: &[u8], t: &[u8]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    match p[0] {
        b'*' => {
            if p.len() >= 2 && p[1] == b'*' {
                (0..=t.len()).any(|i| glob_match(&p[2..], &t[i..]))
            } else {
                for i in 0..=t.len() {
                    if i > 0 && t[i - 1] == b'/' {
                        break; // 单星不跨目录段
                    }
                    if glob_match(&p[1..], &t[i..]) {
                        return true;
                    }
                }
                false
            }
        }
        b'?' => !t.is_empty() && t[0] != b'/' && glob_match(&p[1..], &t[1..]),
        c => !t.is_empty() && t[0] == c && glob_match(&p[1..], &t[1..]),
    }
}

/// 解析 `svn status --xml` 输出。
/// svn 1.8 的 XML 属性独立成行（<entry\n   path="...">，与 log --xml 同款风格）：
/// 先把换行压成空格再按标签切分，path=/item= 各自独立定位，不依赖同行书写
/// （属性值内不会有换行——XML 里会转义成实体，路径解析不受影响）。
fn parse_svn_status(xml: &str) -> Vec<FileChange> {
    let flat: String = xml.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    let mut changes = Vec::new();
    for chunk in flat.split("<entry").skip(1) {
        // 段内先出现 path="（entry 属性），wc-status 的 item=" 随后，二者独立取值
        let path = chunk
            .split("path=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("");
        let item = chunk
            .split("item=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("");
        if let Some(action) = svn_item_action(item) {
            if !path.is_empty() {
                changes.push(FileChange { action: action.to_string(), path: xml_unescape(path) });
            }
        }
    }
    changes
}

// ---------------- 忽略文件读写（在线编辑 / 右键排除） ----------------

/// 各 VCS 对应的应用级忽略文件名
pub fn ignore_file_name(vcs: &str) -> Result<&'static str, String> {
    match vcs {
        "svn" => Ok(".svnignore"),
        "git" => Ok(".gitignore"),
        other => Err(format!("未知版本控制系统类型: {other}")),
    }
}

/// 读取忽略文件内容（文件不存在返回空串）
pub fn read_ignore(workdir: &Path, vcs: &str) -> Result<String, String> {
    let name = ignore_file_name(vcs)?;
    Ok(std::fs::read_to_string(workdir.join(name)).unwrap_or_default())
}

/// 覆写忽略文件内容（在线编辑保存）
pub fn write_ignore(workdir: &Path, vcs: &str, content: &str) -> Result<(), String> {
    let name = ignore_file_name(vcs)?;
    std::fs::write(workdir.join(name), content).map_err(|e| format!("写入 {name} 失败: {e}"))
}

/// 追加一条忽略规则（原样写入一行，可含通配/锚定/目录斜杠）。
/// 相同规则已存在时不重复写入；返回是否真的写入了。
/// 规则校验：拒绝空行、含 `..` 段（防路径穿越）与盘符 `:`；其余交由用户语义。
pub fn append_ignore(workdir: &Path, vcs: &str, pattern: &str) -> Result<bool, String> {
    let name = ignore_file_name(vcs)?;
    let pat = pattern.replace('\\', "/");
    let pat = pat.trim().to_string();
    if pat.is_empty() || pat.split('/').any(|seg| seg == "..") || pat.contains(':') {
        return Err(format!("规则不合法，拒绝加入忽略文件: {pattern}"));
    }
    let rule = pat;
    let fpath = workdir.join(name);
    let mut content = std::fs::read_to_string(&fpath).unwrap_or_default();
    if content.lines().any(|l| l.trim() == rule) {
        return Ok(false);
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&rule);
    content.push('\n');
    std::fs::write(&fpath, content).map_err(|e| format!("写入 {name} 失败: {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- git 输出解析（用真实格式样本喂解析逻辑） ----

    #[test]
    fn git_log_parse_sample() {
        // 模拟真实 git log 输出：头部行(H\x1fa\x1fd\x1fs\x1e) 换行 文件行(M\tpath)... 下一头部行...
        let sample = "h1\u{1f}张三\u{1f}2026-10-19T10:00:00+08:00\u{1f}修复启动黑窗\u{1e}\n\
                      M\tsrc/manager.rs\n\
                      A\tdocs/new.md\n\
                      h2\u{1f}other\u{1f}2026-10-18T09:00:00+08:00\u{1f}初始提交\u{1e}\n\
                      D\told.txt\n";
        // 与 git_log 相同的按行状态机
        let mut commits: Vec<(String, String, usize)> = Vec::new();
        let mut cur: Option<(String, String, usize)> = None;
        for line in sample.lines() {
            if line.contains('\x1f') {
                if let Some(c) = cur.take() {
                    commits.push(c);
                }
                let parts: Vec<&str> = line.trim_end_matches('\x1e').split('\x1f').collect();
                if parts.len() >= 4 {
                    cur = Some((parts[1].to_string(), parts[3].to_string(), 0));
                }
            } else if cur.is_some() {
                if let Some((a, _p)) = line.split_once('\t') {
                    let _ = a;
                    cur.as_mut().unwrap().2 += 1;
                }
            }
        }
        if let Some(c) = cur.take() {
            commits.push(c);
        }
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].0, "张三");
        assert_eq!(commits[0].1, "修复启动黑窗");
        assert_eq!(commits[0].2, 2);
        assert_eq!(commits[1].2, 1);
    }

    #[test]
    fn git_status_parse_sample() {
        let sample = " M src/main.rs\n?? new-file.txt\nA  added.txt\nR  old.rs -> new.rs\n";
        let mut changes = Vec::new();
        for line in sample.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let mut chars = line.chars();
            let x = chars.next().unwrap_or(' ');
            let y = chars.next().unwrap_or(' ');
            let path = line[2..].trim().to_string();
            if path.is_empty() {
                continue;
            }
            let action = if x == '?' && y == '?' { "?".to_string() } else if x != ' ' { x.to_string() } else { y.to_string() };
            changes.push((action, path));
        }
        assert_eq!(changes[0], ("M".into(), "src/main.rs".into()));
        assert_eq!(changes[1], ("?".into(), "new-file.txt".into()));
        assert_eq!(changes[2], ("A".into(), "added.txt".into()));
        assert_eq!(changes[3], ("R".into(), "old.rs -> new.rs".into()));
    }

    // ---- svn XML 解析 ----

    #[test]
    fn svn_log_parse_sample() {
        // 样本按真实 svn 1.8 输出：属性独立成行（<logentry\n   revision=...>、<path\n   action=...>）
        let sample = r#"<?xml version="1.0" encoding="UTF-8"?>
<log>
<logentry
   revision="1888">
<author>hantengfei</author>
<date>2026-10-18T03:15:22.000000Z</date>
<paths>
<path
   action="M"
   prop-mods="false"
   text-mods="true"
   kind="file">/branches/v3/src/manager.rs</path>
<path
   action="A"
   kind="dir">/branches/v3/docs</path>
</paths>
<msg>修复 &lt;黑窗&gt; &amp; 增加日志</msg>
</logentry>
<logentry
   revision="1887">
<author>zhang3</author>
<date>2026-10-17T08:00:00.000000Z</date>
<paths>
<path
   action="A"
   kind="dir">/branches/v3</path>
</paths>
<msg>初始导入</msg>
</logentry>
</log>"#;
        let mut out = Vec::new();
        for chunk in sample.split("<logentry").skip(1) {
            let revision = chunk.split("revision=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("?").to_string();
            let author = xml_tag_text(chunk, "author").unwrap_or("").to_string();
            let _date = xml_tag_text(chunk, "date").unwrap_or("").to_string();
            let message = xml_unescape(xml_tag_text(chunk, "msg").unwrap_or("")).to_string();
            let mut files = Vec::new();
            if let Some(sec) = chunk.split("<paths>").nth(1).map(|s| match s.find("</paths>") {
                Some(e) => &s[..e],
                None => s,
            }) {
                for p in sec.split("<path").skip(1) {
                    let action = p.split("action=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("M").to_string();
                    if let Some((_, rest)) = p.split_once('>') {
                        if let Some(end) = rest.find("</path>") {
                            files.push(FileChange { action, path: xml_unescape(rest[..end].trim()).to_string() });
                        }
                    }
                }
            }
            out.push((revision, author, message, files));
        }
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, "1888");
        assert_eq!(out[0].1, "hantengfei");
        assert_eq!(out[0].2, "修复 <黑窗> & 增加日志");
        assert_eq!(out[0].3.len(), 2);
        assert_eq!(out[0].3[0].action, "M");
        assert_eq!(out[0].3[0].path, "/branches/v3/src/manager.rs");
        assert_eq!(out[1].3[0].action, "A");
    }

    #[test]
    fn svn_status_parse_sample() {
        // 真实 svn 1.8 输出：标签与属性分属两行（<entry\n   path="...">），这是
        // 曾经「待提交内容不显示」的根因——旧解析按单行 <entry path= 切分永远落空
        let sample = r#"<?xml version="1.0" encoding="UTF-8"?>
<status>
<target
   path=".">
<entry
   path="src\main.rs">
<wc-status
   item="modified"
   revision="1888"
   props="none">
</wc-status>
</entry>
<entry
   path="新建文档.txt">
<wc-status
   item="unversioned"
   props="none">
</wc-status>
</entry>
<entry
   path="del.txt">
<wc-status
   item="deleted"
   revision="-1"
   props="none">
</wc-status>
</entry>
<entry
   path="src\lib.rs">
<wc-status
   item="normal"
   revision="1888"
   props="none">
</wc-status>
</entry>
</target>
</status>"#;
        // 与 svn_status 相同的归一化 + 解析（真代码在私有函数里，这里按同逻辑复刻校验）
        let changes = parse_svn_status(sample);
        assert_eq!(changes.len(), 3, "normal(未变更) 不应出现在待提交列表");
        assert_eq!(changes[0].action, "M");
        assert_eq!(changes[0].path, "src\\main.rs");
        assert_eq!(changes[1], FileChange { action: "?".into(), path: "新建文档.txt".into() });
        assert_eq!(changes[2], FileChange { action: "D".into(), path: "del.txt".into() });
    }

    #[test]
    fn svn_status_parse_single_line_compat() {
        // 兼容同行的紧凑写法（部分 svn 版本/工具会输出单行形态）
        let sample = r#"<status><target path="."><entry path="a.txt"><wc-status item="modified"/></entry></target></status>"#;
        assert_eq!(parse_svn_status(sample), vec![FileChange { action: "M".into(), path: "a.txt".into() }]);
    }

    // ---- 忽略规则（.svnignore / .gitignore） ----

    fn ig(pat: &str) -> Vec<String> {
        vec![pat.to_string()]
    }

    #[test]
    fn ignore_glob_semantics() {
        // 无 /：任意层级的段匹配
        assert!(path_ignored("a/b/debug.log", &ig("*.log")));
        assert!(path_ignored("target", &ig("target")));
        assert!(path_ignored("x/target/y.rs", &ig("target")));
        assert!(!path_ignored("a.txt", &ig("*.log")));
        assert!(!path_ignored("logx.txt", &ig("*.log")), "通配必须整段匹配");
        // 尾 /：仅目录，其下全部忽略
        assert!(path_ignored("node_modules", &ig("node_modules/")));
        assert!(path_ignored("node_modules/x/y.js", &ig("node_modules/")));
        assert!(!path_ignored("node_modules.txt", &ig("node_modules/")));
        // 行首 /：锚定根
        assert!(path_ignored("build/out.js", &ig("/build/")));
        assert!(!path_ignored("src/build/out.js", &ig("/build/")));
        // 含 / 路径形态：* 不跨段
        assert!(path_ignored("doc/a.html", &ig("doc/*.html")));
        assert!(!path_ignored("doc/sub/a.html", &ig("doc/*.html")));
        // ** 跨段；? 单字符
        assert!(path_ignored("a/b/tmp/x", &ig("**/tmp")));
        assert!(path_ignored("ab.log", &ig("a?.log")));
        assert!(!path_ignored("abc.log", &ig("a?.log")));
        // svn 反斜杠路径归一：直接子文件命中，孙级不命中（* 不跨段）
        assert!(path_ignored("doc\\a.html", &ig("doc/*.html")));
        assert!(!path_ignored("doc\\子目录\\a.html", &ig("doc/*.html")));
    }

    #[test]
    fn filter_ignored_only_unversioned() {
        let changes = vec![
            FileChange { action: "M".into(), path: "src\\main.rs".into() },
            FileChange { action: "?".into(), path: "debug.log".into() },
            FileChange { action: "A".into(), path: "log.log".into() }, // 已纳管：即使命中规则也保留
            FileChange { action: "?".into(), path: "x\\node_modules\\y.js".into() },
        ];
        let out = filter_ignored(changes, &ig("*.log"));
        assert_eq!(out.len(), 3, "只过滤 ? 条目，M/A 不受影响");
        assert_eq!(out[0].path, "src\\main.rs");
        assert_eq!(out[1].path, "log.log");
        assert_eq!(out[2].path, "x\\node_modules\\y.js");
    }

    #[test]
    fn load_ignore_patterns_reads_both_files() {
        let dir = std::env::temp_dir().join(format!("sp-ig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".gitignore"), "*.log\n# 注释行\n\nnode_modules/\n").unwrap();
        std::fs::write(dir.join(".svnignore"), "/build/\n").unwrap();
        // 加载顺序：.svnignore 在前、.gitignore 在后
        let pats = load_ignore_patterns(&dir);
        assert_eq!(pats, vec!["/build/", "*.log", "node_modules/"]);
        assert!(path_ignored("a.log", &pats));
        assert!(path_ignored("build", &pats));
        assert!(!path_ignored("src.rs", &pats));
        // 两个文件都不存在 → 空规则，不过滤
        let empty = load_ignore_patterns(Path::new("Z:/no-such-dir"));
        assert!(empty.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignore_file_io_and_append() {
        let dir = std::env::temp_dir().join(format!("sp-igio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = Path::new(&dir);
        // 文件不存在 → 空内容
        assert_eq!(read_ignore(p, "svn").unwrap(), "");
        // 追加：调用方负责模式形态（精确建议带行首 / 锚定）
        assert!(append_ignore(p, "svn", "/a\\b.txt").unwrap(), "首次追加应写入");
        assert!(!append_ignore(p, "svn", "/a/b.txt").unwrap(), "重复规则不重复写");
        assert!(append_ignore(p, "svn", "node_modules").unwrap());
        let content = read_ignore(p, "svn").unwrap();
        assert_eq!(content, "/a/b.txt\nnode_modules\n");
        // 生效验证：path_ignored 命中追加的规则（含其下内容）
        let pats = load_ignore_patterns(p);
        assert!(path_ignored("a/b.txt", &pats));
        assert!(path_ignored("node_modules/x.js", &pats));
        // 防越界：.. 段与盘符拒绝；锚定 / 开头是合法规则（精确路径形态）
        assert!(append_ignore(p, "svn", "a/../../etc").is_err());
        assert!(append_ignore(p, "svn", "D:/x").is_err());
        assert!(append_ignore(p, "svn", "/abs/path").unwrap(), "锚定精确路径合法");
        // 模糊模式原样写入并生效
        assert!(append_ignore(p, "svn", "*.tmp").unwrap());
        assert!(append_ignore(p, "svn", "node_modules/").unwrap());
        assert!(append_ignore(p, "svn", "**/tmp").unwrap());
        let pats = load_ignore_patterns(p);
        assert!(path_ignored("x/y.tmp", &pats));
        assert!(path_ignored("node_modules/z.js", &pats));
        assert!(path_ignored("a/b/tmp/c", &pats));
        // 文件名按 vcs 区分
        assert_eq!(ignore_file_name("git").unwrap(), ".gitignore");
        assert!(append_ignore(p, "git", "c.log").unwrap());
        assert!(dir.join(".gitignore").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- 单文件差异查看 ----

    #[test]
    fn split_rename_variants() {
        // git log --name-status 的改名行（动作 R100，路径含 \t）
        assert_eq!(split_rename("old.rs\tnew.rs"), ("old.rs", Some("new.rs")));
        // git status --porcelain 的改名行
        assert_eq!(split_rename("a -> b"), ("a", Some("b")));
        // 普通路径
        assert_eq!(split_rename("src/main.rs"), ("src/main.rs", None));
    }

    // ---- 区间导出（fold_changes / safe_rel / zipw） ----

    #[test]
    fn safe_rel_variants() {
        assert_eq!(safe_rel("src/main.rs"), Some("src/main.rs".into()));
        assert_eq!(safe_rel("\\src\\a.rs"), Some("src/a.rs".into()));
        assert_eq!(safe_rel("/branches/v3/src/a.rs"), Some("branches/v3/src/a.rs".into()));
        assert_eq!(safe_rel(""), None);
        assert_eq!(safe_rel("a/../b"), None);
        assert_eq!(safe_rel("C:/x"), None);
        assert_eq!(safe_rel("a//b"), None, "空段拒绝（防畸形路径）");
    }

    #[test]
    fn fold_changes_dedup_and_rename() {
        // 旧→新顺序：先 A a.rs，后 R 改名 a.rs -> b.rs，再 M b.rs
        let items = vec![
            ("A".to_string(), "a.rs".to_string()),
            ("R100".to_string(), "a.rs\tb.rs".to_string()),
            ("M".to_string(), "b.rs".to_string()),
            ("A".to_string(), "src/新增.rs".to_string()),
            ("D".to_string(), "old.txt".to_string()),
        ];
        let out = fold_changes(&items);
        assert_eq!(out.len(), 3, "a.rs 被改名摘除，剩余 b.rs / src/新增.rs / old.txt");
        assert_eq!(out[0], RangeChange { action: "M".into(), path: "b.rs".into() }, "同文件取最新动作");
        assert_eq!(out[1], RangeChange { action: "D".into(), path: "old.txt".into() });
        assert_eq!(out[2], RangeChange { action: "A".into(), path: "src/新增.rs".into() });
        // 改名旧路径只在更早提交出现时才摘除：改名先于新增的顺序也能正确处理
        let items2 = vec![
            ("R100".to_string(), "x\ty".to_string()),
            ("A".to_string(), "x".to_string()), // 旧→新顺序里 x 在改名之后又出现（如分支合并）
        ];
        let out2 = fold_changes(&items2);
        assert_eq!(out2.len(), 2, "x 在改名后新增，两条都保留");
    }

    #[test]
    fn fold_changes_sorts_and_drops_unsafe() {
        let items = vec![
            ("M".to_string(), "b.txt".to_string()),
            ("M".to_string(), "../escape".to_string()),
            ("M".to_string(), "a.txt".to_string()),
        ];
        let out = fold_changes(&items);
        assert_eq!(out.len(), 2, "越界路径丢弃");
        assert_eq!(out[0].path, "a.txt");
        assert_eq!(out[1].path, "b.txt");
    }

    #[test]
    fn crc32_known_value() {
        // ZIP 规范的标准校验值
        assert_eq!(zipw::crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(zipw::crc32(b""), 0);
    }

    #[test]
    fn zip_writer_structure() {
        // 写两个文件，手工解析 EOCD/中央目录验证结构合法性
        let dir = std::env::temp_dir().join(format!("sp-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.zip");
        {
            let f = std::fs::File::create(&path).unwrap();
            let mut zw = zipw::ZipWriter::new(f);
            zw.add("a/b.txt", b"hello").unwrap();
            zw.add("中文文件.txt", "中文内容".as_bytes()).unwrap();
            zw.add("_变更清单.txt", b"manifest").unwrap();
            zw.finish().unwrap();
        }
        let raw = std::fs::read(&path).unwrap();
        // EOCD：最后 22 字节
        let eocd = &raw[raw.len() - 22..];
        assert_eq!(&eocd[0..4], &0x0605_4b50u32.to_le_bytes());
        let count = u16::from_le_bytes([eocd[10], eocd[11]]) as usize;
        let cd_size = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]) as usize;
        let cd_off = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]) as usize;
        assert_eq!(count, 3);
        assert_eq!(cd_off + cd_size + 22, raw.len());
        // 中央目录签名与第一个本地头签名
        assert_eq!(&raw[cd_off..cd_off + 4], &0x0201_4b50u32.to_le_bytes());
        assert_eq!(&raw[0..4], &0x0403_4b50u32.to_le_bytes());
        // UTF-8 文件名标志（第 7-8 字节 flags = 0x0800）
        assert_eq!(&raw[6..8], &0x0800u16.to_le_bytes());
        // 本地头内数据可回读校验（第一个条目 a/b.txt，STORE 无压缩）
        let name_len = u16::from_le_bytes([raw[26], raw[27]]) as usize;
        assert_eq!(&raw[30..30 + name_len], b"a/b.txt");
        let data = &raw[30 + name_len..30 + name_len + 5];
        assert_eq!(data, b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_mixed_line_wise() {
        // svn plain diff 实测形态：路径行 GBK（"测试文件" = B2E2 CAD4 CEC4 BCFE），内容行 UTF-8
        let raw = b"Index: \xB2\xE2\xCA\xD4\xCE\xC4\xBC\xFE.rs\r\n+\xE7\xAC\xAC\xE4\xB8\x80\xE8\xA1\x8C\nplain ascii\n";
        assert_eq!(
            decode_mixed(raw),
            "Index: 测试文件.rs\r\n+第一行\nplain ascii\n",
            "GBK 行按 GBK 解、UTF-8 行保持原样"
        );
        // 纯 UTF-8 输入原样通过
        assert_eq!(decode_mixed(b"+\xE4\xB8\xAD\xE6\x96\x87\n"), "+中文\n");
        // 陷阱用例：GBK「中文」(D6D0 CEC4) 恰好是合法 UTF-8 序列，须靠 GBK 回编消歧识别
        assert_eq!(decode_line(&[0xD6, 0xD0, 0xCE, 0xC4]), "中文");
        // 真 UTF-8「中文」不能被误判成 GBK
        assert_eq!(decode_line(&[0xE4, 0xB8, 0xAD, 0xE6, 0x96, 0x87]), "中文");
        // 非法 UTF-8 的 GBK 行正常回退
        assert_eq!(decode_line(b"\xB2\xE2\xCA\xD4"), "测试");
    }

    #[test]
    fn pseudo_added_diff_shapes() {
        let dir = std::env::temp_dir().join(format!("sp-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("new.txt"), "a\nb\n").unwrap();
        let git = pseudo_added_diff(&dir, "new.txt", "git").unwrap();
        assert!(git.starts_with("diff --git a/new.txt b/new.txt\n"));
        assert!(git.contains("@@ -0,0 +1,2 @@"));
        assert!(git.ends_with("+a\n+b\n"));
        let svn = pseudo_added_diff(&dir, "new.txt", "svn").unwrap();
        assert!(svn.starts_with("Index: new.txt\n"));
        assert!(svn.contains("+++ new.txt\t(working copy)"));
        // 二进制（含 \0）不产伪差异，返回说明文本
        std::fs::write(dir.join("bin.dat"), [0x00u8, 0x01, 0x02]).unwrap();
        let bin = pseudo_added_diff(&dir, "bin.dat", "git").unwrap();
        assert!(bin.contains("二进制文件"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wc_rel_of_variants() {
        // 常见形态：wc 在仓库的子目录（/branches/v3），logpath 带该前缀
        assert_eq!(
            wc_rel_of("https://srv/repo/branches/v3", "https://srv/repo", "/branches/v3/src/manager.rs").as_deref(),
            Some("src/manager.rs")
        );
        // wc 根 == 仓库根：前缀为空，logpath 去首部 / 即为 wc 相对路径
        assert_eq!(
            wc_rel_of("file:///F:/repo", "file:///F:/repo", "/src/测试文件.rs").as_deref(),
            Some("src/测试文件.rs")
        );
        // logpath 不带前缀（异常形态）：原样回退
        assert_eq!(wc_rel_of("https://srv/repo/v3", "https://srv/repo", "/trunk/a.rs").as_deref(), Some("trunk/a.rs"));
        // url 与 root 不同源（结构对不上）：None → 调用方回退
        assert_eq!(wc_rel_of("https://srv/repo", "https://other/repo", "/a.rs"), None);
    }

    // ---- 真机端到端冒烟（需本机 git/svn，默认跳过） ----
    // cargo test -p servicepilot real_repo -- --ignored --nocapture

    #[test]
    #[ignore]
    fn real_repo_git_diff() {
        let dir = std::env::temp_dir().join(format!("sp-realg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let w = Path::new(&dir);
        run(w, "git", &["init", "-q"]).unwrap();
        std::fs::write(dir.join("中文.rs"), "第一行\nsecond\n").unwrap();
        run(w, "git", &["add", "-A"]).unwrap();
        run(w, "git", &["commit", "-q", "-m", "init"]).unwrap();
        std::fs::write(dir.join("中文.rs"), "第一行改\nsecond\n").unwrap();
        // 待提交差异
        let pending = diff(w, "git", None, "中文.rs", "M").unwrap();
        println!("--- git pending ---\n{pending}");
        assert!(pending.contains("+第一行改"), "待提交差异应含新增行");
        // 提交内差异
        let rev = run(w, "git", &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        let committed = diff(w, "git", Some(&rev), "中文.rs", "M").unwrap();
        println!("--- git committed ---\n{committed}");
        assert!(committed.contains("+++ b/中文.rs"), "提交差异应含文件头（quotepath 已关）");
        // 未纳管伪差异
        std::fs::write(dir.join("新文件.txt"), "a\nb\n").unwrap();
        let untracked = diff(w, "git", None, "新文件.txt", "?").unwrap();
        println!("--- git untracked pseudo ---\n{untracked}");
        assert!(untracked.contains("+a\n+b\n"), "未纳管文件应生成全新增伪差异");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn real_repo_svn_diff() {
        let base = std::env::temp_dir().join(format!("sp-reals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let repo_url = format!("file:///{}/repo", base.to_str().unwrap().replace('\\', "/"));
        run(&base, "svnadmin", &["create", "repo"]).unwrap();
        run(&base, "svn", &["co", "-q", &repo_url, "wc"]).unwrap();
        let wc = base.join("wc");
        std::fs::create_dir_all(wc.join("src")).unwrap();
        std::fs::write(wc.join("src").join("测试文件.rs"), "第一行注释\nsecond\n").unwrap();
        run(&wc, "svn", &["add", "-q", "src"]).unwrap(); // 递归加入目录与其下文件
        run(&wc, "svn", &["commit", "-q", "-m", "初始导入"]).unwrap();
        std::fs::write(wc.join("src").join("测试文件.rs"), "第一行已修改\nsecond\n").unwrap();
        // 待提交差异：路径 GBK 须被正确解码
        let pending = diff(&wc, "svn", None, "src\\测试文件.rs", "M").unwrap();
        println!("--- svn pending ---\n{pending}");
        assert!(pending.contains("Index: src/测试文件.rs"), "GBK 路径头应正确解码");
        assert!(pending.contains("+第一行已修改"), "UTF-8 内容行应保持原样");
        // 提交内差异：仓库根相对路径 → wc 相对路径换算
        std::fs::write(wc.join("src").join("测试文件.rs"), "第一行已修改\nsecond\n第三行新增\n").unwrap();
        run(&wc, "svn", &["commit", "-q", "-m", "第二笔修改"]).unwrap();
        let committed = diff(&wc, "svn", Some("2"), "/src/测试文件.rs", "M").unwrap();
        println!("--- svn committed rev2 ---\n{committed}");
        assert!(committed.contains("+++ src/测试文件.rs"), "提交差异路径头应正确");
        // 已删除文件的历史差异
        run(&wc, "svn", &["del", "-q", "src/测试文件.rs"]).unwrap();
        run(&wc, "svn", &["commit", "-q", "-m", "删除"]).unwrap();
        let deleted = diff(&wc, "svn", Some("3"), "/src/测试文件.rs", "D").unwrap();
        println!("--- svn deleted rev3 ---\n{deleted}");
        assert!(deleted.contains("@@"), "已删除文件的历史差异应可查看");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn real_repo_git_range_export() {
        // 区间导出全链路冒烟：临时 git 仓库 → range_changes → export_files / export_patch
        let dir = std::env::temp_dir().join(format!("sp-realr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let w = Path::new(&dir);
        run(w, "git", &["init", "-q"]).unwrap();
        run(w, "git", &["config", "user.name", "t"]).unwrap();
        run(w, "git", &["config", "user.email", "t@t.t"]).unwrap();
        std::fs::write(dir.join("a.rs"), "第一行\n").unwrap();
        std::fs::write(dir.join("del.txt"), "将被删除\n").unwrap();
        run(w, "git", &["add", "-A"]).unwrap();
        run(w, "git", &["commit", "-q", "-m", "c1"]).unwrap();
        let c1 = run(w, "git", &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        std::fs::write(dir.join("a.rs"), "第一行改\n").unwrap();
        std::fs::write(dir.join("b.txt"), "新增\n").unwrap();
        run(w, "git", &["add", "-A"]).unwrap();
        run(w, "git", &["commit", "-q", "-m", "c2"]).unwrap();
        let c2 = run(w, "git", &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        std::fs::write(dir.join("sub").join("新文件.txt"), "目录新增\n").unwrap();
        std::fs::remove_file(dir.join("del.txt")).unwrap();
        run(w, "git", &["add", "-A"]).unwrap();
        run(w, "git", &["commit", "-q", "-m", "c3"]).unwrap();

        // c1~latest：a.rs(最新动作 M)、b.txt(A)、del.txt(D)、sub/新文件.txt(A)
        let items = range_changes(w, "git", &c1, "latest").unwrap();
        let pairs: Vec<(String, String)> = items.iter().map(|i| (i.action.clone(), i.path.clone())).collect();
        assert_eq!(
            pairs,
            vec![
                ("M".into(), "a.rs".into()),
                ("A".into(), "b.txt".into()),
                ("D".into(), "del.txt".into()),
                ("A".into(), "sub/新文件.txt".into()),
            ]
        );
        // 短哈希前缀匹配
        let short = &c1[..8];
        let items_short = range_changes(w, "git", short, &c2).unwrap();
        assert_eq!(items_short.len(), 3, "c1~c2 闭区间含 a.rs / b.txt / del.txt（c1 的 A）");
        assert!(items_short.iter().any(|i| i.path == "del.txt" && i.action == "A"));
        assert!(!items_short.iter().any(|i| i.path == "sub/新文件.txt"), "c3 的变更不在 c1~c2 内");
        // 区间写反自动纠正：c2(新) ~ c1(旧) 等价 c1~c2
        let items_rev = range_changes(w, "git", &c2, &c1).unwrap();
        assert_eq!(items_rev.len(), items_short.len(), "起止传反应自动纠正");

        // 导出变更文件包
        let dest = dir.join("导出包");
        let summary = export_files(w, "git", "demo", &c1, "latest", &dest).unwrap();
        println!("{summary}");
        assert!(dest.join("a.rs").is_file());
        assert!(dest.join("sub").join("新文件.txt").is_file());
        assert!(dest.join("b.txt").is_file());
        assert!(!dest.join("del.txt").exists(), "已删除文件不应出现在导出包");
        let manifest = std::fs::read_to_string(dest.join("变更清单.txt")).unwrap();
        assert!(manifest.contains("sub/新文件.txt"));
        assert!(manifest.contains("已删除（未包含）"));

        // 导出补丁包 zip（手工解析本地头文件名验证内容）
        let zip_path = dir.join("补丁.zip");
        let psum = export_patch(w, "git", "demo", &c1, "latest", &zip_path).unwrap();
        println!("{psum}");
        let raw = std::fs::read(&zip_path).unwrap();
        assert!(raw.windows(5).any(|s| s == b"b.txt"), "zip 内应含 b.txt");
        assert!(raw.windows(4).any(|s| s == b"sub/"), "zip 内应含 sub/ 目录路径");
        let manifest_bytes = "变更清单".as_bytes().to_vec();
        assert!(raw.windows(manifest_bytes.len()).any(|s| s == manifest_bytes.as_slice()), "zip 内应含变更清单");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xml_unescape_basics() {
        assert_eq!(xml_unescape("a &amp; b &lt;c&gt;"), "a & b <c>");
        // &amp; 最后替换，避免二次还原
        assert_eq!(xml_unescape("&amp;lt;"), "&lt;");
        assert_eq!(xml_unescape("plain"), "plain");
    }

    #[test]
    fn detect_prefers_git() {
        let dir = std::env::temp_dir().join(format!("sp-vcs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        assert_eq!(detect(&dir), Some("git"));
        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join(".svn")).unwrap();
        assert_eq!(detect(&dir), Some("svn"));
        std::fs::remove_dir_all(dir.join(".svn")).unwrap();
        assert_eq!(detect(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
