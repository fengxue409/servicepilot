//! 增量构建缓存：变更检测 + 快照持久化。
//!
//! 目标：服务每次启动（含一键启动/重启）前的构建钩子不再无脑全量执行——
//! 以「构建命令 + 工作目录 + 源码文件快照（mtime + size）」判定自上次成功构建后
//! 是否有变更：无变更 → 跳过构建（缓存命中）；有变更/缓存缺失 → 执行构建命令，
//! 成功后刷新快照。快照存 `<数据目录>/logs/<项目>/<服务>/build-state.json`
//!（与 build.lock 同目录，随服务隔离）。
//!
//! 安全侧原则：任何无法可靠判定变更的情况（无工作目录、快照损坏、跟踪文件超限等）
//! 一律回退为执行构建——宁可多构建，不可漏构建起旧版本。
//! 手动全量构建（`svc build --full` / `start --full-build` 等）跳过检测强制重建。

use crate::store::ServiceCfg;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 不参与变更跟踪的目录名（小写比较）：构建产物、依赖与运行期写入目录——
/// 构建本身会重建前者；服务运行期写日志不应触发下次重建。
/// 只排除明确属于生成物的目录，宁可多检不可漏检（bin 等可能有源码的目录不排除）。
const EXCLUDE_DIRS: &[&str] = &[
    "target", "build", "dist", "out", "node_modules", "logs", "log", "tmp", "temp", "__pycache__",
];

/// 跟踪文件数上限：超过则放弃增量检测（始终全量构建）
const MAX_FILES: usize = 50_000;

/// 目录递归深度保护（防符号链接环/病态深树）
const MAX_DEPTH: u32 = 64;

/// 单文件指纹：修改时间（自 epoch 纳秒，截断饱和）+ 大小。
/// mtime+size 是 Make/turbo 等同款低成本口径：一次 stat 即可，不用读内容算哈希。
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    mtime_nanos: u64,
    size: u64,
}

#[derive(Serialize, Deserialize)]
struct BuildState {
    build_command: String,
    workdir: String,
    built_at: String,
    /// 相对路径（/ 分隔）→ 指纹
    files: BTreeMap<String, Stamp>,
}

/// 快照文件路径（与服务日志、build.lock 同目录）
pub fn state_path(log_dir: &Path) -> PathBuf {
    log_dir.join("build-state.json")
}

/// 变更检测结论
pub enum Plan {
    /// 无变更：跳过本次构建（携带命中原因，写入服务日志）
    Skip(String),
    /// 需要执行构建（携带原因：首次/配置变更/变更明细/回退说明）
    Build(String),
}

fn stamp_of(p: &Path) -> Option<Stamp> {
    let m = fs::metadata(p).ok()?;
    let nanos = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .unwrap_or(u64::MAX);
    Some(Stamp { mtime_nanos: nanos, size: m.len() })
}

/// 扫描跟踪根下的全部文件快照（相对路径统一 / 分隔）。
/// Err = 无法可靠扫描（调用方回退全量构建）。
fn scan(root: &Path) -> Result<BTreeMap<String, Stamp>, String> {
    let mut out = BTreeMap::new();
    walk(root, root, 0, &mut out)?;
    Ok(out)
}

fn walk(root: &Path, dir: &Path, depth: u32, out: &mut BTreeMap<String, Stamp>) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("目录层级超过 {MAX_DEPTH}（疑似符号链接环）"));
    }
    if out.len() > MAX_FILES {
        return Err(format!("跟踪文件超过 {MAX_FILES} 上限"));
    }
    let rd = fs::read_dir(dir).map_err(|e| format!("读取目录 {} 失败: {e}", dir.display()))?;
    for e in rd {
        let e = e.map_err(|e| format!("遍历目录项失败: {e}"))?;
        // file_type 不跟随符号链接：链接当普通文件记录指纹，不深入（防环）
        let ft = e.file_type().map_err(|e| format!("读取文件类型失败: {e}"))?;
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        if ft.is_dir() {
            if name.starts_with('.') || EXCLUDE_DIRS.contains(&name.to_lowercase().as_str()) {
                continue;
            }
            walk(root, &p, depth + 1, out)?;
        } else {
            if out.len() >= MAX_FILES {
                return Err(format!("跟踪文件超过 {MAX_FILES} 上限"));
            }
            if name.starts_with('.') {
                continue; // .env/.gitignore 等点开头文件不是构建输入
            }
            if let Some(st) = stamp_of(&p) {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, st);
            }
        }
    }
    Ok(())
}

