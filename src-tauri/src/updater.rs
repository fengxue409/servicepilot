//! 应用自更新：多源探测 + 后台预下载暂存 + 重启替换。
//!
//! 源策略（设置 update_source，auto 时并发探测、首个可用者胜出并会话内缓存）：
//! - 所有源统一走 GitHub Releases API `/releases/latest`，同一套 JSON 解析：
//!   official 直连 api.github.com，代理源在前缀后拼同一 API 路径（gh-proxy.com
//!   已验证可完整代理该 API）。不再依赖 302 跳转 / HTML 抓取提取 tag——镜像
//!   的反爬页会让那种方式静默失效，且无法拿到附件真实直链与体积。
//! - 附件优先单文件 `ServicePilot.exe`（直接替换，无需解压），兼容旧版
//!   `ServicePilot-*-windows-x64.zip`（下载后解压取 exe）。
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

/// 必须是 /releases/latest——仓库元信息接口没有 tag_name/assets，曾导致所有源解析失败
pub const REPO_API: &str = "https://api.github.com/repos/fengxue409/servicepilot/releases/latest";

pub const SRC_OFFICIAL: &str = "official";
pub const SRC_CUSTOM: &str = "custom";

/// 更新源描述。字段用 String：内置源来自常量，自定义源（用户填的镜像前缀）
/// 只能在运行时构造，&'static str 装不下动态内容。
#[derive(Debug, Clone)]
pub struct Source {
    /// settings.update_source 里的取值
    pub id: String,
    /// 展示名
    pub label: String,
    /// 代理前缀（加在 github.com URL 前）；official 为空
    pub prefix: String,
}

// static 而非 const：auto 模式并发探测要跨线程借用引用
// 实测 ghproxy.net / ghfast.top 已失效（超时 / 空回复 / 403 Invalid input），
// 保留只会拖慢失败路径并制造错误噪音；gh-proxy.com 可完整代理 releases API。
// ghproxy.net 只代理 github.com 文件路径、不代理 api.github.com，对更新流程无用。
pub fn builtin_sources() -> Vec<Source> {
    vec![
        Source { id: SRC_OFFICIAL.into(), label: "官方 GitHub".into(), prefix: String::new() },
        Source { id: "gh-proxy.com".into(), label: "代理 gh-proxy.com".into(), prefix: "https://gh-proxy.com/".into() },
    ]
}

/// 归一自定义镜像前缀：去引号空白；无 scheme 补 https://；确保结尾带 /。
/// 空 → 空（表示未配置）。
pub fn norm_mirror(v: &str) -> String {
    let v = v.trim().trim_matches('"').trim();
    if v.is_empty() {
        return String::new();
    }
    let v = if v.starts_with("http://") || v.starts_with("https://") {
        v.to_string()
    } else {
        format!("https://{v}")
    };
    if v.ends_with('/') {
        v
    } else {
        format!("{v}/")
    }
}

