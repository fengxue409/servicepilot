//! 补丁包在线比对导入：加载补丁 zip，与项目工作副本逐文件比对，支持整包 / 单文件 /
//! 单变更行三种粒度导入。核心保证：行级导入严格按比对时的对齐结果重建文件，
//! 未选中的变更行绝不进入结果（上下文行始终保留当前工作副本内容）。
//!
//! 补丁包形态：zip（本工具导出的 STORE 包或任意工具压出的 DEFLATE 包均可），
//! 目录结构相对工作副本根；`_变更清单.txt` / `变更清单.txt` 为元数据条目，比对时跳过。
//!
//! 文本识别：含 \0 或 UTF-8/GBK 双向解码无法精确往返 → 按二进制整文件处理；
//! 文本行比对忽略行尾 \r 差异（CRLF/LF 混用不算差异），写出沿用当前文件的主流换行风格。

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// 单文件 diff 行数上限：超过则不做行级比对（仅整文件导入），防止 O(n²) 爆内存
const MAX_DIFF_CELLS: usize = 4_000_000;
/// zip 单条目解压上限（防解压炸弹）
const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// zip 包整体上限
const MAX_ZIP_BYTES: u64 = 256 * 1024 * 1024;
/// 元数据条目（不参与比对导入）
const META_EXACT: [&str; 2] = ["_变更清单.txt", "变更清单.txt"];
const META_PREFIX: [&str; 3] = ["__MACOSX/", ".git/", ".svn/"];

// ---------------- zip 读取 ----------------

pub struct ZipEntry {
    pub name: String,
    pub data: Vec<u8>,
}

/// 读取 zip 全部文件条目：解析中央目录 + 本地头，STORE 直取、DEFLATE 解压。
fn read_zip(path: &Path) -> Result<Vec<ZipEntry>, String> {
    let raw = std::fs::read(path).map_err(|e| format!("读取补丁包失败: {e}"))?;
    if raw.len() as u64 > MAX_ZIP_BYTES {
        return Err(format!("补丁包超过 {}MB 上限", MAX_ZIP_BYTES / 1024 / 1024));
    }
    let raw = raw;
    // EOCD：从尾部搜签名（注释区 ≤ 65535 + EOCD 自身 22 字节）
    let sig = 0x0605_4b50u32.to_le_bytes();
    let scan_start = raw.len().saturating_sub(22 + 65535);
    let mut eocd = None;
    let mut i = raw.len();
    while i > scan_start {
        i -= 1;
        if raw[i..].starts_with(&sig) {
            eocd = Some(i);
            break;
        }
    }
    let eocd = eocd.ok_or("不是有效的 zip 文件（未找到目录结束标记）")?;
    if eocd + 22 > raw.len() {
        return Err("zip 目录结束标记不完整".into());
    }
    let le16 = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
    let le32 = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let count = le16(&raw[eocd + 10..]) as usize;
    let cd_off = le32(&raw[eocd + 16..]) as usize;
    let mut entries = Vec::with_capacity(count);
    let mut p = cd_off;
    for _ in 0..count {
        if p + 46 > raw.len() || !raw[p..].starts_with(&0x0201_4b50u32.to_le_bytes()) {
            // 目录声称的条目数与实际不符 → 包损坏（防静默丢条目导致导入不完整）
            return Err("zip 目录不完整或已损坏（条目数与实际不符）".into());
        }
        let flags = le16(&raw[p + 8..]);
        let method = le16(&raw[p + 10..]);
        let comp_size = le32(&raw[p + 20..]) as usize;
        let crc_expect = le32(&raw[p + 16..]);
        let name_len = le16(&raw[p + 28..]) as usize;
        let extra_len = le16(&raw[p + 30..]) as usize;
        let comment_len = le16(&raw[p + 32..]) as usize;
        let local_off = le32(&raw[p + 42..]) as usize;
        let name = String::from_utf8_lossy(&raw[p + 46..p + 46 + name_len]).replace('\\', "/");
        p += 46 + name_len + extra_len + comment_len;
        // 目录条目跳过
        if name.ends_with('/') {
            continue;
        }
        // 本地头：数据区起点要按本地头的实际 name/extra 长度算（可能与中央目录不同）
        if local_off + 30 > raw.len() {
            return Err(format!("条目 {name} 本地头越界"));
        }
        let lname = le16(&raw[local_off + 26..]) as usize;
        let lextra = le16(&raw[local_off + 28..]) as usize;
        let data_start = local_off + 30 + lname + lextra;
        let data_end = (data_start + comp_size).min(raw.len());
        if data_start > raw.len() || comp_size > raw.len() {
            return Err(format!("条目 {name} 数据越界"));
        }
        let comp = &raw[data_start..data_end];
        // bit 3（流式写、尺寸在数据描述符）：中央目录尺寸仍可信，无需读描述符
        let data = match method {
            0 => comp.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(comp_size.max(1024));
                let mut dec = flate2::read::DeflateDecoder::new(comp);
                dec.read_to_end(&mut out).map_err(|e| format!("条目 {name} 解压失败: {e}"))?;
                out
            }
            m => return Err(format!("条目 {name} 使用不支持的压缩方式 {m}")),
        };
        if data.len() as u64 > MAX_ENTRY_BYTES {
            return Err(format!("条目 {name} 解压后超过 {}MB 上限", MAX_ENTRY_BYTES / 1024 / 1024));
        }
        // CRC 校验（复用导出侧实现；第三方 zip 同样适用）
        let crc = crate::vcs::zipw::crc32(&data);
        if crc != crc_expect && (flags & 0x8) == 0 {
            return Err(format!("条目 {name} 内容校验失败（CRC 不符，补丁包可能已损坏）"));
        }
        entries.push(ZipEntry { name, data });
    }
    if entries.is_empty() {
        return Err("补丁包内没有文件条目".into());
    }
    Ok(entries)
}

