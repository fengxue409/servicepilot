//! 应用自更新：多源探测 + 后台预下载暂存 + 重启替换。
//!
//! 源策略（设置 update_source，auto 时按序探测、首个可用者胜出并会话内缓存）：
//! - official：api.github.com（项目已开源，公开仓库免 Token，走系统自带 curl.exe，零新依赖），
//!   JSON 拿 tag/说明/附件直链
//! - 代理源（gh-proxy.com / ghproxy.net / ghfast.top）：github.com 前缀镜像——GET
//!   releases/latest 的最终跳转 URL 提取 tag，附件直链按命名约定构造后加前缀下载
//!
//! 两段式更新：prepare（下载→解压→暂存 <data>/update/ServicePilot.exe + version.txt，
//! 不交换不重启）→ 前端左下角提醒用户重启替换 → apply（原地交换：当前 exe 改 *.exe.old，
//! 暂存版复制回原路径）；拉起新实例与退出由调用方负责。Windows 允许重命名运行中的 exe；
//! 遗留 .old 与已完成使命的暂存目录在下次启动时清理。

use serde::Serialize;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

pub const REPO: &str = "fengxue409/servicepilot";
pub const REPO_API: &str = "https://api.github.com/repos/fengxue409/servicepilot";
/// releases/latest 302 跳转目标含 /tag/<tag>，代理源探测 tag 用
pub const LATEST_PAGE: &str = "https://github.com/fengxue409/servicepilot/releases/latest";
/// 附件命名约定（构造代理源直链用）
pub const ASSET_FMT: &str = "ServicePilot-{v}-windows-x64.zip";

pub const SRC_OFFICIAL: &str = "official";

#[derive(Debug)]
pub struct Source {
    /// settings.update_source 里的取值
    pub id: &'static str,
    /// 展示名
    pub label: &'static str,
    /// 代理前缀（加在 github.com URL 前）；official 为空
    pub prefix: &'static str,
}

// static 而非 const：auto 模式并发探测要跨线程借用引用
pub static SOURCES: [Source; 4] = [
    Source { id: SRC_OFFICIAL, label: "官方 GitHub", prefix: "" },
    Source { id: "gh-proxy.com", label: "代理 gh-proxy.com", prefix: "https://gh-proxy.com/" },
    Source { id: "ghproxy.net", label: "代理 ghproxy.net", prefix: "https://ghproxy.net/" },
    Source { id: "ghfast.top", label: "代理 ghfast.top", prefix: "https://ghfast.top/" },
];

/// 归一更新源取值：非法/缺失 → auto（按序自动探测）
pub fn norm_source(v: &str) -> String {
    let v = v.trim();
    if v == "auto" || SOURCES.iter().any(|s| s.id == v) {
        v.to_string()
    } else {
        "auto".into()
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    /// Release 说明（Markdown 原文，前端展示前几行；代理源拿不到说明时为空）
    pub notes: String,
    /// 安装包体积（字节，升级窗口展示用；未知为 0）
    pub size: u64,
    /// 实际命中的更新源（前端展示）
    pub source: String,
}

// ---------------- 进度上报 ----------------

/// 更新进度快照：前端经 update_progress 命令轮询读取（prepare 在阻塞线程里跑，
/// 事件推送会随进程退出丢失，轮询 + 全局状态最稳）
#[derive(Serialize, Debug, Clone, Default)]
pub struct UpdateProgress {
    /// idle | download | extract | ready | failed
    pub phase: String,
    /// 已下载字节 / 总字节（total=0 表示未知，前端按不确定态展示）
    pub downloaded: u64,
    pub total: u64,
    /// phase=failed 时的错误信息
    pub error: String,
    /// 本轮命中的更新源（下载中展示）
    pub source: String,
}

static PROGRESS: OnceLock<std::sync::Mutex<UpdateProgress>> = OnceLock::new();

fn progress_cell() -> &'static std::sync::Mutex<UpdateProgress> {
    PROGRESS.get_or_init(|| {
        std::sync::Mutex::new(UpdateProgress {
            phase: "idle".into(),
            ..Default::default()
        })
    })
}

/// 读取当前进度快照（跨线程安全，锁内短暂克隆）
pub fn progress() -> UpdateProgress {
    progress_cell().lock().unwrap().clone()
}

fn set_progress(phase: &str, downloaded: u64, total: u64) {
    let mut p = progress_cell().lock().unwrap();
    p.phase = phase.into();
    p.downloaded = downloaded;
    p.total = total;
    p.error.clear();
}

fn set_source(label: &str) {
    progress_cell().lock().unwrap().source = label.into();
}

fn fail_progress(err: &str) {
    let mut p = progress_cell().lock().unwrap();
    p.phase = "failed".into();
    p.error = err.into();
}

