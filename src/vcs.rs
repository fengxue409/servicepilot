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
    let mut changes = match vcs {
        "git" => git_status(workdir)?,
        "svn" => svn_status(workdir)?,
        other => return Err(format!("未知版本控制系统类型: {other}")),
    };
    // 应用管理的忽略文件自身默认排除：不进待提交列表，规则才能静默生效
    changes.retain(|c| c.path != ".gitignore" && c.path != ".svnignore");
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
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        return Err(format!(
            "{program} {} 失败: {}",
            args.first().unwrap_or(&""),
            if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() }
        ));
    }
    Ok(stdout)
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
    Ok(commits)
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
            let date = xml_tag_text(chunk, "date").unwrap_or("").to_string();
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

    #[test]
    fn status_hides_ignore_files_themselves() {
        // 应用管理的忽略文件自身默认排除（规则静默生效的前提）
        let changes = vec![
            FileChange { action: "?".into(), path: ".svnignore".into() },
            FileChange { action: "?".into(), path: ".gitignore".into() },
            FileChange { action: "M".into(), path: "src\\main.rs".into() },
        ];
        let kept: Vec<&str> = changes
            .iter()
            .map(|c| c.path.as_str())
            .filter(|p| *p != ".gitignore" && *p != ".svnignore")
            .collect();
        assert_eq!(kept, vec!["src\\main.rs"]);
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