/// 归一更新源取值：非法/缺失 → auto（按序自动探测）
pub fn norm_source(v: &str) -> String {
    let v = v.trim();
    if v == "auto" || v == SRC_CUSTOM || builtin_sources().iter().any(|s| s.id == v) {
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

// ---------------- 网络出口代理 ----------------
//
// 与 src/proxy.rs 的「项目级反向代理引擎」无关：后者是本地 mock 服务监听器。
// 本节只服务更新检查的 curl 外调——Windows 版 curl.exe 不读取注册表里的系统
// 代理（IE/WinINET 设置，Clash/公司代理开关写的就是它），用户开了系统代理后
// 裸 curl 仍直连 GitHub → 检查更新超时/失败。按优先级探测并注入每次外调；
// 无任何代理时不追加任何参数，行为与改动前逐字一致。

#[derive(Debug, Clone)]
struct NetProxy {
    /// curl --proxy 的地址，形如 http://user:pass@host:port（凭据由 curl 原生解析）
    spec: String,
    /// 来源标签，仅用于错误提示（不含凭据）
    from: &'static str,
    /// SP_UPDATE_INSECURE=1 时跳过证书校验（仅 MITM 自签证书场景）
    insecure: bool,
}

/// 代理地址脱敏：http://user:pass@host:8080 → http://***@host:8080
fn redact_proxy(spec: &str) -> String {
    if let Some((scheme, rest)) = spec.split_once("://") {
        if let Some((_, host)) = rest.rsplit_once('@') {
            return format!("{scheme}://***@{host}");
        }
    }
    spec.to_string()
}

/// 错误文本脱敏：curl 的 stderr 有时回显代理 URL，不能把凭据写进界面
fn redact_error_text(text: &str, spec: &str) -> String {
    let mut out = text.to_string();
    if let Some((_, rest)) = spec.split_once("://") {
        if let Some((auth, _)) = rest.rsplit_once('@') {
            out = out.replace(auth, "***");
        }
    }
    out
}

/// ProxyServer 取值：host:port 或 http=host:port;https=host:port;...
/// 分协议写法优先 https（更新请求全是 https），其次 http。
fn parse_proxy_server(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.contains('=') {
        let mut fallback: Option<String> = None;
        for part in raw.split(';') {
            let mut kv = part.splitn(2, '=');
            let key = kv.next().unwrap_or("").trim().to_ascii_lowercase();
            let val = kv.next().unwrap_or("").trim();
            if val.is_empty() {
                continue;
            }
            let spec = normalize_proxy_spec(val);
            if key == "https" {
                return Some(spec);
            }
            if key == "http" || fallback.is_none() {
                fallback = Some(spec);
            }
        }
        fallback
    } else {
        Some(normalize_proxy_spec(raw))
    }
}

/// curl --proxy 需要 scheme；裸 host:port 补 http://
fn normalize_proxy_spec(s: &str) -> String {
    let s = s.trim();
    if s.contains("://") {
        s.to_string()
    } else {
        format!("http://{s}")
    }
}

/// 读取 Windows 系统代理。与 settings.rs 的 reg 调用同款：CREATE_NO_WINDOW 避免 GUI 弹窗。
#[cfg(windows)]
fn win_system_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let reg_query = |name: &str| -> Option<String> {
        let out = Command::new("reg")
            .args(["query", KEY, "/v", name])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text
            .lines()
            .find(|l| l.trim_start().starts_with(name))?;
        line.split_whitespace().last().map(|s| s.trim().to_string())
    };
    let enabled = reg_query("ProxyEnable")?;
    if enabled != "0x1" && enabled != "1" {
        return None;
    }
    parse_proxy_server(&reg_query("ProxyServer").unwrap_or_default())
}

#[cfg(not(windows))]
fn win_system_proxy() -> Option<String> {
    None
}

/// 按优先级探测：应用专属变量 → 通用环境变量 → Windows 系统代理。
/// 无代理返回 None，curl 调用不追加任何参数。
fn detect_net_proxy() -> Option<NetProxy> {
    let insecure = std::env::var("SP_UPDATE_INSECURE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    for (key, from) in [
        ("SP_UPDATE_PROXY", "应用代理变量"),
        ("HTTPS_PROXY", "环境变量"),
        ("https_proxy", "环境变量"),
        ("ALL_PROXY", "环境变量"),
        ("all_proxy", "环境变量"),
    ] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(NetProxy { spec: v.to_string(), from, insecure });
            }
        }
    }
    win_system_proxy().map(|spec| NetProxy { spec, from: "系统代理", insecure })
}

/// 由代理规格构造 curl 公共参数。认证由 curl 原生解析 spec 里的 user:pass@，
/// 注意 Windows 的 https=host:port 表示「该代理用于 HTTPS 流量」，代理本身
/// 仍是 HTTP 代理：裸 host:port 一律补 http://，补 https:// 会要求代理自身
/// 支持 TLS（Clash 等本地代理会握手失败）。
/// 不额外传 --proxy-user，避免密码里的特殊字符被二次处理。
/// 代理中转 CONNECT 握手更慢，仅代理场景追加 --connect-timeout。
fn proxy_args_from(p: &NetProxy) -> Vec<String> {
    let mut a = vec!["--proxy".to_string(), p.spec.clone()];
    if p.insecure {
        a.push("-k".to_string());
    }
    a.extend(["--connect-timeout".to_string(), "10".to_string()]);
    a
}

/// (curl 参数, 探测到的代理)。无代理时返回 (空, None)。
fn net_proxy_args_from(p: Option<NetProxy>) -> (Vec<String>, Option<NetProxy>) {
    match p {
        Some(p) => (proxy_args_from(&p), Some(p)),
        None => (Vec::new(), None),
    }
}

fn net_proxy_args() -> (Vec<String>, Option<NetProxy>) {
    net_proxy_args_from(detect_net_proxy())
}