/// 变更检测：对照上次成功构建的快照判定本次构建行为。
/// `force_full` = 手动全量构建，直接跳过检测。
pub fn plan(cfg: &ServiceCfg, log_dir: &Path, wd: Option<&Path>, force_full: bool) -> Plan {
    if force_full {
        return Plan::Build("手动指定全量构建，跳过变更检测".into());
    }
    let Some(wd) = wd else {
        return Plan::Build("服务未配置工作目录，无法做变更检测，执行全量构建".into());
    };
    let text = match fs::read_to_string(state_path(log_dir)) {
        Ok(t) => t,
        Err(_) => return Plan::Build("无增量构建缓存记录（首次构建），执行全量构建".into()),
    };
    let st: BuildState = match serde_json::from_str(&text) {
        Ok(s) => s,
        Err(e) => return Plan::Build(format!("增量构建缓存损坏（{e}），执行全量构建")),
    };
    if st.build_command != cfg.build_command || st.workdir != cfg.workdir {
        return Plan::Build("构建命令或工作目录已变更，执行全量构建".into());
    }
    let cur = match scan(wd) {
        Ok(c) => c,
        Err(e) => return Plan::Build(format!("变更检测不可用（{e}），执行全量构建")),
    };
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut changed = 0usize;
    let mut examples: Vec<String> = Vec::new();
    let mut note_example = |kind: &str, path: &str| {
        if examples.len() < 4 {
            examples.push(format!("{kind} {path}"));
        }
    };
    for (k, v) in &cur {
        match st.files.get(k) {
            None => {
                added += 1;
                note_example("新增", k);
            }
            Some(o) if o != v => {
                changed += 1;
                note_example("修改", k);
            }
            _ => {}
        }
    }
    for k in st.files.keys() {
        if !cur.contains_key(k) {
            removed += 1;
            note_example("删除", k);
        }
    }
    if added + removed + changed == 0 {
        Plan::Skip(format!(
            "自上次构建（{}）后工作目录无文件变更，跳过构建",
            st.built_at
        ))
    } else {
        let more = {
            let total = added + removed + changed;
            if total > examples.len() {
                format!(" 等 {} 项", total)
            } else {
                String::new()
            }
        };
        Plan::Build(format!(
            "检测到工作目录变更（新增 {added} / 删除 {removed} / 修改 {changed}）: {}{}",
            examples.join("、"),
            more
        ))
    }
}

