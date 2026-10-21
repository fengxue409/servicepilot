//! 应用自更新：GitHub Releases 检测 + 下载 + 原地交换。
//!
//! 检测：GET /repos/<owner>/<repo>/releases/latest（私有仓库需 Token，走系统自带
//! curl.exe，零新依赖）；版本号按 vMAJOR.MINOR.PATCH 数值比较。
//! 更新：下载 zip 附件 → PowerShell 解压到临时目录 → 原地交换——Windows 允许重命名
//! 运行中的 exe：当前 exe 改为 `*.exe.old`，新 exe 复制回原路径，拉起新实例后由
//! 调用方退出旧进程；遗留的 .old 与本次下载的临时目录在下次启动时清理。

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const REPO_API: &str = "https://api.github.com/repos/fengxue409/servicepilot";

#[derive(Serialize, Debug, Clone)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub has_update: bool,
    /// Release 说明（Markdown 原文，前端展示前几行）
    pub notes: String,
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

/// 查询最新 Release：返回 (tag, 附件下载用 asset id, notes)
pub fn fetch_latest(token: &str) -> Result<(String, u64, String), String> {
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
    let asset_id = v
        .get("assets")
        .and_then(|a| a.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|a| {
                    a.get("name").and_then(|n| n.as_str()).is_some_and(|n| {
                        n.starts_with("ServicePilot-") && n.ends_with("-windows-x64.zip")
                    })
                })
                .and_then(|a| a.get("id"))
                .and_then(|i| i.as_u64())
        })
        .ok_or("最新 Release 未找到安装包附件（ServicePilot-*-windows-x64.zip）")?;
    Ok((tag, asset_id, notes))
}

pub fn check(current: &str, token: &str) -> Result<UpdateInfo, String> {
    let (latest, _id, notes) = fetch_latest(token)?;
    Ok(UpdateInfo {
        current: current.to_string(),
        latest: latest.trim_start_matches('v').to_string(),
        has_update: is_newer(&latest, current),
        notes,
    })
}

// ---------------- 更新执行 ----------------

/// 下载并原地更新：返回后进程即将被重启（调用方负责拉起新实例并退出）。
/// 成功返回新版本号；当前 exe 改名为 *.exe.old，下次启动清理。
pub fn perform(token: &str, cur_ver: &str) -> Result<String, String> {
    let (tag, asset_id, _) = fetch_latest(token)?;
    if !is_newer(&tag, cur_ver) {
        return Err(format!("当前已是最新版本 v{cur_ver}"));
    }
    let tmp = std::env::temp_dir().join(format!("sp-update-{}", tag.trim_start_matches('v')));
    let _ = std::fs::remove_dir_all(&tmp); // 上次更新残留
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let zip = tmp.join("update.zip");
    let token_s = token.to_string();
    let zip_p = zip.to_string_lossy().to_string();
    let dl = format!("{REPO_API}/releases/assets/{asset_id}");
    curl(
        &[
            "-L",
            "--max-time",
            "600",
            "-H",
            "Accept: application/octet-stream",
            "-o",
            &zip_p,
            &dl,
        ],
        &token_s,
    )?;
    if std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0) < 100_000 {
        return Err("下载的安装包异常（过小），请检查 Token 或网络".into());
    }
    // PowerShell 解压（Win10+ 自带；-LiteralPath 防路径特殊字符）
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
    Ok(tag.trim_start_matches('v').to_string())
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
}