/// 错误提示里的代理上下文（脱敏）
fn proxy_via(p: Option<&NetProxy>) -> String {
    p.map(|x| format!("（经代理 {} {}）", x.from, redact_proxy(&x.spec)))
        .unwrap_or_default()
}

// ---------------- curl 外调 ----------------

fn curl(args: &[&str]) -> Result<String, String> {
    let mut a: Vec<String> = vec![
        "-sSL".into(),
        "--max-time".into(),
        "15".into(),
        "-H".into(),
        "User-Agent: servicepilot".into(),
    ];
    let (pa, proxy) = net_proxy_args();
    a.extend(pa);
    a.extend(args.iter().map(|s| (*s).to_string()));
    let out = Command::new("curl")
        .args(&a)
        .creation_flags_hide()
        .output()
        .map_err(|e| format!("curl 执行失败: {e}（Windows 10+ 自带 curl.exe）"))?;
    if !out.status.success() {
        let raw = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let detail = proxy.as_ref().map(|p| redact_error_text(&raw, &p.spec)).unwrap_or(raw);
        let detail: String = detail.chars().take(400).collect();
        return Err(format!(
            "curl 退出码 {:?}{}{}",
            out.status.code(),
            proxy_via(proxy.as_ref()),
            if detail.is_empty() { String::new() } else { format!(": {detail}") }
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

/// Release JSON 解析结果
#[derive(Debug)]
pub struct LatestRelease {
    pub tag: String,
    pub notes: String,
    pub size: u64,
    /// 附件直链（official = GitHub 原链；代理 = 前缀拼接）
    pub download_url: String,
    /// 命中的更新源
    pub source: String,
    /// true=单文件 exe（下载后直接替换，无需解压）；false=zip（下载后解压取 exe）
    pub is_exe: bool,
}

/// auto 模式会话内缓存：check 与 prepare 两次 fetch 复用同一可用源，避免重复探测
static CHOSEN: OnceLock<String> = OnceLock::new();

/// 所有源共用：GET Releases API → 同一套 JSON 解析。代理源仅前缀不同。
fn fetch_by(src: &Source) -> Result<LatestRelease, String> {
    let url = format!("{}{}", src.prefix, REPO_API);
    let body = curl(&["-H", "Accept: application/vnd.github+json", &url])?;
    parse_release(&body, &src.label, &src.prefix)
}

/// Release JSON → 更新信息。附件优先级：单文件 exe > 旧 zip > 兜底 zip。
/// 单文件是合并版产物（ServicePilot.exe 含 CLI+GUI），下载后无需解压直接替换。
fn parse_release(body: &str, label: &str, prefix: &str) -> Result<LatestRelease, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("响应解析失败: {e}（返回内容前 80 字: {}）", body.chars().take(80).collect::<String>()))?;
    if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
        return Err(format!("GitHub API: {msg}"));
    }
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .filter(|t| parse_version(t).is_some())
        .ok_or_else(|| format!("响应缺少合法 tag_name（版本号解析失败）"))?
        .to_string();
    let notes = v.get("body").and_then(|b| b.as_str()).unwrap_or("").to_string();
    let assets = v.get("assets").and_then(|a| a.as_array()).ok_or("响应缺少 assets 列表")?;

    // 挑选附件：单文件 exe 优先（与打包脚本产物一致），兼容历史 zip
    let pick = |pred: &dyn Fn(&str) -> bool| -> Option<(String, u64)> {
        assets.iter().find(|a| {
            a.get("name").and_then(|n| n.as_str()).map(pred).unwrap_or(false)
        }).and_then(|a| {
            let url = a.get("browser_download_url")?.as_str()?.to_string();
            let size = a.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
            Some((url, size))
        })
    };
    let found = pick(&|n| n.eq_ignore_ascii_case("ServicePilot.exe"))
        .or_else(|| pick(&|n| n.starts_with("ServicePilot-") && n.ends_with("-windows-x64.zip")))
        .ok_or("最新 Release 未找到可替换的 ServicePilot.exe 或安装包 zip")?;
    let (mut url, size) = found;
    // 只有 .zip 结尾才需要解压；单文件 exe 下载后直接替换
    let is_exe = !url.to_ascii_lowercase().ends_with(".zip");
    // 代理源：附件原链是 github.com，补镜像前缀走同一条下载通道
    if !prefix.is_empty() && url.starts_with("https://github.com/") {
        url = format!("{prefix}{url}");
    }
    Ok(LatestRelease { tag, notes, size, download_url: url, source: label.into(), is_exe })
}

/// 取最新 Release。pref 指定具体源则只用该源（失败即报错不回退；custom 需已配置
/// 镜像前缀）；auto 并发探测全部源（自定义镜像已配置时排在最前——用户自选的通常
/// 最快）、取首个成功者，全部失败时汇总每个源的具体错误（脱敏）
pub fn fetch_latest(pref: &str, mirror: &str) -> Result<LatestRelease, String> {
    let pref = norm_source(pref);
    let mirror = norm_mirror(mirror);
    // 探测列表：custom 已配置时排最前，后接内置源
    let mut probe: Vec<Source> = Vec::new();
    if !mirror.is_empty() {
        probe.push(Source {
            id: SRC_CUSTOM.into(),
            label: format!("代理 {mirror}"),
            prefix: mirror.clone(),
        });
    }
    probe.extend(builtin_sources());

    if pref == SRC_CUSTOM && mirror.is_empty() {
        return Err("更新源为自定义镜像但未配置镜像地址，请在设置中填写（如 https://gh-proxy.com/）".into());
    }
    if pref != "auto" {
        let src = probe.iter().find(|s| s.id == pref).expect("pref 已归一，必在 probe 中");
        return fetch_by(src).map_err(|e| format!("更新源 {} 不可用: {e}", src.label));
    }
    if let Some(id) = CHOSEN.get() {
        if let Some(src) = probe.iter().find(|s| s.id == id.as_str()) {
            if let Ok(r) = fetch_by(src) {
                return Ok(r);
            }
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    for src in probe.iter() {
        let tx = tx.clone();
        let src = src.clone();
        std::thread::spawn(move || {
            // 成功与失败都发送：失败原因要汇总给用户，不能再被静默吞掉
            let r = fetch_by(&src).map_err(|e| format!("{}: {e}", src.label));
            let _ = tx.send(r);
        });
    }
    drop(tx);
    let mut errors: Vec<String> = Vec::new();
    for _ in 0..probe.len() {
        match rx.recv() {
            Ok(Ok(r)) => {
                let _ = CHOSEN.set(r.source.clone());
                return Ok(r);
            }
            Ok(Err(e)) => errors.push(e),
            Err(_) => break,
        }
    }
    let via = proxy_via(detect_net_proxy().as_ref());
    Err(format!(
        "全部更新源不可用{via}：\n{}",
        if errors.is_empty() { "（无可用网络出口）".into() } else { errors.join("\n") }
    ))
}

pub fn check(current: &str, pref: &str, mirror: &str) -> Result<UpdateInfo, String> {
    let rel = fetch_latest(pref, mirror)?;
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

/// 用户取消立即重启时写入的延后标记：即使关闭了「下次启动自动生效」设置，
/// 也保证这次暂存的更新在下次启动时生效
const DEFER_MARK: &str = "defer";

pub fn mark_deferred(stage: &Path) -> Result<(), String> {
    if staged_version(stage).is_none() {
        return Err("暂存目录中没有待生效的新版本".into());
    }
    std::fs::create_dir_all(stage).map_err(|e| e.to_string())?;
    std::fs::write(stage.join(DEFER_MARK), "1").map_err(|e| format!("写入延后标记失败: {e}"))
}

pub fn is_deferred(stage: &Path) -> bool {
    stage.join(DEFER_MARK).exists()
}

/// 预下载：下载安装包 → 解压 → 暂存新程序到 <data>/update/（不交换不重启）。
/// 成功返回新版本号并把进度置 ready，前端轮询到后提示用户重启替换。
pub fn prepare(stage: &Path, cur_ver: &str, pref: &str, mirror: &str) -> Result<String, String> {
    let r = prepare_inner(stage, cur_ver, pref, mirror);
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

fn prepare_inner(stage: &Path, cur_ver: &str, pref: &str, mirror: &str) -> Result<String, String> {
    let rel = fetch_latest(pref, mirror)?;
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
    // 新一轮下载对应新的版本：旧的延后标记随之失效
    let _ = std::fs::remove_file(stage.join(DEFER_MARK));
    set_progress("download", 0, rel.size);
    set_source(&rel.source);
    let zip = stage.join("update.zip");
    let zip_p = zip.to_string_lossy().to_string();
    // 下载：curl 后台进程 + 每 300ms 轮询目标文件体积上报进度
    //（curl --max-time 兜底超时；总大小来自 Release 附件元数据，代理源可能拿不到）
    let (pa, proxy) = net_proxy_args();
    let mut dargs: Vec<String> = vec![
        "-sSL".into(),
        "--fail".into(),
        "--max-time".into(),
        "600".into(),
        "-H".into(),
        "User-Agent: servicepilot".into(),
    ];
    dargs.extend(pa);
    dargs.push("-o".into());
    dargs.push(zip_p.clone());
    dargs.push(rel.download_url.clone());
    // stdin/stdout 必须显式置 null：本程序是 GUI 子系统进程（无控制台标准句柄），
    // 留空走「继承父句柄」时，实例若由自重启/计划任务/远程控制等途径拉起，
    // GetStdHandle 会拿到陈旧句柄，CreateProcess 直接报「句柄无效 (os error 6)」
    let mut child = Command::new("curl")
        .args(&dargs)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .creation_flags_hide()
        .stderr(std::process::Stdio::piped()) // 失败时带上 curl 的错误说明（脱敏）
        .spawn()
        .map_err(|e| format!("curl 执行失败: {e}（Windows 10+ 自带 curl.exe）"))?;
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let downloaded = std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
        set_progress("download", downloaded, rel.size);
        match child.try_wait() {
            Ok(Some(st)) => {
                if !st.success() {
                    use std::io::Read as _;
                    let mut raw = String::new();
                    if let Some(e) = child.stderr.as_mut() {
                        let _ = e.read_to_string(&mut raw);
                    }
                    let detail = proxy
                        .as_ref()
                        .map(|p| redact_error_text(&raw, &p.spec))
                        .unwrap_or(raw);
                    let detail: String = detail.trim().chars().take(400).collect();
                    return Err(format!(
                        "下载失败（curl 退出码 {:?}）{}{}",
                        st.code(),
                        proxy_via(proxy.as_ref()),
                        if detail.is_empty() { String::new() } else { format!(": {detail}") }
                    ));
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
    // 合并版单文件 exe：下载物即新程序，直接暂存，无需解压
    if rel.is_exe {
        std::fs::copy(&zip, stage.join("ServicePilot.exe"))
            .map_err(|e| format!("暂存新程序失败: {e}"))?;
        std::fs::write(stage.join("version.txt"), &rel.tag)
            .map_err(|e| format!("写入版本标记失败: {e}"))?;
        let _ = std::fs::remove_file(&zip);
        return Ok(rel.tag.trim_start_matches('v').to_string());
    }
    // 旧版 zip：PowerShell 解压（Win10+ 自带；-LiteralPath 防路径特殊字符）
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
    fn defer_marker_roundtrip() {
        let stage = std::env::temp_dir().join(format!("sp-upd-defer-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&stage);
        // 无暂存版本时不能写延后标记
        assert!(mark_deferred(&stage).is_err());
        assert!(!is_deferred(&stage));
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("version.txt"), "v1.2.3").unwrap();
        assert!(!is_deferred(&stage));
        mark_deferred(&stage).unwrap();
        assert!(is_deferred(&stage), "取消重启后应写入延后标记");
        assert_eq!(staged_version(&stage).as_deref(), Some("1.2.3"), "标记不能覆盖暂存版本号");
        let _ = std::fs::remove_dir_all(&stage);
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
        assert_eq!(norm_source("custom"), "custom");
        assert_eq!(norm_source("nope"), "auto", "非法值回 auto");
        assert_eq!(norm_source("ghproxy.net"), "auto", "失效源已移除 → 回退 auto");
        assert_eq!(norm_source(""), "auto");
    }

    #[test]
    fn mirror_normalize() {
        assert_eq!(norm_mirror(""), "");
        assert_eq!(norm_mirror("   "), "");
        assert_eq!(norm_mirror("gh-proxy.com"), "https://gh-proxy.com/");
        assert_eq!(norm_mirror(" https://gh-proxy.com "), "https://gh-proxy.com/");
        assert_eq!(norm_mirror("\"https://my.mirror/gh/\""), "https://my.mirror/gh/");
        assert_eq!(norm_mirror("http://127.0.0.1:8080"), "http://127.0.0.1:8080/", "内网自部署可用 http");
    }

    /// custom 源未配置镜像时给出明确指引，而不是静默失败
    #[test]
    fn custom_source_requires_mirror() {
        let err = fetch_latest("custom", "").unwrap_err();
        assert!(err.contains("未配置镜像地址"), "实际错误: {err}");
    }

    #[test]
    fn proxy_server_parsed() {
        assert_eq!(parse_proxy_server("127.0.0.1:7890"), Some("http://127.0.0.1:7890".into()));
        assert_eq!(parse_proxy_server(" http://127.0.0.1:7890 "), Some("http://127.0.0.1:7890".into()));
        // 分协议写法：https 优先（更新请求全是 https）
        assert_eq!(
            parse_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891"),
            Some("http://127.0.0.1:7891".into())
        );
        // https= 只表示「用于 https 流量的代理」，代理自身仍是 HTTP：补 http://
        assert_eq!(
            parse_proxy_server("https=proxy.local:443;http=proxy.local:80"),
            Some("http://proxy.local:443".into())
        );
        assert_eq!(
            parse_proxy_server("ftp=1.2.3.4:21;http=5.6.7.8:80"),
            Some("http://5.6.7.8:80".into())
        );
        assert_eq!(parse_proxy_server("   "), None);
        assert_eq!(parse_proxy_server(""), None);
    }

    #[test]
    fn proxy_credentials_redacted() {
        assert_eq!(redact_proxy("http://user:pass@host:8080"), "http://***@host:8080");
        assert_eq!(redact_proxy("socks5://host:1080"), "socks5://host:1080");
        assert_eq!(
            redact_error_text("connect to user:pass@host failed", "http://user:pass@host:8080"),
            "connect to ***@host failed"
        );
    }

    #[test]
    fn proxy_args_only_when_configured() {
        let p = NetProxy { spec: "http://u:p@h:8080".into(), from: "环境变量", insecure: false };
        let args = proxy_args_from(&p);
        let got: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        assert_eq!(got, vec!["--proxy", "http://u:p@h:8080", "--connect-timeout", "10"]);
        let p2 = NetProxy { spec: "http://h:8080".into(), from: "系统代理", insecure: true };
        assert!(proxy_args_from(&p2).contains(&"-k".to_string()), "MITM 自签证书场景才允许跳过校验");
        // 错误上下文必须脱敏
        let via = proxy_via(Some(&p));
        assert!(via.contains("***"), "代理凭据不能进错误提示: {via}");
        assert!(!via.contains("u:p"), "代理凭据不能进错误提示: {via}");
    }

    #[test]
    fn proxy_detection_and_no_proxy_no_args() {
        // 应用专属变量优先级最高
        std::env::set_var("SP_UPDATE_PROXY", "http://env-proxy.test:8080");
        let (args, proxy) = net_proxy_args();
        assert!(args.contains(&"http://env-proxy.test:8080".to_string()));
        assert_eq!(proxy.map(|p| p.from), Some("应用代理变量"));
        std::env::remove_var("SP_UPDATE_PROXY");
        // 无代理 ⇒ 零参数，保持原有直连行为（纯函数验证，不触碰注册表）
        let (args, proxy) = net_proxy_args_from(None);
        assert!(args.is_empty(), "无代理时不得追加任何 curl 参数");
        assert!(proxy.is_none(), "无代理时不得探测到代理");
    }

    /// 手动诊断各源真实错误（不进常规测试）：
    /// cargo test --manifest-path src-tauri/Cargo.toml updater::tests::diag_sources -- --ignored --nocapture
    #[test]
    #[ignore]
    fn diag_sources() {
        eprintln!("=== 探测到的代理: {:?}", detect_net_proxy());
        eprintln!("=== curl 参数: {:?}", net_proxy_args().0);
        for src in builtin_sources().iter() {
            match fetch_by(src) {
                Ok(r) => eprintln!("{} OK: tag={} size={} exe={} url={}", src.label, r.tag, r.size, r.is_exe, r.download_url),
                Err(e) => eprintln!("{} ERR: {e}", src.label),
            }
        }
        eprintln!("=== fetch_latest(auto): {:?}", fetch_latest("auto", "").map(|r| (r.tag, r.source, r.is_exe)));
        eprintln!("=== check('1.0.17','auto'): {:?}", check("1.0.17", "auto", "").map(|i| (i.latest, i.has_update, i.source)));
    }
}