// ---------------- 文本识别与行拆分 ----------------

#[derive(Clone, Copy, PartialEq)]
enum Enc {
    Utf8,
    Gbk,
}

/// 文本文件解码：UTF-8 或 GBK；解码后重新编码必须与原字节完全一致（往返校验），
/// 否则视为二进制（None）。记录换行风格供写回时保持原样。
struct TextDoc {
    enc: Enc,
    eol: &'static str,
    lines: Vec<String>,
    /// 原文是否以换行结尾（写回时保持）
    trailing_nl: bool,
}

fn decode_text(bytes: &[u8]) -> Option<TextDoc> {
    if bytes.contains(&0) {
        return None;
    }
    let (enc, text) = if let Ok(s) = std::str::from_utf8(bytes) {
        (Enc::Utf8, s.to_string())
    } else {
        let (g, _, had) = encoding_rs::GBK.decode(bytes);
        if had {
            return None;
        }
        let (re, _, err) = encoding_rs::GBK.encode(&g);
        if err || re.as_ref() != bytes {
            return None; // GBK 往返不一致（混合编码等），按二进制处理
        }
        (Enc::Gbk, g.into_owned())
    };
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let trailing_nl = text.ends_with('\n');
    // 按行拆分，去掉行尾 \r（比对时 CRLF/LF 等价）；原文以 \n 结尾时末段为空串丢弃
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s).to_string())
        .collect();
    if trailing_nl {
        lines.pop();
    }
    if lines.len() == 1 && lines[0].is_empty() && !trailing_nl {
        lines.clear(); // 空文件 → 0 行
    }
    Some(TextDoc { enc, eol, lines, trailing_nl })
}

fn encode_text(doc: &TextDoc, lines: &[String]) -> Vec<u8> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut text = lines.join(doc.eol);
    if doc.trailing_nl {
        text.push_str(doc.eol);
    }
    match doc.enc {
        Enc::Utf8 => text.into_bytes(),
        Enc::Gbk => {
            let (b, _, _) = encoding_rs::GBK.encode(&text);
            b.into_owned()
        }
    }
}

// ---------------- 行级对齐（LCS diff） ----------------

/// 对齐后的一行：ctx 上下文（当前=补丁）/ del 当前将被删除 / ins 补丁将新增
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PatchLine {
    pub kind: String,
    pub text: String,
    /// 当前文件行号（ctx/del 有，ins 无）
    pub old_no: Option<usize>,
    /// 补丁文件行号（ctx/ins 有，del 无）
    pub new_no: Option<usize>,
    /// 变更块编号（连续非上下文行为同一块，ctx 后递增）
    pub group: usize,
}

/// 行对齐：先裁掉公共前后缀，剩余部分在规模允许时用 LCS 精确对齐，
/// 超大文件退化为整块替换（仍保证行级语义：该块整体增删可独立勾选）。
fn align_lines(a: &[String], b: &[String]) -> Vec<PatchLine> {
    let mut out = Vec::new();
    let mut group = 0usize;
    let push = |out: &mut Vec<PatchLine>, kind: &str, text: &str, o: Option<usize>, n: Option<usize>, grp: &mut usize, in_change: bool| {
        if !in_change && kind != "ctx" {
            *grp += 1;
        }
        out.push(PatchLine {
            kind: kind.to_string(),
            text: text.to_string(),
            old_no: o,
            new_no: n,
            group: *grp,
        });
    };
    // 公共前缀
    let mut pre = 0usize;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    for (i, t) in a[..pre].iter().enumerate() {
        push(&mut out, "ctx", t, Some(i + 1), Some(i + 1), &mut group, true);
    }
    // 公共后缀
    let mut suf = 0usize;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let a_mid = &a[pre..a.len() - suf];
    let b_mid = &b[pre..b.len() - suf];
    let mut in_change = false;
    // LCS（规模受限）
    let cells = a_mid.len().saturating_mul(b_mid.len().saturating_add(1));
    let pairs: Vec<(usize, usize)> = if cells <= MAX_DIFF_CELLS {
        lcs_align(a_mid, b_mid)
    } else {
        // 整块替换：全部旧行删除 + 全部新行插入
        a_mid.iter().enumerate().map(|(i, _)| (i, usize::MAX)).chain(b_mid.iter().enumerate().map(|(i, _)| (usize::MAX, i))).collect()
    };
    // pairs 中 usize::MAX 表示该行只存在于一侧；按顺序展开为 del/ins 序列
    for (ai, bi) in pairs {
        if ai != usize::MAX && bi != usize::MAX {
            push(&mut out, "ctx", &a_mid[ai], Some(pre + ai + 1), Some(pre + bi + 1), &mut group, true);
            in_change = false;
        } else {
            if ai != usize::MAX {
                push(&mut out, "del", &a_mid[ai], Some(pre + ai + 1), None, &mut group, in_change);
                in_change = true;
            }
            if bi != usize::MAX {
                push(&mut out, "ins", &b_mid[bi], None, Some(pre + bi + 1), &mut group, in_change);
                in_change = true;
            }
        }
    }
    for (i, t) in a[a.len() - suf..].iter().enumerate() {
        push(&mut out, "ctx", t, Some(a.len() - suf + i + 1), Some(b.len() - suf + i + 1), &mut group, true);
    }
    out
}

