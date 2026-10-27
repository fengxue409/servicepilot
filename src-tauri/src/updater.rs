//! 应用自更新：GitHub Releases 检测 + 下载 + 原地交换。
//!
//! 检测：GET /repos/<owner>/<repo>/releases/latest（私有仓库需 Token，走系统自带
//! curl.exe，零新依赖）；版本号按 vMAJOR.MINOR.PATCH 数值比较。
//! 更新：下载 zip 附件 → PowerShell 解压到临时目录 → 原地交换——Windows 允许重命名
//! 运行中的 exe：当前 exe 改为 `*.exe.old`，新 exe 复制回原路径，拉起新实例后由
//! 调用方退出旧进程；遗留的 .old 与本次下载的临时目录在下次启动时清理。

use serde::Serialize;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

pub const REPO_API: &str = "https://api.github.com/repos/fengxue409/servicepilot";

#[derive(Serialize, Debug, Clone)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    /// Release 说明（Markdown 原文，前端展示前几行）
    pub notes: String,
    /// 安装包体积（字节，升级窗口展示用）
    pub size: u64,
}

// ---------------- 进度上报 ----------------

/// 更新进度快照：前端经 update_progress 命令轮询读取（perform 在阻塞线程里跑，
/// 事件推送会随进程退出丢失，轮询 + 全局状态最稳）
#[derive(Serialize, Debug, Clone, Default)]
pub struct UpdateProgress {
    /// idle | download | extract | swap | done | failed
    pub phase: String,
    /// 已下载字节 / 总字节（total=0 表示未知，前端按不确定态展示）
    pub downloaded: u64,
    pub total: u64,
    /// phase=failed 时的错误信息
    pub error: String,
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

fn curl(args: &[&str], token: &str) -> Result<String, String> {
    let auth = format!("Authorization: token {token}");
    let mut a = vec!["-sSL", "--max-time", "30", "-H", "User-Agent: servicepilot"];
    if !token.is_empty() {
        a.push("-H");
        a.push(&auth);
    }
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

// ---------------- 检测 ----------------

/// fetch_latest 结果：tag + 附件 id + 说明 + 附件体积
pub struct LatestRelease {
    pub tag: String,
    pub asset_id: u64,
    pub notes: String,
    pub size: u64,
}

/// 查询最新 Release（私有仓库需 Token）
pub fn fetch_latest(token: &str) -> Result<LatestRelease, String> {
    let body = curl(&["-H", "Accept: application/vnd.github+json", REPO_API], token)?;
    let v: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("GitHub 响应解析失败: {e}（未配置 Token 访问私有仓库时会 404）"))?;
    if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
        return Err(format!("GitHub API: {msg}（私有仓库需在设置中配置 Token）"));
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
    let asset_id = asset
        .get("id")
        .and_then(|i| i.as_u64())
        .ok_or("附件缺少 id")?;
    let size = asset.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
    Ok(LatestRelease { tag, asset_id, notes, size })
}

pub fn check(current: &str, token: &str) -> Result<UpdateInfo, String> {
    let rel = fetch_latest(token)?;
    Ok(UpdateInfo {
        current: current.to_string(),
        latest: rel.tag.trim_start_matches('v').to_string(),
        has_update: is_newer(&rel.tag, current),
        notes: rel.notes,
        size: rel.size,
    })
}

// ---------------- 更新执行 ----------------

/// 下载并原地更新（外层包装：无论成败都把终态写进进度状态，前端轮询到
/// done/failed 即结束等待；成功返回新版本号，调用方拉起新实例并退出本进程）。
pub fn perform(token: &str, cur_ver: &str) -> Result<String, String> {
    let r = perform_inner(token, cur_ver);
    match r {
        Ok(v) => {
            set_progress("done", 1, 1);
            Ok(v)
        }
        Err(e) => {
            fail_progress(&e);
            Err(e)
        }
    }
}

fn perform_inner(token: &str, cur_ver: &str) -> Result<String, String> {
    let rel = fetch_latest(token)?;
    if !is_newer(&rel.tag, cur_ver) {
        return Err(format!("当前已是最新版本 v{cur_ver}"));
    }
    let tmp = std::env::temp_dir().join(format!("sp-update-{}", rel.tag.trim_start_matches('v')));
    let _ = std::fs::remove_dir_all(&tmp); // 上次更新残留
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let zip = tmp.join("update.zip");
    let zip_p = zip.to_string_lossy().to_string();
    let dl = format!("{REPO_API}/releases/assets/{}", rel.asset_id);
    set_progress("download", 0, rel.size);
    // 下载：curl 后台进程 + 每 300ms 轮询目标文件体积上报进度
    //（curl --max-time 兜底超时；总大小来自 Release 附件元数据）
    let mut a = vec![
        "-sSL",
        "--max-time",
        "600",
        "-H",
        "User-Agent: servicepilot",
        "-H",
        "Accept: application/octet-stream",
        "-o",
        &zip_p,
        &dl,
    ];
    let auth;
    if !token.is_empty() {
        auth = format!("Authorization: token {token}");
        a.push("-H");
        a.push(&auth);
    }
    let mut child = Command::new("curl")
        .args(&a)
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
        return Err("下载的安装包异常（过小），请检查 Token 或网络".into());
    }
    // PowerShell 解压（Win10+ 自带；-LiteralPath 防路径特殊字符）
    set_progress("extract", 0, 0);
    let ext = tmp.join("extracted");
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
    // 原地交换：Windows 允许重命名运行中的 exe
    set_progress("swap", 0, 0);
    let cur = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = cur.with_extension("exe.old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&cur, &old).map_err(|e| format!("重命名当前程序失败: {e}"))?;
    let new_gui = ext.join("ServicePilot-GUI.exe");
    if !new_gui.exists() {
        // 交换已发生，尽量回滚避免程序丢失
        let _ = std::fs::rename(&old, &cur);
        return Err("安装包内未找到 ServicePilot-GUI.exe".into());
    }
    std::fs::copy(&new_gui, &cur).map_err(|e| {
        // 复制失败必须回滚，否则原路径丢失
        let _ = std::fs::rename(&old, &cur);
        format!("写入新程序失败: {e}")
    })?;
    // 同目录的 CLI 一并更新（存在才更新；运行中无法覆盖，失败不阻断）
    let cli = cur.parent().unwrap_or(Path::new(".")).join("ServicePilot.exe");
    if cli.exists() {
        let new_cli = ext.join("ServicePilot.exe");
        if new_cli.exists() {
            let _ = std::fs::copy(&new_cli, &cli);
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(rel.tag.trim_start_matches('v').to_string())
}

/// 启动清理：删除上次更新遗留的 *.exe.old
pub fn clean_old_exe() {
    if let Ok(cur) = std::env::current_exe() {
        let old = cur.with_extension("exe.old");
        let _ = std::fs::remove_file(old);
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
}