// ---------------- 版本号 ----------------

/// "v1.2.3" / "1.2.3" → (1, 2, 3)；解析失败返回 None
pub fn parse_version(tag: &str) -> Option<(u64, u64, u64)> {
    let s = tag.trim().trim_start_matches('v');
    let mut it = s.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next()?.parse().ok()?;
    let c = it.next()?.parse().ok()?;
    Some((a, b, c))
}

/// left 是否比 right 新
pub fn is_newer(left: &str, right: &str) -> bool {
    match (parse_version(left), parse_version(right)) {
        (Some(l), Some(r)) => l > r,
        _ => false, // 任一侧解析失败就不提示更新，宁可不报不误报
    }
}

// ---------------- curl 外调 ----------------

fn curl(args: &[&str]) -> Result<String, String> {
    let mut a = vec!["-sSL", "--max-time", "15", "-H", "User-Agent: servicepilot"];
    a.extend_from_slice(args);
    let out = Command::new("curl")
        .args(&a)
        .creation_flags_hide()
        .output()
        .map_err(|e| format!("curl 执行失败: {e}（Windows 10+ 自带 curl.exe）"))?;
    if !out.status.success() {
        return Err(format!(
            "curl 退出码 {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(windows)]
trait HideWindow {
    fn creation_flags_hide(&mut self) -> &mut Self;
}
#[cfg(windows)]
impl HideWindow for Command {
    fn creation_flags_hide(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
    }
}
#[cfg(not(windows))]
trait HideWindow {
    fn creation_flags_hide(&mut self) -> &mut Self {
        self
    }
}
#[cfg(not(windows))]
impl HideWindow for Command {}

// ---------------- 更新源 ----------------

pub struct LatestRelease {
    pub tag: String,
    pub notes: String,
    pub size: u64,
    /// 附件直链（official = GitHub 原链；代理 = 前缀拼接）
    pub download_url: String,
    /// 命中的更新源
    pub source: String,
}

/// auto 模式会话内缓存：check 与 prepare 两次 fetch 复用同一可用源，避免重复探测
static CHOSEN: OnceLock<String> = OnceLock::new();

fn fetch_by(src: &Source) -> Result<LatestRelease, String> {
    if src.prefix.is_empty() {
        fetch_official()
    } else {
        fetch_proxy(src)
    }
}

/// 官方源：Releases API（公开仓库免 Token）
fn fetch_official() -> Result<LatestRelease, String> {
    let body = curl(&["-H", "Accept: application/vnd.github+json", REPO_API])?;
    let v: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("GitHub 响应解析失败: {e}"))?;
    if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
        return Err(format!("GitHub API: {msg}"));
    }
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or("响应缺少 tag_name")?
        .to_string();
    let notes = v.get("body").and_then(|b| b.as_str()).unwrap_or("").to_string();
    // 找 zip 附件（命名约定 ServicePilot-*-windows-x64.zip）
    let asset = v
        .get("assets")
        .and_then(|a| a.as_array())
        .and_then(|arr| {
            arr.iter().find(|a| {
                a.get("name").and_then(|n| n.as_str()).is_some_and(|n| {
                    n.starts_with("ServicePilot-") && n.ends_with("-windows-x64.zip")
                })
            })
        })
        .ok_or("最新 Release 未找到安装包附件（ServicePilot-*-windows-x64.zip）")?;
    let url = asset
        .get("browser_download_url")
        .and_then(|u| u.as_str())
        .ok_or("附件缺少 browser_download_url")?
        .to_string();
    let size = asset.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
    Ok(LatestRelease { tag, notes, size, download_url: url, source: SOURCES[0].label.into() })
}

/// 代理源：releases/latest 最终跳转 URL 提取 tag，附件直链按命名约定构造
fn fetch_proxy(src: &Source) -> Result<LatestRelease, String> {
    let url = format!("{}{}", src.prefix, LATEST_PAGE);
    // 跳转跟随到最终地址（body 丢弃进 NUL），--fail 让 HTTP 错误传播为非零退出码
    let nul = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let final_url = curl(&[
        "--fail", "--max-time", "10", "-o", nul, "-w", "%{url_effective}", &url,
    ])?;
    let tag = final_url
        .split("/tag/")
        .nth(1)
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| parse_version(s).is_some())
        .ok_or_else(|| format!("跳转地址无法解析版本号: {final_url}"))?;
    let ver = tag.trim_start_matches('v');
    let asset = ASSET_FMT.replace("{v}", ver);
    let dl = format!("{}https://github.com/{REPO}/releases/download/{tag}/{asset}", src.prefix);
    // HEAD 取体积（部分代理不支持 HEAD 或不回 content-length，取不到就按不确定态展示）
    let size = head_size(&dl).unwrap_or(0);
    Ok(LatestRelease { tag, notes: String::new(), size, download_url: dl, source: src.label.into() })
}

fn head_size(url: &str) -> Option<u64> {
    let out = curl(&["-I", "--max-time", "8", url]).ok()?;
    out.lines()
        .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
        .and_then(|l| l.split(':').nth(1))
        .and_then(|s| s.trim().parse().ok())
}

/// 取最新 Release：pref 指定具体源则只用该源（失败即报错不回退）；
/// auto 并发探测全部源、取首个成功者（整体等待 ≈ 最快可用源的单次超时，
/// 串行逐源探测会把检查拖到分钟级）
pub fn fetch_latest(pref: &str) -> Result<LatestRelease, String> {
    let pref = norm_source(pref);
    if pref != "auto" {
        let src = SOURCES.iter().find(|s| s.id == pref).unwrap();
        return fetch_by(src).map_err(|e| format!("更新源 {} 不可用: {e}", src.label));
    }
    if let Some(id) = CHOSEN.get() {
        if let Some(src) = SOURCES.iter().find(|s| s.id == id.as_str()) {
            if let Ok(r) = fetch_by(src) {
                return Ok(r);
            }
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    for src in SOURCES.iter() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            if let Ok(r) = fetch_by(src) {
                let _ = tx.send((src.id, r));
            }
        });
    }
    drop(tx); // 全部源都失败时 channel 关闭，recv 返回 Err
    match rx.recv() {
        Ok((id, r)) => {
            let _ = CHOSEN.set(id.to_string());
            Ok(r)
        }
        Err(_) => Err("全部更新源不可用（官方 GitHub 与代理镜像均探测失败，请检查网络或换手动指定源）".into()),
    }
}