/// 构建成功后刷新快照（记录当前构建命令/工作目录与文件指纹）。
/// 失败不致命：仅本次不落快照，下次构建按最近一次成功快照判定变更（安全侧不误跳）。
pub fn record(cfg: &ServiceCfg, log_dir: &Path, wd: Option<&Path>) -> Result<(), String> {
    let Some(wd) = wd else {
        return Err("服务未配置工作目录，跳过增量缓存记录".into());
    };
    let files = scan(wd)?;
    let st = BuildState {
        build_command: cfg.build_command.clone(),
        workdir: cfg.workdir.clone(),
        built_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        files,
    };
    let text = serde_json::to_string_pretty(&st).map_err(|e| format!("序列化失败: {e}"))?;
    fs::write(state_path(log_dir), text).map_err(|e| {
        format!("写 {} 失败: {e}", state_path(log_dir).display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn cfg(cmd: &str, workdir: &str) -> ServiceCfg {
        ServiceCfg {
            id: "s".into(),
            name: "S".into(),
            command: "noop".into(),
            workdir: workdir.into(),
            env: BTreeMap::new(),
            port: None,
            depends_on: vec![],
            order: 0,
            wait_secs: None,
            build_command: cmd.into(),
            build_timeout_secs: None,
            classpath: vec![],
        }
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sp-bcache-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn log_dir_of(work: &Path) -> PathBuf {
        let d = work.parent().unwrap().join("logs-svc");
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// 首次（无缓存）→ 全量；record 后再检 → 跳过
    #[test]
    fn first_build_then_cache_hit() {
        let work = tmp_dir("first");
        let work = work.join("app");
        fs::create_dir_all(work.join("src")).unwrap();
        fs::write(work.join("src/a.java"), "class A {}").unwrap();
        let log_dir = log_dir_of(&work);
        let c = cfg("mvn package", work.to_string_lossy().as_ref());
        let wd = Some(work.as_path());
        match plan(&c, &log_dir, wd, false) {
            Plan::Build(r) => assert!(r.contains("首次"), "{r}"),
            Plan::Skip(r) => panic!("首次构建不应命中缓存: {r}"),
        }
        record(&c, &log_dir, wd).unwrap();
        match plan(&c, &log_dir, wd, false) {
            Plan::Skip(r) => assert!(r.contains("无文件变更"), "{r}"),
            Plan::Build(r) => panic!("无变更应命中缓存: {r}"),
        }
        fs::remove_dir_all(work.parent().unwrap()).ok();
        fs::remove_dir_all(&log_dir).ok();
    }

    /// 修改文件内容（mtime+size 变化）→ Build 且原因带变更明细；record 后恢复命中
    #[test]
    fn modified_file_triggers_build_with_detail() {
        let work = tmp_dir("mod");
        let work = work.join("app");
        fs::create_dir_all(work.join("src")).unwrap();
        fs::write(work.join("src/a.java"), "class A {}").unwrap();
        let log_dir = log_dir_of(&work);
        let c = cfg("mvn package", work.to_string_lossy().as_ref());
        let wd = Some(work.as_path());
        record(&c, &log_dir, wd).unwrap();
        // 改内容（size 必变，避免 mtime 粒度问题）
        fs::write(work.join("src/a.java"), "class A { int x; }").unwrap();
        match plan(&c, &log_dir, wd, false) {
            Plan::Build(r) => {
                assert!(r.contains("修改 1"), "应报告修改数: {r}");
                assert!(r.contains("a.java"), "明细应含变更文件: {r}");
            }
            Plan::Skip(r) => panic!("内容已变更不应命中缓存: {r}"),
        }
        // 新增文件
        fs::write(work.join("src/b.java"), "class B {}").unwrap();
        match plan(&c, &log_dir, wd, false) {
            Plan::Build(r) => assert!(r.contains("新增 1"), "{r}"),
            Plan::Skip(_) => panic!("新增文件不应命中缓存"),
        }
        // 删除文件
        fs::remove_file(work.join("src/a.java")).unwrap();
        match plan(&c, &log_dir, wd, false) {
            Plan::Build(r) => assert!(r.contains("删除 1"), "{r}"),
            Plan::Skip(_) => panic!("删除文件不应命中缓存"),
        }
        record(&c, &log_dir, wd).unwrap();
        assert!(matches!(plan(&c, &log_dir, wd, false), Plan::Skip(_)));
        fs::remove_dir_all(work.parent().unwrap()).ok();
        fs::remove_dir_all(&log_dir).ok();
    }

    /// 排除目录（target/build/logs/点开头）不参与跟踪：写这些目录不触发重建
    #[test]
    fn excluded_dirs_do_not_trigger() {
        let work = tmp_dir("excl");
        let work = work.join("app");
        fs::create_dir_all(work.join("src")).unwrap();
        fs::write(work.join("src/a.java"), "A").unwrap();
        let log_dir = log_dir_of(&work);
        let c = cfg("mvn package", work.to_string_lossy().as_ref());
        let wd = Some(work.as_path());
        record(&c, &log_dir, wd).unwrap();
        // 构建产物 / 依赖 / 运行日志 / 隐藏目录全部写入
        fs::create_dir_all(work.join("target/classes")).unwrap();
        fs::write(work.join("target/classes/a.class"), "x").unwrap();
        fs::create_dir_all(work.join("node_modules/pkg")).unwrap();
        fs::write(work.join("node_modules/pkg/i.js"), "x").unwrap();
        fs::create_dir_all(work.join("logs")).unwrap();
        fs::write(work.join("logs/app.log"), "runtime log").unwrap();
        fs::create_dir_all(work.join(".git/objects")).unwrap();
        fs::write(work.join(".git/objects/ab"), "x").unwrap();
        fs::write(work.join(".hidden"), "x").unwrap();
        match plan(&c, &log_dir, wd, false) {
            Plan::Skip(_) => {}
            Plan::Build(r) => panic!("排除目录写入不应触发重建: {r}"),
        }
        // 源码目录变更仍会触发
        fs::write(work.join("src/a.java"), "A2").unwrap();
        assert!(matches!(plan(&c, &log_dir, wd, false), Plan::Build(_)));
        fs::remove_dir_all(work.parent().unwrap()).ok();
        fs::remove_dir_all(&log_dir).ok();
    }

    /// 构建命令或工作目录变更 → 全量（配置指纹不匹配）
    #[test]
    fn config_change_triggers_full() {
        let work = tmp_dir("cfg");
        let work = work.join("app");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("a.txt"), "a").unwrap();
        let log_dir = log_dir_of(&work);
        let c1 = cfg("mvn package", work.to_string_lossy().as_ref());
        let wd = Some(work.as_path());
        record(&c1, &log_dir, wd).unwrap();
        // 命令变了
        let c2 = cfg("mvn clean package", work.to_string_lossy().as_ref());
        match plan(&c2, &log_dir, wd, false) {
            Plan::Build(r) => assert!(r.contains("构建命令"), "{r}"),
            Plan::Skip(r) => panic!("命令变更不应命中缓存: {r}"),
        }
        // 工作目录变了
        let work2 = work.parent().unwrap().join("app2");
        fs::create_dir_all(&work2).unwrap();
        let c3 = cfg("mvn package", work2.to_string_lossy().as_ref());
        match plan(&c3, &log_dir, Some(work2.as_path()), false) {
            Plan::Build(r) => assert!(r.contains("工作目录"), "{r}"),
            Plan::Skip(r) => panic!("目录变更不应命中缓存: {r}"),
        }
        fs::remove_dir_all(work.parent().unwrap()).ok();
        fs::remove_dir_all(&log_dir).ok();
    }

    /// force_full / 无工作目录 / 缓存损坏 → 一律 Build（安全侧回退）
    #[test]
    fn fallback_paths_always_build() {
        let work = tmp_dir("fall");
        let work = work.join("app");
        fs::create_dir_all(&work).unwrap();
        let log_dir = log_dir_of(&work);
        let c = cfg("mvn package", work.to_string_lossy().as_ref());
        // 有缓存也无视：force_full
        record(&c, &log_dir, Some(work.as_path())).unwrap();
        assert!(matches!(plan(&c, &log_dir, Some(work.as_path()), true), Plan::Build(_)));
        // 无工作目录
        assert!(matches!(plan(&c, &log_dir, None, false), Plan::Build(_)));
        // 缓存损坏
        fs::write(state_path(&log_dir), "{ not json").unwrap();
        match plan(&c, &log_dir, Some(work.as_path()), false) {
            Plan::Build(r) => assert!(r.contains("损坏"), "{r}"),
            Plan::Skip(r) => panic!("缓存损坏不应命中: {r}"),
        }
        // 无工作目录时 record 也拒绝（不写缓存）
        assert!(record(&c, &log_dir, None).is_err());
        fs::remove_dir_all(work.parent().unwrap()).ok();
        fs::remove_dir_all(&log_dir).ok();
    }
}