/// LCS 完整对齐：匹配对之间插入两侧独有的 del/ins 对（usize::MAX 表示该侧无对应行）
fn lcs_align(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    if a.is_empty() || b.is_empty() {
        let mut out: Vec<(usize, usize)> = a.iter().enumerate().map(|(i, _)| (i, usize::MAX)).collect();
        out.extend(b.iter().enumerate().map(|(j, _)| (usize::MAX, j)));
        return out;
    }
    let n = a.len();
    let m = b.len();
    // dp[i][j] = a[i..] 与 b[j..] 的 LCS 长度
    let mut dp = vec![0u32; (n + 1) * (m + 1)];
    let idx = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[idx(i, j)] = if a[i] == b[j] {
                dp[idx(i + 1, j + 1)] + 1
            } else {
                dp[idx(i + 1, j)].max(dp[idx(i, j + 1)])
            };
        }
    }
    let mut matched: Vec<(usize, usize)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            matched.push((i, j));
            i += 1;
            j += 1;
        } else if dp[idx(i + 1, j)] >= dp[idx(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    // 展开为完整对齐：匹配对之间补齐两侧独有行
    let mut out: Vec<(usize, usize)> = Vec::new();
    let (mut ai, mut bi) = (0usize, 0usize);
    for (pi, pj) in &matched {
        while ai < *pi {
            out.push((ai, usize::MAX));
            ai += 1;
        }
        while bi < *pj {
            out.push((usize::MAX, bi));
            bi += 1;
        }
        out.push((*pi, *pj));
        ai = pi + 1;
        bi = pj + 1;
    }
    while ai < n {
        out.push((ai, usize::MAX));
        ai += 1;
    }
    while bi < m {
        out.push((usize::MAX, bi));
        bi += 1;
    }
    out
}

// ---------------- 比对数据模型与加载 ----------------

#[derive(Debug, Clone, Serialize)]
pub struct PatchFileDiff {
    pub path: String,
    /// 比对时刻当前文件内容的 CRC32 十六进制（工作副本不存在时为空串）。
    /// 行级导入前校验该值，防止「比对后被外部修改」导致行索引错位。
    pub wc_hash: String,
    /// new（当前不存在）/ same（内容一致）/ changed（文本有差异）/ binary（二进制）/ oversize（超限仅整文件）
    pub status: String,
    pub binary: bool,
    /// 当前文件存在未提交的本地修改（Git/SVN status 待提交），导入会覆盖所选行内容
    pub conflict: bool,
    pub wc_exists: bool,
    pub patch_size: usize,
    pub wc_size: u64,
    pub ins_count: usize,
    pub del_count: usize,
    pub lines: Vec<PatchLine>,
    pub warning: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PatchDiff {
    pub zip_path: String,
    pub files: Vec<PatchFileDiff>,
    /// 合法性校验拒绝的条目：(条目名, 原因)
    pub rejected: Vec<(String, String)>,
}

fn is_meta(name: &str) -> bool {
    let n = name.trim_start_matches('/');
    META_EXACT.iter().any(|m| n.eq_ignore_ascii_case(m)) || META_PREFIX.iter().any(|p| n.starts_with(p)) || n.split('/').any(|s| s == "__MACOSX" || s == ".DS_Store")
}

/// 加载补丁包并与工作副本比对。vcs 用于冲突校验（当前文件是否有未提交修改）。
pub fn load_patch(workdir: &Path, zip_path: &Path, vcs: &str) -> Result<PatchDiff, String> {
    let entries = read_zip(zip_path)?;
    // 本地待提交集合（冲突标记）
    let local_changed: HashSet<String> = crate::vcs::status(workdir, vcs)
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.action != "D")
        .map(|c| c.path.replace('\\', "/"))
        .collect();
    let mut files = Vec::new();
    let mut rejected = Vec::new();
    let mut seen = HashSet::new();
    for e in entries {
        let rel = e.name.trim_start_matches('/');
        if is_meta(&e.name) {
            continue;
        }
        let Some(rel) = crate::vcs::safe_rel(rel) else {
            rejected.push((e.name.clone(), "路径不合法（含 .. / 盘符 / 空段），已拒绝".to_string()));
            continue;
        };
        if !seen.insert(rel.clone()) {
            rejected.push((e.name.clone(), "重复条目，忽略".to_string()));
            continue;
        }
        let wc_path = workdir.join(&rel);
        let wc_bytes = std::fs::read(&wc_path).ok();
        let wc_exists = wc_bytes.is_some();
        let conflict = wc_exists && local_changed.contains(&rel);
        let same = wc_bytes.as_deref() == Some(e.data.as_slice());
        let doc_b = decode_text(&e.data);
        let doc_a = wc_bytes.as_deref().and_then(decode_text);
        let mut warning = None;
        let (status, binary, lines) = if same {
            ("same", false, Vec::new())
        } else if (wc_exists && doc_a.is_none()) || doc_b.is_none() {
            // 二进制（或文本解码不可往返）：整文件替换
            ("binary", true, Vec::new())
        } else {
            let a = doc_a.map(|d| d.lines).unwrap_or_default();
            let b = doc_b.unwrap().lines;
            let cells = a.len().saturating_mul(b.len().saturating_add(1));
            if cells > MAX_DIFF_CELLS && wc_exists {
                ("oversize", false, Vec::new())
            } else if !wc_exists && b.len() > 2000 {
                ("new", false, Vec::new()) // 新文件超大：不做行级预览，整文件导入
            } else {
                let aligned = align_lines(&a, &b);
                let st = if wc_exists { "changed" } else { "new" };
                (st, false, aligned)
            }
        };
        if status == "oversize" {
            warning = Some("文件过大，未生成行级比对（仅支持整文件导入）".to_string());
        } else if status == "new" && lines.is_empty() {
            warning = Some("新文件行数较多，仅支持整文件导入".to_string());
        }
        let ins_count = lines.iter().filter(|l| l.kind == "ins").count();
        let del_count = lines.iter().filter(|l| l.kind == "del").count();
        let wc_hash = wc_bytes
            .as_deref()
            .map(|b| format!("{:08x}", crate::vcs::zipw::crc32(b)))
            .unwrap_or_default();
        files.push(PatchFileDiff {
            path: rel,
            wc_hash,
            status: status.to_string(),
            binary,
            conflict,
            wc_exists,
            patch_size: e.data.len(),
            wc_size: wc_bytes.as_ref().map(|b| b.len()).unwrap_or(0) as u64,
            ins_count,
            del_count,
            lines,
            warning,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(PatchDiff { zip_path: zip_path.to_string_lossy().replace('\\', "/"), files, rejected })
}

// ---------------- 行级应用 ----------------

/// 单文件导入选择：mode = all（整文件全部变更）| none（跳过）| lines（按行索引）
/// lines 为 PatchLine 数组下标（仅 ins/del 行有效；ctx 行传入会被忽略）。
#[derive(Debug, Clone, Deserialize)]
pub struct FileSelection {
    pub path: String,
    pub mode: String,
    #[serde(default)]
    pub lines: Vec<usize>,
    /// load 时返回的当前文件内容哈希；lines 模式下必须匹配（防比对后文件被外部修改）
    #[serde(default)]
    pub wc_hash: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FileReport {
    pub path: String,
    /// applied | skipped | failed
    pub action: String,
    pub detail: String,
    /// 实际写入的变更行数（del+ins 选中数）
    pub applied_lines: usize,
}

#[derive(Debug, Serialize)]
pub struct ApplyReport {
    pub files: Vec<FileReport>,
    pub applied: usize,
    pub skipped: usize,
    pub failed: usize,
}

/// 应用补丁：重新读 zip + 当前文件，按与 load 相同的对齐算法重建选中文件。
/// 未选中的变更行绝不进入结果文件（上下文/未选中行保留当前内容）。
pub fn apply_patch(workdir: &Path, zip_path: &Path, vcs: &str, selections: &[FileSelection]) -> Result<ApplyReport, String> {
    let entries = read_zip(zip_path)?;
    let mut by_path: std::collections::HashMap<String, &ZipEntry> = std::collections::HashMap::new();
    for e in &entries {
        if is_meta(&e.name) {
            continue;
        }
        if let Some(rel) = crate::vcs::safe_rel(e.name.trim_start_matches('/')) {
            by_path.insert(rel, e);
        }
    }
    // 本地待提交集合（报告冲突标注，不阻断——行级应用本就保留未选行）
    let mut report = ApplyReport { files: Vec::new(), applied: 0, skipped: 0, failed: 0 };
    let local_changed: HashSet<String> = crate::vcs::status(workdir, vcs)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.path.replace('\\', "/"))
        .collect();
    let sel_map: std::collections::HashMap<&str, &FileSelection> =
        selections.iter().map(|s| (s.path.as_str(), s)).collect();
    // 遍历补丁包内文件（保证报告覆盖整包），未出现在 selections 的 → skipped
    let mut paths: Vec<&String> = by_path.keys().collect();
    paths.sort();
    for rel in paths {
        let entry = by_path[rel];
        let sel = sel_map.get(rel.as_str());
        let r = apply_one(workdir, rel, entry, sel.copied(), local_changed.contains(rel));
        match r.action.as_str() {
            "applied" => report.applied += 1,
            "failed" => report.failed += 1,
            _ => report.skipped += 1,
        }
        report.files.push(r);
    }
    // selections 里指向补丁包外路径的 → failed（防误导入到别的位置）
    for s in selections {
        if !by_path.contains_key(&s.path) {
            report.files.push(FileReport {
                path: s.path.clone(),
                action: "failed".into(),
                detail: "补丁包中不存在该文件".into(),
                applied_lines: 0,
            });
            report.failed += 1;
        }
    }
    Ok(report)
}

fn write_out(workdir: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    let dest = workdir.join(rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录 {}: {e}", parent.display()))?;
    }
    std::fs::write(&dest, bytes).map_err(|e| format!("写入 {}: {e}", dest.display()))
}

fn apply_one(workdir: &Path, rel: &str, entry: &ZipEntry, sel: Option<&FileSelection>, local_changed: bool) -> FileReport {
    let mut rep = FileReport { path: rel.to_string(), action: "skipped".into(), detail: String::new(), applied_lines: 0 };
    let Some(sel) = sel else {
        rep.detail = "未选择导入".into();
        return rep;
    };
    if sel.mode == "none" {
        rep.detail = "已跳过（未选择导入）".into();
        return rep;
    }
    let wc_bytes = std::fs::read(workdir.join(rel)).ok();
    let same = wc_bytes.as_deref() == Some(entry.data.as_slice());
    if same {
        rep.detail = "当前内容与补丁一致，无需导入".into();
        rep.action = "skipped".into();
        return rep;
    }
    let doc_b = match decode_text(&entry.data) {
        Some(d) => d,
        None => {
            // 二进制：仅整文件导入
            if sel.mode != "all" {
                rep.detail = "二进制文件仅支持整文件导入".into();
                return rep;
            }
            return match write_out(workdir, rel, &entry.data) {
                Ok(()) => {
                    rep.action = "applied".into();
                    rep.detail = format!("二进制文件已整文件导入（{} 字节）{}", entry.data.len(), conflict_note(local_changed));
                    rep.applied_lines = 0;
                    rep
                }
                Err(e) => {
                    rep.action = "failed".into();
                    rep.detail = e;
                    rep
                }
            };
        }
    };
    let doc_a = wc_bytes.as_deref().and_then(decode_text);
    // 整文件模式：直接写补丁原始字节（不经行引擎，杜绝编码/换行误差）
    if sel.mode == "all" {
        return match write_out(workdir, rel, &entry.data) {
            Ok(()) => {
                rep.action = "applied".into();
                rep.detail = format!("已整文件导入（{} 字节）{}", entry.data.len(), conflict_note(local_changed));
                rep
            }
            Err(e) => {
                rep.action = "failed".into();
                rep.detail = e;
                rep
            }
        };
    }
    // lines 模式：按对齐结果重建（未选行保留当前内容）；新文件以空文档为基线（全部行为新增）
    // 行索引与比对时刻绑定：先校验当前文件内容哈希，防止「比对后被外部修改」导致选中行错位
    if let Some(h) = &sel.wc_hash {
        let cur = wc_bytes
            .as_deref()
            .map(|b| format!("{:08x}", crate::vcs::zipw::crc32(b)))
            .unwrap_or_default();
        if cur != *h {
            rep.action = "failed".into();
            rep.detail = "当前文件内容与比对时不一致（可能已被外部修改），请重新加载比对后再导入".into();
            return rep;
        }
    }
    let doc_a = match doc_a {
        Some(d) => d,
        None => TextDoc { enc: doc_b.enc, eol: doc_b.eol, lines: Vec::new(), trailing_nl: true },
    };
    let a = doc_a.lines.clone();
    let b = doc_b.lines;
    let aligned = align_lines(&a, &b);
    let selected: HashSet<usize> = sel.lines.iter().copied().collect();
    if selected.is_empty() {
        rep.detail = "未选择任何变更行".into();
        return rep;
    }
    let mut out_lines: Vec<String> = Vec::new();
    let mut applied = 0usize;
    for (idx, pl) in aligned.iter().enumerate() {
        match pl.kind.as_str() {
            "ctx" => out_lines.push(a[pl.old_no.unwrap() - 1].clone()),
            "del" => {
                if selected.contains(&idx) {
                    applied += 1; // 删除该行：不进结果
                } else {
                    out_lines.push(a[pl.old_no.unwrap() - 1].clone());
                }
            }
            "ins" => {
                if selected.contains(&idx) {
                    out_lines.push(pl.text.clone());
                    applied += 1;
                }
                // 未选中的新增行：不进入结果
            }
            _ => out_lines.push(a[pl.old_no.unwrap() - 1].clone()),
        }
    }
    // 空文件特殊处理：0 行写空文件
    let bytes = if out_lines.is_empty() { Vec::new() } else { encode_text(&doc_a, &out_lines) };
    match write_out(workdir, rel, &bytes) {
        Ok(()) => {
            rep.action = "applied".into();
            rep.detail = format!("已按所选 {} 个变更行导入{}", applied, conflict_note(local_changed));
            rep.applied_lines = applied;
            rep
        }
        Err(e) => {
            rep.action = "failed".into();
            rep.detail = e;
            rep
        }
    }
}

fn conflict_note(local_changed: bool) -> &'static str {
    if local_changed { "（注意：该文件存在未提交的本地修改，已按所选内容覆盖对应行）" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::zipw::ZipWriter;

    /// 用 STORE 方式写一个测试 zip（复用导出侧写器）
    fn write_store_zip(path: &Path, items: &[(&str, Vec<u8>)]) {
        let f = std::fs::File::create(path).unwrap();
        let mut zw = ZipWriter::new(f);
        for (name, data) in items {
            zw.add(name, data).unwrap();
        }
        zw.finish().unwrap();
    }

    /// 用 DEFLATE 方式写一个 zip（模拟 Windows 资源管理器等第三方工具产物）
    fn write_deflate_zip(path: &Path, items: &[(&str, Vec<u8>)]) {
        use flate2::write::DeflateEncoder;
        use flate2::Compression;
        use std::io::Write;
        let raw = std::fs::File::create(path).unwrap();
        let mut w = std::io::BufWriter::new(raw);
        let le16 = |v: u16| v.to_le_bytes().to_vec();
        let le32 = |v: u32| v.to_le_bytes().to_vec();
        let mut centrals: Vec<(Vec<u8>, u32, u32, u32, u32)> = Vec::new(); // name, crc, comp, uncomp, offset
        let mut offset = 0u32;
        for (name, data) in items {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            let comp = enc.finish().unwrap();
            let crc = crate::vcs::zipw::crc32(data);
            let nb = name.as_bytes();
            let start = offset;
            let mut hdr = Vec::new();
            hdr.extend_from_slice(&le32(0x04034b50));
            hdr.extend_from_slice(&le16(20));
            hdr.extend_from_slice(&le16(0));
            hdr.extend_from_slice(&le16(8)); // DEFLATE
            hdr.extend_from_slice(&le16(0)); // modtime
            hdr.extend_from_slice(&le16(0x2181)); // moddate
            hdr.extend_from_slice(&le32(crc));
            hdr.extend_from_slice(&le32(comp.len() as u32));
            hdr.extend_from_slice(&le32(data.len() as u32));
            hdr.extend_from_slice(&le16(nb.len() as u16));
            hdr.extend_from_slice(&le16(0));
            hdr.extend_from_slice(nb);
            hdr.extend_from_slice(&comp);
            w.write_all(&hdr).unwrap();
            offset += hdr.len() as u32;
            centrals.push((nb.to_vec(), crc, comp.len() as u32, data.len() as u32, start));
        }
        let cd_start = offset;
        let mut cd = Vec::new();
        for (nb, crc, comp, uncomp, off) in &centrals {
            cd.extend_from_slice(&le32(0x02014b50));
            cd.extend_from_slice(&le16(20));
            cd.extend_from_slice(&le16(20));
            cd.extend_from_slice(&le16(0));
            cd.extend_from_slice(&le16(8));
            cd.extend_from_slice(&le16(0)); // modtime
            cd.extend_from_slice(&le16(0x2181)); // moddate（固定合法日期）
            cd.extend_from_slice(&le32(*crc));
            cd.extend_from_slice(&le32(*comp));
            cd.extend_from_slice(&le32(*uncomp));
            cd.extend_from_slice(&le16(nb.len() as u16));
            cd.extend_from_slice(&le16(0));
            cd.extend_from_slice(&le16(0));
            cd.extend_from_slice(&le16(0));
            cd.extend_from_slice(&le16(0));
            cd.extend_from_slice(&le32(0));
            cd.extend_from_slice(&le32(*off));
            cd.extend_from_slice(nb);
        }
        w.write_all(&cd).unwrap();
        let mut eocd = Vec::new();
        eocd.extend_from_slice(&le32(0x06054b50));
        eocd.extend_from_slice(&le16(0));
        eocd.extend_from_slice(&le16(0));
        eocd.extend_from_slice(&le16(centrals.len() as u16));
        eocd.extend_from_slice(&le16(centrals.len() as u16));
        eocd.extend_from_slice(&le32(cd.len() as u32));
        eocd.extend_from_slice(&le32(cd_start));
        eocd.extend_from_slice(&le16(0));
        w.write_all(&eocd).unwrap();
        w.flush().unwrap();
    }

    #[test]
    fn zip_roundtrip_and_deflate() {
        let dir = std::env::temp_dir().join(format!("sp-pz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let items: Vec<(String, Vec<u8>)> = vec![
            ("a.txt".into(), b"hello\nworld\n".to_vec()),
            ("src/中文.rs".into(), "中文内容\n".as_bytes().to_vec()),
            ("empty.bin".into(), vec![0u8, 1, 2, 0, 3]),
        ];
        let refs: Vec<(&str, Vec<u8>)> = items.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        // STORE
        let p1 = dir.join("store.zip");
        write_store_zip(&p1, &refs);
        let out = read_zip(&p1).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[1].name, "src/中文.rs");
        assert_eq!(out[1].data, "中文内容\n".as_bytes());
        assert_eq!(out[2].data, vec![0u8, 1, 2, 0, 3]);
        // DEFLATE（第三方工具形态）
        let p2 = dir.join("deflate.zip");
        write_deflate_zip(&p2, &refs);
        let out2 = read_zip(&p2).unwrap();
        assert_eq!(out2.len(), 3);
        assert_eq!(out2[0].data, b"hello\nworld\n".to_vec());
        assert_eq!(out2[1].data, "中文内容\n".as_bytes());
        assert_eq!(out2[2].data, vec![0u8, 1, 2, 0, 3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn align_lines_groups_and_numbers() {
        let a: Vec<String> = ["1", "2", "3", "4", "5"].iter().map(|s| s.to_string()).collect();
        let b: Vec<String> = ["1", "2改", "3", "5"].iter().map(|s| s.to_string()).collect();
        let al = align_lines(&a, &b);
        let chg: Vec<&PatchLine> = al.iter().filter(|l| l.kind != "ctx").collect();
        // 预期：2→del + 2改→ins 同组（连续变更），4→del 后接 5 ctx，则 4 属新组
        assert_eq!(chg.len(), 3);
        assert_eq!(chg[0].kind, "del");
        assert_eq!(chg[0].group, chg[1].group, "del(2) 与 ins(2改) 同组");
        assert_ne!(chg[0].group, chg[2].group, "del(4) 与前面的块不同组");
        assert_eq!(chg[2].kind, "del");
        assert_eq!(chg[2].old_no, Some(4));
        // 行号
        let ins = al.iter().find(|l| l.kind == "ins").unwrap();
        assert_eq!(ins.text, "2改");
        assert_eq!(ins.new_no, Some(2));
    }

    #[test]
    fn patch_line_level_never_bleeds() {
        // 核心：行级导入不带入未选中变更
        let dir = std::env::temp_dir().join(format!("sp-pi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let w = Path::new(&dir);
        // 当前文件 5 行
        let orig = "line1\nline2\nline3\nline4\nline5\n";
        std::fs::write(dir.join("a.txt"), orig).unwrap();
        // 补丁：line2 改、line4 删、追加 line6
        let patched = "line1\nline2-改\nline3\nline5\nline6\n";
        let zip = dir.join("p.zip");
        write_store_zip(&zip, &[("a.txt", patched.as_bytes().to_vec())]);

        let d = load_patch(w, &zip, "git").unwrap();
        assert_eq!(d.files.len(), 1);
        let f = &d.files[0];
        assert_eq!(f.status, "changed");
        assert_eq!(f.lines.iter().filter(|l| l.kind == "ins").count(), 2);
        assert_eq!(f.lines.iter().filter(|l| l.kind == "del").count(), 2, "line2 与 line4 两条 del");

        // 全部导入 → 与补丁逐字节一致（EOL 保持当前文件的 LF）
        let r = apply_patch(w, &zip, "git", &[FileSelection { path: "a.txt".into(), mode: "all".into(), lines: vec![], wc_hash: None }]).unwrap();
        assert_eq!(r.applied, 1);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), patched);

        // 还原
        std::fs::write(dir.join("a.txt"), orig).unwrap();
        let d = load_patch(w, &zip, "git").unwrap();
        let idx_ins = |t: &str| d.files[0].lines.iter().position(|l| l.kind == "ins" && l.text == t).unwrap();
        let idx_del = |t: &str| d.files[0].lines.iter().position(|l| l.kind == "del" && l.text == t).unwrap();
        // 只选 ins "line2-改"，不选对应 del "line2" → 旧行保留 + 新行追加（语义：保旧增新）
        let sels = vec![FileSelection { path: "a.txt".into(), mode: "lines".into(), lines: vec![idx_ins("line2-改")], wc_hash: None }];
        apply_patch(w, &zip, "git", &sels).unwrap();
        let cur = std::fs::read_to_string(dir.join("a.txt")).unwrap();
        assert_eq!(cur, "line1\nline2\nline2-改\nline3\nline4\nline5\n", "未选的 del/ins 绝不带入；新行按对齐位置插入");

        // 还原：只删 line4、只插入 line6，line2 的修改不带入
        std::fs::write(dir.join("a.txt"), orig).unwrap();
        let d = load_patch(w, &zip, "git").unwrap();
        let mut sel = vec![idx_del("line4"), idx_ins("line6")];
        sel.sort();
        let sels = vec![FileSelection { path: "a.txt".into(), mode: "lines".into(), lines: sel, wc_hash: None }];
        apply_patch(w, &zip, "git", &sels).unwrap();
        let cur = std::fs::read_to_string(dir.join("a.txt")).unwrap();
        assert_eq!(cur, "line1\nline2\nline3\nline5\nline6\n");

        // 未选择任何文件 → 全部 skipped
        std::fs::write(dir.join("a.txt"), orig).unwrap();
        let r = apply_patch(w, &zip, "git", &[]).unwrap();
        assert_eq!(r.skipped, 1);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), orig);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_gbk_binary_meta_reject() {
        let dir = std::env::temp_dir().join(format!("sp-pg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let w = Path::new(&dir);
        // GBK 文本
        let (gbk_old, _, _) = encoding_rs::GBK.encode("第一行\n第二行\n");
        let (gbk_new, _, _) = encoding_rs::GBK.encode("第一行\n第二行改\n第三行\n");
        // 二进制
        let bin = vec![0u8, 159, 146, 150, 0, 255];
        let zip = dir.join("p.zip");
        write_store_zip(
            &zip,
            &[
                ("gbk.txt", gbk_new.as_ref().to_vec()),
                ("app.dll", bin.clone()),
                ("_变更清单.txt", b"manifest".to_vec()),
                ("__MACOSX/gbk.txt", b"junk".to_vec()),
                ("../escape.txt", b"bad".to_vec()),
            ],
        );
        let d = load_patch(w, &zip, "git").unwrap();
        assert_eq!(d.rejected.len(), 1, "../ 路径被拒绝");
        assert!(d.rejected[0].0.contains("escape"));
        // __MACOSX 与 _变更清单 不进比对
        assert_eq!(d.files.len(), 2, "只比对 gbk.txt 与 app.dll");
        let g = d.files.iter().find(|f| f.path == "gbk.txt").unwrap();
        assert_eq!(g.status, "new");
        assert_eq!(g.ins_count, 3, "新文件全部行均为新增（可逐行勾选导入）");
        assert_eq!(g.del_count, 0);
        let b = d.files.iter().find(|f| f.path == "app.dll").unwrap();
        assert_eq!(b.status, "binary");
        // 导入 GBK 新文件（行级：选第一行 + 第二行改，第三行不选）
        let sel: Vec<usize> = g
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind == "ins" && (l.text == "第一行" || l.text == "第二行改"))
            .map(|(i, _)| i)
            .collect();
        let sels = vec![FileSelection { path: "gbk.txt".into(), mode: "lines".into(), lines: sel, wc_hash: None }];
        apply_patch(w, &zip, "git", &sels).unwrap();
        let cur = std::fs::read(dir.join("gbk.txt")).unwrap();
        let (t, _, _) = encoding_rs::GBK.decode(&cur);
        assert_eq!(t, "第一行\n第二行改\n", "GBK 新文件行级导入只含所选行且保持 GBK 编码");
        // 整文件导入 GBK
        let sels = vec![FileSelection { path: "gbk.txt".into(), mode: "all".into(), lines: vec![], wc_hash: None }];
        apply_patch(w, &zip, "git", &sels).unwrap();
        assert_eq!(std::fs::read(dir.join("gbk.txt")).unwrap(), gbk_new.as_ref().to_vec(), "整文件导入与补丁字节一致");
        // 二进制整文件导入
        let sels = vec![FileSelection { path: "app.dll".into(), mode: "all".into(), lines: vec![], wc_hash: None }];
        let r = apply_patch(w, &zip, "git", &sels).unwrap();
        assert_eq!(r.applied, 1);
        assert_eq!(std::fs::read(dir.join("app.dll")).unwrap(), bin);
        // 二进制行级 → skipped
        std::fs::write(dir.join("app.dll"), b"old").unwrap();
        let sels = vec![FileSelection { path: "app.dll".into(), mode: "lines".into(), lines: vec![0], wc_hash: None }];
        let r = apply_patch(w, &zip, "git", &sels).unwrap();
        assert_eq!(r.skipped, 2, "二进制行级不支持 + 未选择的 gbk.txt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_stale_index_rejected() {
        // 核心防御：比对后文件被外部修改 → 行索引失效，apply 必须拒绝而不是错位应用
        let dir = std::env::temp_dir().join(format!("sp-ps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let w = Path::new(&dir);
        std::fs::write(dir.join("a.txt"), "l1\nl2\nl3\n").unwrap();
        let zip = dir.join("p.zip");
        write_store_zip(&zip, &[("a.txt", "l1\nL2改\nl3\nl4\n".as_bytes().to_vec())]);
        let d = load_patch(w, &zip, "git").unwrap();
        let hash = d.files[0].wc_hash.clone();
        assert!(!hash.is_empty());
        // 外部修改文件（比对时刻之后）
        std::fs::write(dir.join("a.txt"), "被外部改掉\n的不同内容\n更长\n的内容\n").unwrap();
        let sels = vec![FileSelection {
            path: "a.txt".into(),
            mode: "lines".into(),
            lines: vec![1],
            wc_hash: Some(hash),
        }];
        let r = apply_patch(w, &zip, "git", &sels).unwrap();
        assert_eq!(r.failed, 1, "陈旧索引必须拒绝");
        assert!(r.files[0].detail.contains("不一致"), "提示重新加载比对: {}", r.files[0].detail);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "被外部改掉\n的不同内容\n更长\n的内容\n", "拒绝时不写文件");
        // 重新 load → 新 hash → 行级导入正常
        let d2 = load_patch(w, &zip, "git").unwrap();
        let sels2 = vec![FileSelection {
            path: "a.txt".into(),
            mode: "lines".into(),
            lines: vec![1],
            wc_hash: Some(d2.files[0].wc_hash.clone()),
        }];
        let r2 = apply_patch(w, &zip, "git", &sels2).unwrap();
        assert_eq!(r2.applied, 1);
        // hash 不传（None，兼容旧调用方）→ 不校验直接应用（CLI/GUI 均带 hash，None 仅向后兼容）
        let sels3 = vec![FileSelection { path: "a.txt".into(), mode: "lines".into(), lines: vec![0], wc_hash: None }];
        let r3 = apply_patch(w, &zip, "git", &sels3).unwrap();
        assert_eq!(r3.applied, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_crlf_preserved() {
        let dir = std::env::temp_dir().join(format!("sp-pc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let w = Path::new(&dir);
        std::fs::write(dir.join("c.txt"), b"a\r\nb\r\nc\r\n").unwrap();
        let zip = dir.join("p.zip");
        write_store_zip(&zip, &[("c.txt", b"a\r\nB2\r\nc\r\nd\r\n".to_vec())]);
        let d = load_patch(w, &zip, "git").unwrap();
        assert_eq!(d.files[0].status, "changed");
        // 全选导入 → CRLF 保持
        let sels = vec![FileSelection { path: "c.txt".into(), mode: "all".into(), lines: vec![], wc_hash: None }];
        apply_patch(w, &zip, "git", &sels).unwrap();
        assert_eq!(std::fs::read(dir.join("c.txt")).unwrap(), b"a\r\nB2\r\nc\r\nd\r\n");
        // 行级：只改 B2 那一行（del b + ins B2）
        let d = load_patch(w, &zip, "git").unwrap();
        let mut sel: Vec<usize> = d.files[0]
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind != "ctx")
            .map(|(i, _)| i)
            .collect();
        sel.sort();
        // 还原原文件，仅选择 del "b"（不选 ins B2）
        std::fs::write(dir.join("c.txt"), b"a\r\nb\r\nc\r\n").unwrap();
        let d = load_patch(w, &zip, "git").unwrap();
        let del_b = d.files[0].lines.iter().position(|l| l.kind == "del" && l.text == "b").unwrap();
        let sels = vec![FileSelection { path: "c.txt".into(), mode: "lines".into(), lines: vec![del_b], wc_hash: None }];
        apply_patch(w, &zip, "git", &sels).unwrap();
        assert_eq!(std::fs::read(dir.join("c.txt")).unwrap(), b"a\r\nc\r\n", "CRLF 文件行级删除后换行风格保持");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_conflict_flag_and_missing_target() {
        let dir = std::env::temp_dir().join(format!("sp-pf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap(); // 仅用于 detect，不做真实 git 操作
        let w = Path::new(&dir);
        std::fs::write(dir.join("a.txt"), b"old\n").unwrap();
        let zip = dir.join("p.zip");
        write_store_zip(&zip, &[("a.txt", b"new\n".to_vec())]);
        // load 时 vcs=git：status 会真实执行 git（无仓库 → Err → 空集合，不 panic）
        let d = load_patch(w, &zip, "git").unwrap();
        assert_eq!(d.files[0].status, "changed");
        assert!(!d.files[0].conflict);
        // selections 指向包外路径 → failed
        let sels = vec![
            FileSelection { path: "a.txt".into(), mode: "all".into(), lines: vec![], wc_hash: None },
            FileSelection { path: "not_in_zip.txt".into(), mode: "all".into(), lines: vec![], wc_hash: None },
        ];
        let r = apply_patch(w, &zip, "git", &sels).unwrap();
        assert_eq!(r.applied, 1);
        assert_eq!(r.failed, 1);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"new\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