pub fn check(current: &str, pref: &str) -> Result<UpdateInfo, String> {
    let rel = fetch_latest(pref)?;
    Ok(UpdateInfo {
        current: current.to_string(),
        latest: rel.tag.trim_start_matches('v').to_string(),
        has_update: is_newer(&rel.tag, current),
        notes: rel.notes,
        size: rel.size,
        source: rel.source,
    })
}

// ---------------- 更新执行（两段式） ----------------

/// 暂存目录里的待替换版本号（version.txt）
pub fn staged_version(stage: &Path) -> Option<String> {
    std::fs::read_to_string(stage.join("version.txt"))
        .ok()
        .map(|s| s.trim().trim_start_matches('v').to_string())
        .filter(|s| !s.is_empty())
}

/// 预下载：下载安装包 → 解压 → 暂存新程序到 <data>/update/（不交换不重启）。
/// 成功返回新版本号并把进度置 ready，前端轮询到后提示用户重启替换。
pub fn prepare(stage: &Path, cur_ver: &str, pref: &str) -> Result<String, String> {
    let r = prepare_inner(stage, cur_ver, pref);
    match r {
        Ok(v) => {
            set_progress("ready", 1, 1);
            Ok(v)
        }
        Err(e) => {
            fail_progress(&e);
            Err(e)
        }
    }
}

fn prepare_inner(stage: &Path, cur_ver: &str, pref: &str) -> Result<String, String> {
    let rel = fetch_latest(pref)?;
    if !is_newer(&rel.tag, cur_ver) {
        return Err(format!("当前已是最新版本 v{cur_ver}"));
    }
    // 已暂存的版本不落后于最新 → 无需重下（重启后暂存即被清理，这里只服务同会话内重复触发）
    if let Some(v) = staged_version(stage) {
        if parse_version(&v).map(|s| s >= parse_version(&rel.tag).unwrap_or((0, 0, 0))).unwrap_or(false) {
            return Ok(v);
        }
        let _ = std::fs::remove_dir_all(stage); // 旧暂存落后于最新，清掉重下
    }
    std::fs::create_dir_all(stage).map_err(|e| e.to_string())?;
    set_progress("download", 0, rel.size);
    set_source(&rel.source);
    let zip = stage.join("update.zip");
    let zip_p = zip.to_string_lossy().to_string();
    // 下载：curl 后台进程 + 每 300ms 轮询目标文件体积上报进度
    //（curl --max-time 兜底超时；总大小来自 Release 附件元数据，代理源可能拿不到）
    let mut child = Command::new("curl")
        .args([
            "-sSL",
            "--fail",
            "--max-time",
            "600",
            "-H",
            "User-Agent: servicepilot",
            "-o",
            &zip_p,
            &rel.download_url,
        ])
        .creation_flags_hide()
        .spawn()
        .map_err(|e| format!("curl 执行失败: {e}（Windows 10+ 自带 curl.exe）"))?;
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let downloaded = std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
        set_progress("download", downloaded, rel.size);
        match child.try_wait() {
            Ok(Some(st)) => {
                if !st.success() {
                    return Err(format!("下载失败（curl 退出码 {:?}）", st.code()));
                }
                break;
            }
            Ok(None) => continue,
            Err(e) => return Err(format!("等待下载进程失败: {e}")),
        }
    }
    let got = std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
    set_progress("download", got, rel.size);
    if got < 100_000 {
        return Err("下载的安装包异常（过小），请检查网络或更换更新源".into());
    }
    // PowerShell 解压（Win10+ 自带；-LiteralPath 防路径特殊字符）
    set_progress("extract", 0, 0);
    let ext = stage.join("extracted");
    let ps = format!(
        "Expand-Archive -LiteralPath \"{}\" -DestinationPath \"{}\" -Force",
        zip_p,
        ext.to_string_lossy()
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps])
        .creation_flags_hide()
        .output()
        .map_err(|e| format!("解压失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "解压失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    // 暂存新程序：合并版安装包只含单文件 ServicePilot.exe（CLI+GUI）；旧布局
    // （ServicePilot-GUI.exe + 独立 CLI）兼容回退，供老版本程序预下载过渡
    let new_merged = ext.join("ServicePilot.exe");
    let new_legacy = ext.join("ServicePilot-GUI.exe");
    let new_exe = if new_merged.exists() {
        new_merged
    } else if new_legacy.exists() {
        new_legacy
    } else {
        return Err("安装包内未找到 ServicePilot.exe（或旧版 ServicePilot-GUI.exe）".into());
    };
    std::fs::copy(&new_exe, stage.join("ServicePilot.exe")).map_err(|e| format!("暂存新程序失败: {e}"))?;
    std::fs::write(stage.join("version.txt"), &rel.tag).map_err(|e| format!("写入版本标记失败: {e}"))?;
    let _ = std::fs::remove_dir_all(&ext);
    let _ = std::fs::remove_file(&zip);
    Ok(rel.tag.trim_start_matches('v').to_string())
}

/// 重启替换：用暂存的新版本原地交换当前程序（Windows 允许重命名运行中的 exe）。
/// 成功后由调用方拉起新实例并退出本进程。
pub fn apply(stage: &Path) -> Result<(), String> {
    let staged = stage.join("ServicePilot.exe");
    if !staged.exists() {
        return Err("暂存目录中没有新版本程序，请重新检查更新".into());
    }
    let cur = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = cur.with_extension("exe.old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&cur, &old).map_err(|e| format!("重命名当前程序失败: {e}"))?;
    std::fs::copy(&staged, &cur).map_err(|e| {
        // 复制失败必须回滚，否则原路径丢失
        let _ = std::fs::rename(&old, &cur);
        format!("写入新程序失败: {e}")
    })?;
    Ok(())
}

/// 启动清理：删除上次替换遗留的 *.exe.old；暂存目录里版本不新于当前
/// （替换已完成或从未替换）则整个清掉，比当前新则保留待用户重启替换
pub fn clean_old_exe(cur_ver: &str, stage: &Path) {
    if let Ok(cur) = std::env::current_exe() {
        let old = cur.with_extension("exe.old");
        let _ = std::fs::remove_file(old);
    }
    if let Some(v) = staged_version(stage) {
        if !is_newer(&v, cur_ver) {
            let _ = std::fs::remove_dir_all(stage);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parse_and_compare() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("v1.2"), None);
        assert_eq!(parse_version("vx.y.z"), None);
        assert!(is_newer("v1.0.3", "1.0.2"));
        assert!(!is_newer("v1.0.2", "v1.0.2"), "同版本不提示更新");
        assert!(!is_newer("v1.0.1", "v1.0.2"));
        assert!(!is_newer("garbage", "v1.0.2"), "解析失败宁可不报");
        assert!(is_newer("v1.1.0", "v1.0.9"));
        assert!(is_newer("v2.0.0", "v1.9.9"));
    }

    #[test]
    fn progress_state_transitions() {
        set_progress("download", 10, 100);
        let p = progress();
        assert_eq!(p.phase, "download");
        assert_eq!(p.downloaded, 10);
        assert_eq!(p.total, 100);
        assert!(p.error.is_empty());
        fail_progress("boom");
        let p = progress();
        assert_eq!(p.phase, "failed");
        assert_eq!(p.error, "boom");
        // 新一轮更新开始时 set_progress 会清掉上次的 error
        set_progress("download", 0, 1);
        assert!(progress().error.is_empty());
    }

    #[test]
    fn source_normalize() {
        assert_eq!(norm_source("auto"), "auto");
        assert_eq!(norm_source(" official "), "official");
        assert_eq!(norm_source("gh-proxy.com"), "gh-proxy.com");
        assert_eq!(norm_source("nope"), "auto", "非法值回 auto");
        assert_eq!(norm_source(""), "auto");
    }
}
