//! 项目级反向代理引擎：监听器绑定端口，最长前缀匹配转发 + 兜底直通原站，
//! 请求历史环形记录并节流落盘 proxy_history.json。P1 仅 http 监听，https 监听放 P2。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::{combinators::BoxBody, BodyExt, Full, Limited, LengthLimitError};
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderValue, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ORIGIN};
use hyper::{HeaderMap, Request, Response, StatusCode};
use hyper_tls::HttpsConnector;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::sync::Once;
use tokio::io::AsyncRead;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio_rustls::{TlsAcceptor, rustls};

/// 响应体统一别名：body 错误用 boxed trait object（hyper 1.13 不再公开 Error 构造器，
/// 本地文件流的 io 错误无法转成 hyper::Error；body 错误只需满足 Into<Box<dyn Error>>）
type BodyErr = Box<dyn std::error::Error + Send + Sync>;
type RespBody = BoxBody<Bytes, BodyErr>;

/// 回环护栏头：转发时注入实例 id，收到同 id 请求立即拒绝（防 hosts 误配死循环）
const HOP_HEADER: &str = "x-sp-proxy-hop";
/// 历史条目总上限（跨监听器环形，落盘同上限）
const MAX_HISTORY: usize = 1000;
const MAX_BODY: usize = 64 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);

// ---------------- 配置模型（挂 Project.proxy_listeners，serde default 向后兼容） ----------------

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ProxyRule {
    /// 匹配路径（须以 / 开头，按路径段匹配：/vmock 不命中 /vmock123）
    pub prefix: String,
    /// 规则类型："proxy"（默认，空串兼容旧配置）= 转发上游；"file" = 本地文件下载
    #[serde(default)]
    pub kind: String,
    /// kind=proxy：上游目标，如 https://localhost:8080（可带基础路径）
    #[serde(default)]
    pub target: String,
    /// kind=file：本地文件绝对路径
    #[serde(default)]
    pub file_path: String,
    /// kind=file：下载文件名（空 = 取文件真实名；非 ASCII 自动走 filename* UTF-8）
    #[serde(default)]
    pub download_name: String,
    /// 匹配模式："prefix"（默认，空串兼容旧配置）= 前缀匹配，最长优先；"exact" = 精确匹配完整路径
    #[serde(default)]
    pub match_type: String,
    /// 命中后剥离前缀（/vmock/test → /test）——仅转发规则有意义
    #[serde(default = "default_true")]
    pub strip_prefix: bool,
    /// 非空时前缀替换为该值（/vmock/test → /api/test），优先于 strip_prefix
    #[serde(default)]
    pub rewrite_prefix: String,
}

fn default_true() -> bool {
    true
}

/// 未命中任何规则时的兜底动作
#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ProxyFallback {
    /// passthrough = 原样转发到 target；reject404 = 直接 404
    pub mode: String,
    /// 原站真实地址（passthrough 时必填；伪装模式下必须写真实 IP，否则回环）
    #[serde(default)]
    pub target: String,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ProxyListener {
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    pub listen_port: u16,
    #[serde(default = "default_listen_host")]
    pub listen_host: String,
    /// 伪装域名（可选）：用于 https 证书签发（P2）与回环校验提示
    #[serde(default)]
    pub domain_hint: String,
    #[serde(default)]
    pub rules: Vec<ProxyRule>,
    #[serde(default)]
    pub fallback: ProxyFallback,
    /// 上游 https 自签证书时跳过校验（仅开发场景，默认关）
    #[serde(default)]
    pub allow_invalid_upstream_cert: bool,
    /// 强制附加/覆盖 CORS 头（默认透传上游）
    #[serde(default)]
    pub force_cors: bool,
    /// TLS 模式：off = http 监听；auto = 自签 CA 自动签发；custom = 用户证书
    #[serde(default)]
    pub tls_mode: String,
    /// custom 模式：PEM 证书链路径
    #[serde(default)]
    pub tls_cert: String,
    /// custom 模式：PEM 私钥路径
    #[serde(default)]
    pub tls_key: String,
    #[serde(default)]
    pub remark: String,
}

fn default_listen_host() -> String {
    "127.0.0.1".into()
}

/// 保存前校验：字段合法性 + 兜底目标回环检测（本机地址 + 端口自指）
pub fn validate_listener(l: &ProxyListener) -> Result<(), String> {
    if l.id.is_empty() {
        return Err("监听器 id 不能为空".into());
    }
    if l.listen_port == 0 {
        return Err("监听端口不能为 0".into());
    }
    if !l.listen_host.trim().is_empty()
        && format!("{}:0", l.listen_host).to_socket_addrs().is_err()
    {
        return Err(format!("监听地址非法: {}", l.listen_host));
    }
    let mut seen_rules: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    for r in &l.rules {
        if !r.prefix.starts_with('/') {
            return Err(format!("匹配前缀必须以 / 开头: \"{}\"", r.prefix));
        }
        let mt = match r.match_type.as_str() {
            "" | "prefix" => "prefix",
            "exact" => "exact",
            other => return Err(format!("未知匹配模式: \"{other}\"")),
        };
        if !seen_rules.insert((r.prefix.clone(), mt.to_string())) {
            return Err(format!("规则重复：{} 模式下的 \"{}\" 已存在", if mt == "exact" { "精确" } else { "前缀" }, r.prefix));
        }
        if !r.rewrite_prefix.trim().is_empty() && !r.rewrite_prefix.trim().starts_with('/') {
            return Err(format!("规则 {} 的改写前缀必须以 / 开头: \"{}\"", r.prefix, r.rewrite_prefix));
        }
        if r.kind == "file" {
            let p = r.file_path.trim();
            if p.is_empty() {
                return Err(format!("规则 {} 为文件规则，必须填写本地文件路径", r.prefix));
            }
            if !std::path::Path::new(p).is_file() {
                return Err(format!("本地文件不存在: {p}"));
            }
        } else if r.kind == "proxy" || r.kind.is_empty() {
            let (host, port) = check_target(&r.target)?;
            check_self_port(host, port, l.listen_port, &r.target)?;
        } else {
            return Err(format!("未知规则类型: \"{}\"", r.kind));
        }
    }
    if l.fallback.mode == "passthrough" {
        if l.fallback.target.trim().is_empty() {
            return Err("兜底模式为直通原站时，必须填写原站真实地址".into());
        }
        let (host, port) = check_target(&l.fallback.target)?;
        // 回环检测：兜底目标解析到本机且端口等于监听端口 → 保存后必然死循环
        check_self_port(host, port, l.listen_port, &l.fallback.target)?;
        if !l.domain_hint.trim().is_empty()
            && l.fallback.target.contains(&l.domain_hint.trim().to_string())
        {
            return Err(format!(
                "兜底目标包含伪装域名 \"{}\"（hosts 已指向本机），将造成代理回环；请改填真实 IP",
                l.domain_hint.trim()
            ));
        }
    } else if l.fallback.mode != "reject404" {
        return Err(format!("未知兜底模式: \"{}\"", l.fallback.mode));
    }
    match l.tls_mode.as_str() {
        "off" | "" | "auto" => {}
        "custom" => {
            for (label, p) in [("证书", &l.tls_cert), ("私钥", &l.tls_key)] {
                if p.trim().is_empty() {
                    return Err(format!("自定义证书模式必须填写{label}文件路径"));
                }
                if !std::path::Path::new(p.trim()).is_file() {
                    return Err(format!("{label}文件不存在: {}", p.trim()));
                }
            }
        }
        other => return Err(format!("未知 TLS 模式: \"{other}\"")),
    }
    Ok(())
}

/// 校验目标 URL，返回 (host, port)
fn check_target(target: &str) -> Result<(String, u16), String> {
    let uri: hyper::Uri = target
        .trim()
        .parse()
        .map_err(|_| format!("目标地址格式非法: \"{}\"", target))?;
    let scheme = uri.scheme_str().unwrap_or("");
    if scheme != "http" && scheme != "https" {
        return Err(format!("目标地址必须以 http:// 或 https:// 开头: \"{}\"", target));
    }
    let host = uri.host().unwrap_or("").to_string();
    if host.is_empty() {
        return Err(format!("目标地址缺少主机名: \"{}\"", target));
    }
    let port = uri.port_u16().unwrap_or(if scheme == "https" { 443 } else { 80 });
    Ok((host, port))
}

/// 目标解析到本机且端口等于监听端口时必然回环，保存前直接拒绝
fn check_self_port(host: String, port: u16, self_port: u16, target: &str) -> Result<(), String> {
    if port != self_port {
        return Ok(());
    }
    if let Ok(addrs) = format!("{host}:{port}").to_socket_addrs() {
        if addrs.into_iter().any(|a| a.ip().is_loopback()) {
            return Err(format!(
                "目标 {target} 解析到本机且端口与监听端口 {self_port} 相同，将造成代理回环；请填写上游真实地址"
            ));
        }
    }
    Ok(())
}

// ---------------- 请求历史 ----------------

#[derive(Serialize, Deserialize, Clone)]
pub struct HistoryEntry {
    /// RFC3339 时间
    pub ts: String,
    pub proj: String,
    pub listener_id: String,
    pub port: u16,
    pub method: String,
    /// 含查询串的完整路径
    pub path: String,
    /// HTTP 状态码；0 = 传输失败（502 兜底）
    pub status: u16,
    pub ms: u64,
    /// 命中来源：前缀 "…" | "fallback" | "404" | "502" | "loop"
    pub hit: String,
    pub upstream: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Serialize, Deserialize, Default)]
struct HistoryFile {
    entries: Vec<HistoryEntry>,
}

// ---------------- 引擎 ----------------

#[derive(Clone, Serialize)]
pub struct ListenerStatus {
    pub running: bool,
    #[serde(rename = "error")]
    pub error: String,
}

struct Shared {
    statuses: Mutex<HashMap<String, ListenerStatus>>,
    history: Mutex<VecDeque<HistoryEntry>>,
    dirty: AtomicBool,
    history_path: PathBuf,
    data_dir: PathBuf,
    instance_id: String,
}

enum Msg {
    /// 全量期望快照（跨项目所有已配置监听器），控制循环据此增删改任务
    Apply(Vec<(String, ProxyListener)>),
}

pub struct ProxyEngine {
    rt: tokio::runtime::Runtime,
    tx: tokio::sync::mpsc::UnboundedSender<Msg>,
    shared: Arc<Shared>,
}

impl ProxyEngine {
    /// 启动引擎（独立 tokio 运行时线程 + 控制循环 + 历史落盘循环），
    /// 启动后立即应用初始快照
    pub fn start(data_dir: &std::path::Path, snapshot: Vec<(String, ProxyListener)>) -> ProxyEngine {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("代理引擎 tokio 运行时创建失败");
        let history_path = data_dir.join("proxy_history.json");
        let instance_id = format!("sp-{}", std::process::id());
        let shared = Arc::new(Shared {
            statuses: Mutex::new(HashMap::new()),
            history: Mutex::new(load_history(&history_path)),
            dirty: AtomicBool::new(false),
            history_path,
            data_dir: data_dir.to_path_buf(),
            instance_id,
        });
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        rt.spawn(control_loop(rx, shared.clone()));
        rt.spawn(flush_loop(shared.clone()));
        let engine = ProxyEngine { rt, tx, shared };
        engine.apply(snapshot);
        engine
    }

    /// 全量对齐引擎与期望配置（保存/删除/启停/项目删除后调用）；
    /// 快照为空（如无任何监听器）也必须调用以清理残留任务
    pub fn apply(&self, snapshot: Vec<(String, ProxyListener)>) {
        let _ = self.tx.send(Msg::Apply(snapshot));
    }

    pub fn statuses(&self) -> HashMap<String, ListenerStatus> {
        self.shared.statuses.lock().unwrap().clone()
    }

    pub fn history(&self, proj: &str, limit: usize) -> Vec<HistoryEntry> {
        let h = self.shared.history.lock().unwrap();
        h.iter().rev().filter(|e| e.proj == proj).take(limit).cloned().collect()
    }

    pub fn history_clear(&self, proj: &str) {
        let mut h = self.shared.history.lock().unwrap();
        h.retain(|e| e.proj != proj);
        self.shared.dirty.store(true, Ordering::Relaxed);
    }

    /// 上游可达性探测：GET 目标（超时 5s），返回 (状态码, 耗时 ms)
    pub fn test_connect(&self, target: &str, allow_invalid: bool) -> Result<(u16, u64), String> {
        let (_, _) = check_target(target)?;
        self.rt.block_on(async move {
            let client = build_client(allow_invalid)?;
            let start = Instant::now();
            let resp = tokio::time::timeout(CONNECT_TIMEOUT, client.get(target.parse::<hyper::Uri>().map_err(|e| e.to_string())?))
                .await
                .map_err(|_| "连接超时（5 秒）".to_string())?
                .map_err(|e| format!("连接失败: {e}"))?;
            Ok((resp.status().as_u16(), start.elapsed().as_millis() as u64))
        })
    }

    /// 请求重放：向本机监听端口按原路径重发 GET（重新走一遍匹配规则），返回 (状态码, ms)。
    /// 重放请求会经监听器转发并照常计入历史
    pub fn replay(&self, port: u16, path: &str) -> Result<(u16, u64), String> {
        self.rt.block_on(async move {
            let client = build_client(false)?;
            let path: String = path.chars().take(2048).collect();
            let uri: hyper::Uri = format!("http://127.0.0.1:{port}{path}")
                .parse()
                .map_err(|e| format!("重放路径非法: {e}"))?;
            let start = Instant::now();
            let resp = tokio::time::timeout(Duration::from_secs(30), client.get(uri))
                .await
                .map_err(|_| "重放超时（30 秒）".to_string())?
                .map_err(|e| format!("重放失败: {e}"))?;
            Ok((resp.status().as_u16(), start.elapsed().as_millis() as u64))
        })
    }
}

fn load_history(path: &PathBuf) -> VecDeque<HistoryEntry> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<HistoryFile>(&t).ok())
        .map(|f| f.entries.into_iter().collect())
        .unwrap_or_default()
}

/// 控制循环：接收 Apply/Status 消息，维护监听任务生命周期。
/// 任务配置用序列化串比对，未变化的监听器不重启（不闪断端口）
async fn control_loop(mut rx: tokio::sync::mpsc::UnboundedReceiver<Msg>, shared: Arc<Shared>) {
    let mut running: HashMap<String, (String, tokio::task::AbortHandle)> = HashMap::new();
    while let Some(msg) = rx.recv().await {
        match msg {
            Msg::Apply(snapshot) => {
                let mut want: HashMap<String, (String, ProxyListener)> = HashMap::new();
                for (proj, l) in snapshot {
                    want.insert(l.id.clone(), (proj, l));
                }
                // 停掉不在期望集或被禁用的任务
                let ids: Vec<String> = running.keys().cloned().collect();
                for id in ids {
                    let enabled = want.get(&id).map(|(_, l)| l.enabled).unwrap_or(false);
                    if !enabled {
                        if let Some((_, h)) = running.remove(&id) {
                            h.abort();
                        }
                        set_status(&shared, &id, false, String::new());
                    }
                }
                // 启动新增或配置变更的任务
                for (id, (proj, l)) in want {
                    if !l.enabled {
                        continue;
                    }
                    let cfg_key = serde_json::to_string(&l).unwrap_or_default();
                    if let Some((old_key, h)) = running.get(&id) {
                        if *old_key == cfg_key && !h.is_finished() {
                            continue;
                        }
                        h.abort();
                        running.remove(&id);
                    }
                    let (id2, proj2, l2, shared3) =
                        (id.clone(), proj.clone(), l.clone(), shared.clone());
                    let handle = tokio::spawn(async move {
                        run_listener(id2, proj2, l2, shared3).await;
                    });
                    running.insert(id.clone(), (cfg_key, handle.abort_handle()));
                    // 立即置 running（绑定失败会由 run_listener 内直接改状态）
                    set_status(&shared, &id, true, String::new());
                }
            }
        }
    }
}

fn set_status(shared: &Shared, id: &str, running: bool, error: String) {
    shared
        .statuses
        .lock()
        .unwrap()
        .insert(id.to_string(), ListenerStatus { running, error });
}

/// 单监听器任务：绑定端口 → accept 循环，每个连接交给 hyper http1 处理
async fn run_listener(id: String, proj: String, l: ProxyListener, shared: Arc<Shared>) {
    let client = match build_client(l.allow_invalid_upstream_cert) {
        Ok(c) => c,
        Err(e) => {
            set_status(&shared, &id, false, e);
            return;
        }
    };
    // 服务端 TLS：auto=自签 CA 签发（P2），custom=用户证书
    let acceptor: Option<TlsAcceptor> = match l.tls_mode.as_str() {
        "auto" => match build_auto_acceptor(&shared.data_dir, &l) {
            Ok(a) => Some(a),
            Err(e) => {
                set_status(&shared, &id, false, format!("TLS 初始化失败: {e}"));
                return;
            }
        },
        "custom" => match build_custom_acceptor(&l.tls_cert, &l.tls_key) {
            Ok(a) => Some(a),
            Err(e) => {
                set_status(&shared, &id, false, format!("TLS 初始化失败: {e}"));
                return;
            }
        },
        _ => None,
    };
    let host = if l.listen_host.trim().is_empty() { "127.0.0.1" } else { l.listen_host.trim() };
    let addr = format!("{}:{}", host, l.listen_port);
    let addr: std::net::SocketAddr = match addr.parse() {
        Ok(a) => a,
        Err(_) => {
            set_status(&shared, &id, false, format!("监听地址非法: {addr}"));
            return;
        }
    };
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            set_status(&shared, &id, false, format!("端口 {} 绑定失败: {}（被占用时请换端口或先停掉占用进程）", l.listen_port, e));
            return;
        }
    };
    loop {
        let Ok((stream, remote)) = listener.accept().await else {
            set_status(&shared, &id, false, "accept 失败，监听已退出".into());
            return;
        };
        let ctx = ConnCtx {
            listener: l.clone(),
            proj: proj.clone(),
            client: client.clone(),
            shared: shared.clone(),
            remote,
        };
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req| forward(req, ctx.clone()));
            let mut builder = hyper::server::conn::http1::Builder::new();
            builder.keep_alive(true);
            // TLS 监听先终结握手（握手失败多为端口探测，静默丢弃）
            let _ = match acceptor {
                Some(acc) => match acc.accept(stream).await {
                    Ok(tls) => builder.serve_connection(TokioIo::new(tls), svc).with_upgrades().await,
                    Err(_) => return,
                },
                None => builder.serve_connection(TokioIo::new(stream), svc).with_upgrades().await,
            };
        });
    }
}

/// 每连接上下文（client 克隆廉价：内部连接池共享）
#[derive(Clone)]
struct ConnCtx {
    listener: ProxyListener,
    proj: String,
    client: Client<HttpsConnector<HttpConnector>, RespBody>,
    shared: Arc<Shared>,
    remote: std::net::SocketAddr,
}

fn build_client(allow_invalid: bool) -> Result<Client<HttpsConnector<HttpConnector>, RespBody>, String> {
    let mut http = HttpConnector::new();
    http.set_connect_timeout(Some(CONNECT_TIMEOUT));
    http.set_nodelay(true);
    // 上游可能为 https，关闭连接器 http-only 强制
    http.enforce_http(false);
    let mut tls = native_tls::TlsConnector::builder();
    if allow_invalid {
        tls.danger_accept_invalid_certs(true);
    }
    let tls = tls.build().map_err(|e| format!("TLS 初始化失败: {e}"))?;
    let https = HttpsConnector::from((http, tokio_native_tls::TlsConnector::from(tls)));
    Ok(Client::builder(TokioExecutor::new())
        .pool_idle_timeout(Duration::from_secs(30))
        .build::<_, RespBody>(https))
}

/// 路径段感知的前缀匹配：/vmock 不命中 /vmock123，命中 /vmock 与 /vmock/…
fn path_matches(path: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return true;
    }
    if !path.starts_with(prefix) {
        return false;
    }
    let rest = &path[prefix.len()..];
    rest.is_empty() || rest.starts_with('/') || prefix.ends_with('/')
}

/// 规则匹配：exact = 精确匹配完整路径（/a/b 与 /a/b/ 等价）；prefix = 走前缀段匹配
fn rule_matches(path: &str, r: &ProxyRule) -> bool {
    if r.match_type == "exact" {
        let base = r.prefix.trim_end_matches('/');
        return path == r.prefix || (path == format!("{base}/") && !base.is_empty());
    }
    path_matches(path, &r.prefix)
}

/// 常见扩展名 → Content-Type（未识别一律 application/octet-stream）
fn guess_mime(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "exe" | "dll" | "sys" => "application/vnd.microsoft.portable-executable",
        "msi" => "application/x-msi",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "gz" | "tgz" => "application/gzip",
        "tar" => "application/x-tar",
        "apk" => "application/vnd.android.package-archive",
        "dmg" => "application/x-apple-diskimage",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "xml" => "text/xml",
        "txt" | "log" | "md" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// Content-Disposition：ASCII 回退名 + filename* UTF-8 百分号编码（支持中文文件名）
fn content_disposition(name: &str) -> String {
    let fallback: String = name.chars().map(|c| if c.is_ascii_graphic() { c } else { '_' }).collect();
    let mut encoded = String::with_capacity(name.len() * 3);
    for b in name.bytes() {
        if b.is_ascii_graphic() && b != b'"' && b != b'\\' && b != b'%' {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

/// 本地文件流式响应体：在 poll_read 上直接分块读文件，大文件不全量进内存
struct FileBody {
    file: tokio::fs::File,
}

impl hyper::body::Body for FileBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        let mut buf = vec![0u8; 64 * 1024];
        let mut rb = tokio::io::ReadBuf::new(&mut buf);
        match std::pin::Pin::new(&mut this.file).poll_read(cx, &mut rb) {
            std::task::Poll::Ready(Ok(())) => {
                let n = rb.filled().len();
                if n == 0 {
                    std::task::Poll::Ready(None)
                } else {
                    std::task::Poll::Ready(Some(Ok(hyper::body::Frame::data(Bytes::copy_from_slice(rb.filled())))))
                }
            }
            std::task::Poll::Ready(Err(e)) => std::task::Poll::Ready(Some(Err(e))),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

/// 文件规则响应：流式回写本地文件，正确的 Content-Type / Content-Length /
/// Content-Disposition（attachment + UTF-8 文件名）。仅允许 GET/HEAD。
/// 文件不存在或打不开 → 404；元数据读取失败 → 500。
async fn serve_local_file(
    ctx: &ConnCtx,
    method: hyper::Method,
    full_path: &str,
    r: &ProxyRule,
    start: &Instant,
) -> Result<Response<RespBody>, hyper::Error> {
    let label = format!("file {}", r.prefix);
    if method != hyper::Method::GET && method != hyper::Method::HEAD {
        record(ctx, method.as_str(), full_path, 405, start, &label, "", "文件规则仅支持 GET/HEAD");
        return Ok(local_response(StatusCode::METHOD_NOT_ALLOWED, "ServicePilot: 文件规则仅支持 GET/HEAD 请求"));
    }
    let p = r.file_path.trim();
    let file = match tokio::fs::File::open(p).await {
        Ok(f) => f,
        Err(e) => {
            let msg = if e.kind() == std::io::ErrorKind::NotFound { "文件不存在" } else { "文件打开失败" };
            record(ctx, method.as_str(), full_path, 404, start, &label, p, &format!("{msg}: {e}"));
            return Ok(local_response(
                StatusCode::NOT_FOUND,
                format!("ServicePilot: {msg}\n{p}\n{e}").as_str(),
            ));
        }
    };
    let meta = match file.metadata().await {
        Ok(m) => m,
        Err(e) => {
            record(ctx, method.as_str(), full_path, 500, start, &label, p, &format!("文件元数据读取失败: {e}"));
            return Ok(local_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("ServicePilot: 文件元数据读取失败\n{p}\n{e}").as_str(),
            ));
        }
    };
    let size = meta.len();
    let name = if r.download_name.trim().is_empty() {
        std::path::Path::new(p)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "download.bin".into())
    } else {
        r.download_name.trim().to_string()
    };
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header("content-type", guess_mime(p))
        .header("content-disposition", content_disposition(&name))
        .header("content-length", size.to_string())
        .header("accept-ranges", "none")
        .body(if method == hyper::Method::HEAD {
            Full::new(Bytes::new()).map_err(|e| match e {}).boxed()
        } else {
            FileBody { file }.map_err(|e| Box::new(e) as BodyErr).boxed()
        })
        .unwrap();
    record(ctx, method.as_str(), full_path, 200, start, &label, p, "");
    Ok(resp)
}

/// 前缀重写：rewrite_prefix 非空 → 前缀替换；否则 strip_prefix → 剥离。
/// 剥离后统一补齐前导 /（前缀以 / 结尾或 prefix="/" 时余下部分不带斜杠）
fn rewritten_path(path: &str, r: &ProxyRule) -> String {
    let rest = path.strip_prefix(r.prefix.as_str()).unwrap_or(path);
    let rest = if rest.is_empty() {
        "/".to_string()
    } else if rest.starts_with('/') {
        rest.to_string()
    } else {
        format!("/{rest}")
    };
    if !r.rewrite_prefix.trim().is_empty() {
        return format!("{}{}", r.rewrite_prefix.trim().trim_end_matches('/'), rest);
    }
    if r.strip_prefix { rest } else { path.to_string() }
}

/// 目标地址（可带基础路径）+ 转发路径拼上游 URL
fn build_url(target: &str, path: &str, query: Option<&str>) -> String {
    let uri: hyper::Uri = target.trim().parse().unwrap_or_default();
    let auth = uri.authority().map(|a| a.as_str()).unwrap_or("");
    let scheme = uri.scheme_str().unwrap_or("http");
    let base = uri.path().trim_end_matches('/');
    let q = query.map(|s| format!("?{s}")).unwrap_or_default();
    format!("{scheme}://{auth}{base}{path}{q}")
}

/// hop-by-hop 头：逐跳语义，转发时必须剥离（Connection 列出的附加头一并剥离）
const HOP_HEADERS: &[&str] = &[
    "connection", "keep-alive", "proxy-authenticate", "proxy-authorization",
    "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade",
];

fn connection_tokens(headers: &HeaderMap<HeaderValue>) -> Vec<String> {
    headers
        .get("connection")
        .map(|v| v.to_str().unwrap_or("").split(',').map(|s| s.trim().to_ascii_lowercase()).collect())
        .unwrap_or_default()
}

fn filter_request_headers(headers: &HeaderMap<HeaderValue>) -> HeaderMap<HeaderValue> {
    let conn = connection_tokens(headers);
    headers
        .iter()
        .filter(|(k, _)| {
            let n = k.as_str();
            !HOP_HEADERS.contains(&n) && !conn.contains(&n.to_ascii_lowercase()) && n != "host"
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn filter_response_headers(headers: &mut HeaderMap<HeaderValue>, force_cors: bool) {
    let conn = connection_tokens(headers);
    let names: Vec<hyper::header::HeaderName> = headers
        .keys()
        .filter(|k| {
            let n = k.as_str();
            HOP_HEADERS.contains(&n) || conn.contains(&n.to_ascii_lowercase())
        })
        .cloned()
        .collect();
    for n in names {
        headers.remove(&n);
    }
    if force_cors {
        headers.remove("access-control-allow-origin");
        headers.remove("access-control-allow-headers");
        headers.remove("access-control-allow-methods");
    }
}

fn local_response(status: StatusCode, text: &str) -> Response<RespBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(text.to_string())).map_err(|e| match e {}).boxed())
        .unwrap()
}

/// 核心转发：最长前缀匹配 → 兜底 → 上游请求 → 响应回写 + 历史记录；
/// WebSocket 等升级请求走 101 双向隧道（P3）
async fn forward(mut req: Request<Incoming>, ctx: ConnCtx) -> Result<Response<RespBody>, hyper::Error> {
    let start = Instant::now();
    let l = &ctx.listener;
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|s| s.to_string());
    let full_path = match &query {
        Some(q) => format!("{path}?{q}"),
        None => path.clone(),
    };

    // 回环护栏：自身实例注入的标记头被再次收到 → hosts 配错导致的回环
    if req.headers().get(HOP_HEADER).map(|v| v.as_bytes() == ctx.shared.instance_id.as_bytes()).unwrap_or(false) {
        record(&ctx, method.as_str(), &full_path, 502, &start, "loop", "", "检测到代理回环");
        return Ok(local_response(StatusCode::BAD_GATEWAY, "ServicePilot: 检测到代理回环（请检查兜底目标是否填了伪装域名/本机地址）"));
    }

    // 最长前缀优先匹配（exact 规则按完整路径精确命中，仍按前缀长度定优先级）
    let hit = l
        .rules
        .iter()
        .filter(|r| rule_matches(&path, r))
        .max_by_key(|r| r.prefix.len());
    // 文件规则：直接本地回源下载，不构造上游请求（req 的 body 无需消费）
    if let Some(r) = hit.filter(|r| r.kind == "file") {
        return serve_local_file(&ctx, method.clone(), &full_path, r, &start).await;
    }
    let (url, hit_label) = match hit {
        Some(r) => match check_target(&r.target) {
            Ok(_) => (build_url(&r.target, &rewritten_path(&path, r), query.as_deref()), format!("prefix {}", r.prefix)),
            Err(e) => {
                record(&ctx, method.as_str(), &full_path, 502, &start, "502", "", &e);
                return Ok(local_response(StatusCode::BAD_GATEWAY, format!("ServicePilot: 规则目标非法\n{e}").as_str()));
            }
        },
        None => match l.fallback.mode.as_str() {
            "passthrough" => match check_target(&l.fallback.target) {
                Ok(_) => (build_url(&l.fallback.target, &path, query.as_deref()), "fallback".into()),
                Err(e) => {
                    record(&ctx, method.as_str(), &full_path, 502, &start, "502", "", &e);
                    return Ok(local_response(StatusCode::BAD_GATEWAY, format!("ServicePilot: 兜底目标非法\n{e}").as_str()));
                }
            },
            _ => {
                record(&ctx, method.as_str(), &full_path, 404, &start, "404", "", "");
                return Ok(local_response(StatusCode::NOT_FOUND, "ServicePilot: 未命中任何代理规则（兜底模式为 404）"));
            }
        },
    };

    // 构造上游请求：保留 method/headers/body，剥离 hop-by-hop；注入 X-Forwarded-For 与回环护栏头
    // 升级请求（WebSocket/HMR）：在消费 req 前先捕获本端 upgrade 句柄
    let is_upgrade = req.headers().get("upgrade").is_some()
        && req
            .headers()
            .get("connection")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.to_ascii_lowercase().contains("upgrade"))
            .unwrap_or(false);
    let up_client_fut = if is_upgrade { Some(hyper::upgrade::on(&mut req)) } else { None };
    let (parts, body) = req.into_parts();
    let bytes = if is_upgrade {
        Bytes::new()
    } else {
        // 读取阶段即施加 64MB 上限，避免超大请求体先整块进内存再拒绝
        match Limited::new(body, MAX_BODY).collect().await {
            Ok(b) => b.to_bytes(),
            Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => {
                record(&ctx, method.as_str(), &full_path, 413, &start, &hit_label, &url, "请求体超限");
                return Ok(local_response(StatusCode::PAYLOAD_TOO_LARGE, "ServicePilot: 请求体超过 64MB 上限"));
            }
            Err(e) => {
                record(&ctx, method.as_str(), &full_path, 502, &start, &hit_label, &url, &format!("读取请求体失败: {e}"));
                return Ok(local_response(StatusCode::BAD_GATEWAY, "ServicePilot: 读取请求体失败"));
            }
        }
    };
    let mut headers = filter_request_headers(&parts.headers);
    headers.insert(
        "x-forwarded-proto",
        HeaderValue::from_static(if l.tls_mode.is_empty() || l.tls_mode == "off" { "http" } else { "https" }),
    );
    // 升级请求：恢复被 hop-by-hop 过滤掉的 Upgrade 语义头
    if is_upgrade {
        headers.insert("connection", HeaderValue::from_static("Upgrade"));
        if let Some(u) = parts.headers.get("upgrade") {
            headers.insert("upgrade", u.clone());
        }
    }
    // 追加 X-Forwarded-For（已有则续写）
    let xff = parts
        .headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(|v| format!("{v}, {}", ctx.remote.ip()))
        .unwrap_or_else(|| ctx.remote.ip().to_string());
    if let Ok(v) = HeaderValue::from_str(&xff) {
        headers.insert("x-forwarded-for", v);
    }
    if let Ok(v) = HeaderValue::from_str(&ctx.shared.instance_id) {
        headers.insert(HOP_HEADER, v);
    }
    let mut ub = Request::builder().method(method.clone()).uri(url.clone());
    *ub.headers_mut().unwrap() = headers;
    let ureq = match ub.body(Full::new(bytes).map_err(|e| match e {}).boxed()) {
        Ok(r) => r,
        Err(e) => {
            record(&ctx, method.as_str(), &full_path, 502, &start, &hit_label, &url, &format!("构造上游请求失败: {e}"));
            return Ok(local_response(StatusCode::BAD_GATEWAY, "ServicePilot: 构造上游请求失败"));
        }
    };

    // 发送：总超时覆盖到响应头返回；响应体流式回写不受此超时限制
    let mut resp = match tokio::time::timeout(TOTAL_TIMEOUT, ctx.client.request(ureq)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            let msg = format!("上游不可达: {e}");
            record(&ctx, method.as_str(), &full_path, 0, &start, &hit_label, &url, &msg);
            return Ok(local_response(StatusCode::BAD_GATEWAY, format!("ServicePilot: {msg}").as_str()));
        }
        Err(_) => {
            record(&ctx, method.as_str(), &full_path, 0, &start, &hit_label, &url, "上游响应超时（60 秒）");
            return Ok(local_response(StatusCode::GATEWAY_TIMEOUT, "ServicePilot: 上游响应超时（60 秒）"));
        }
    };

    // 上游同意升级 → 101 回给客户端并双向透传（超时不适用于长连接隧道）
    if is_upgrade && resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let up_upstream = hyper::upgrade::on(&mut resp);
        // 握手头（Sec-WebSocket-Accept 等）原样带回，不做 hop-by-hop 过滤
        let mut ob = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS);
        *ob.headers_mut().unwrap() = resp.headers().clone();
        let oresp = ob.body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed()).unwrap();
        let up_client = up_client_fut.expect("升级请求必有 upgrade 句柄");
        record(&ctx, method.as_str(), &full_path, 101, &start, &hit_label, &url, "");
        tokio::spawn(async move {
            // Upgraded 只实现 hyper rt 读写 trait，TokioIo 适配成 tokio 流后双向透传
            if let (Ok(a), Ok(b)) = (up_client.await, up_upstream.await) {
                let (mut a, mut b) = (TokioIo::new(a), TokioIo::new(b));
                let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
            }
        });
        return Ok(oresp);
    }
    // 上游拒绝升级（非 101）：照常按普通响应透传，客户端自行处理

    let status = resp.status();
    let mut hr = Response::builder().status(status);
    let mut rh = resp.headers().clone();
    filter_response_headers(&mut rh, l.force_cors);
    if l.force_cors {
        let origin = parts.headers.get(ORIGIN).cloned().unwrap_or_else(|| HeaderValue::from_static("*"));
        rh.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        rh.insert(ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET,POST,PUT,DELETE,PATCH,OPTIONS,HEAD"));
        rh.insert(ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("*"));
    }
    *hr.headers_mut().unwrap() = rh;
    let out = hr.body(resp.into_body().map_err(|e| Box::new(e) as BodyErr).boxed()).unwrap();
    record(&ctx, method.as_str(), &full_path, status.as_u16(), &start, &hit_label, &url, "");
    Ok(out)
}

fn record(ctx: &ConnCtx, method: &str, path: &str, status: u16, start: &Instant, hit: &str, upstream: &str, error: &str) {
    let e = HistoryEntry {
        ts: chrono::Local::now().to_rfc3339(),
        proj: ctx.proj.clone(),
        listener_id: ctx.listener.id.clone(),
        port: ctx.listener.listen_port,
        method: method.to_string(),
        path: path.chars().take(2048).collect(),
        status,
        ms: start.elapsed().as_millis() as u64,
        hit: hit.to_string(),
        upstream: upstream.chars().take(512).collect(),
        error: error.chars().take(256).collect(),
    };
    let mut h = ctx.shared.history.lock().unwrap();
    if h.len() >= MAX_HISTORY {
        h.pop_front();
    }
    h.push_back(e);
    ctx.shared.dirty.store(true, Ordering::Relaxed);
}

// ---------------- 服务端 TLS（P2：自签 CA / 自定义证书） ----------------

static TLS_CRYPTO_INIT: Once = Once::new();

/// rustls 默认 crypto provider（ring）进程级安装一次
fn init_tls_crypto() {
    TLS_CRYPTO_INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// CA 目录：<data>/proxy-ca/（ca.cert.pem 供导入系统信任库，ca.key.pem 签发叶子证书）
pub fn ca_cert_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("proxy-ca").join("ca.cert.pem")
}

fn ca_key_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("proxy-ca").join("ca.key.pem")
}

fn ca_params() -> rcgen::CertificateParams {
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("CA 参数构造失败");
    p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    p.distinguished_name.push(rcgen::DnType::CommonName, "ServicePilot Local Proxy CA");
    p.key_usages = vec![
        rcgen::KeyUsagePurpose::DigitalSignature,
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
    ];
    p
}

/// 确保自签 CA 就绪并返回（证书对象, 私钥）。首次生成落盘；后续启动仅加载私钥、
/// 用同参数重建证书对象（同 DN + 同公钥 → 与落盘证书信任链等价，避免引入 x509-parser）
fn ensure_ca(data_dir: &std::path::Path) -> Result<(rcgen::Certificate, rcgen::KeyPair), String> {
    let dir = data_dir.join("proxy-ca");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 CA 目录失败: {e}"))?;
    let key_path = ca_key_path(data_dir);
    let key = match std::fs::read_to_string(&key_path) {
        Ok(pem) => rcgen::KeyPair::from_pem(&pem).map_err(|e| format!("CA 私钥读取失败: {e}"))?,
        Err(_) => {
            let key = rcgen::KeyPair::generate().map_err(|e| format!("CA 私钥生成失败: {e}"))?;
            std::fs::write(&key_path, key.serialize_pem()).map_err(|e| format!("CA 私钥落盘失败: {e}"))?;
            key
        }
    };
    let cert = ca_params().self_signed(&key).map_err(|e| format!("CA 证书构建失败: {e}"))?;
    // 证书文件只在首次生成（导入过信任库的文件不能被悄悄改掉）
    let cert_path = ca_cert_path(data_dir);
    if !cert_path.exists() {
        std::fs::write(&cert_path, cert.pem()).map_err(|e| format!("CA 证书落盘失败: {e}"))?;
    }
    Ok((cert, key))
}

/// auto 模式：按 domain_hint/localhost/127.0.0.1 签发叶子证书并构建 acceptor
fn build_auto_acceptor(data_dir: &std::path::Path, l: &ProxyListener) -> Result<TlsAcceptor, String> {
    init_tls_crypto();
    let (issuer, issuer_key) = ensure_ca(data_dir)?;
    let domain = if l.domain_hint.trim().is_empty() { "localhost" } else { l.domain_hint.trim() };
    let mut dns_sans: Vec<String> = vec!["localhost".into()];
    let mut ip_san = None;
    if domain.parse::<IpAddr>().map(|ip| {
        ip_san = Some(ip);
        true
    }).unwrap_or(false) {
        // domain_hint 是 IP → 走 IP SAN
    } else if domain != "localhost" {
        dns_sans.push(domain.to_string());
    }
    let mut params = rcgen::CertificateParams::new(dns_sans).map_err(|e| format!("叶子证书参数失败: {e}"))?;
    if let Some(ip) = ip_san {
        params.subject_alt_names.push(rcgen::SanType::IpAddress(ip));
    }
    params.subject_alt_names.push(rcgen::SanType::IpAddress("127.0.0.1".parse().unwrap()));
    params.is_ca = rcgen::IsCa::NoCa;
    params.distinguished_name.push(rcgen::DnType::CommonName, domain);
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature, rcgen::KeyUsagePurpose::KeyEncipherment];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = rcgen::KeyPair::generate().map_err(|e| format!("叶子私钥生成失败: {e}"))?;
    let leaf = params.signed_by(&leaf_key, &issuer, &issuer_key).map_err(|e| format!("叶子证书签发失败: {e}"))?;
    build_acceptor(vec![leaf.der().clone()], PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into())
}

/// custom 模式：加载用户 PEM 证书链 + 私钥
fn build_custom_acceptor(cert_path: &str, key_path: &str) -> Result<TlsAcceptor, String> {
    init_tls_crypto();
    let cert_file = std::fs::File::open(cert_path.trim()).map_err(|e| format!("证书打开失败: {e}"))?;
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut std::io::BufReader::new(cert_file))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("证书解析失败: {e}"))?;
    if certs.is_empty() {
        return Err(format!("证书文件中未找到证书: {cert_path}"));
    }
    let key_file = std::fs::File::open(key_path.trim()).map_err(|e| format!("私钥打开失败: {e}"))?;
    let key = rustls_pemfile::private_key(&mut std::io::BufReader::new(key_file))
        .map_err(|e| format!("私钥解析失败: {e}"))?
        .ok_or_else(|| format!("私钥文件中未找到私钥: {key_path}"))?;
    build_acceptor(certs, key)
}

fn build_acceptor(certs: Vec<CertificateDer<'static>>, key: rustls::pki_types::PrivateKeyDer<'static>) -> Result<TlsAcceptor, String> {
    let cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("证书与私钥不匹配: {e}"))?;
    Ok(TlsAcceptor::from(std::sync::Arc::new(cfg)))
}

/// 请求重放：向本机监听端口按原路径重发 GET（重新走一遍匹配规则），返回 (状态码, ms)

/// 历史落盘循环：脏标记节流刷盘（2s），tmp + rename 原子写
async fn flush_loop(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        if !shared.dirty.swap(false, Ordering::Relaxed) {
            continue;
        }
        let entries: Vec<HistoryEntry> = shared.history.lock().unwrap().iter().cloned().collect();
        let file = HistoryFile { entries };
        if let Ok(text) = serde_json::to_string(&file) {
            let tmp = shared.history_path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &shared.history_path);
            }
        }
    }
}

// ---------------- 端到端冒烟测试（真实 TCP 往返） ----------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener as StdListener;

    /// 极简上游：逐请求回应「端口号|接收到的路径|是否带 hop 头」，Connection: close
    fn echo_upstream() -> u16 {
        let l = StdListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in l.incoming() {
                let mut s = stream.unwrap();
                s.set_read_timeout(Some(Duration::from_secs(2))).ok();
                let mut buf = Vec::new();
                let mut byte = [0u8; 1];
                // 读到请求头结束（\r\n\r\n）
                loop {
                    match s.read(&mut byte) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            buf.push(byte[0]);
                            if buf.ends_with(b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let path = head.split(' ').nth(1).unwrap_or("/").to_string();
                let hop = head.to_ascii_lowercase().contains("x-sp-proxy-hop");
                let body = format!("{port}|{path}|hop={hop}");
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = s.write_all(resp.as_bytes());
            }
        });
        port
    }

    fn http_get(port: u16, path: &str, extra: &str) -> (u16, String) {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("代理端口未就绪");
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}Connection: close\r\n\r\n");
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        let status: u16 = resp.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let body = resp.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (status, body)
    }

    fn listener_cfg(port: u16, rules: Vec<ProxyRule>, fallback: ProxyFallback) -> ProxyListener {
        ProxyListener {
            id: format!("pl-test-{port}"),
            enabled: true,
            listen_port: port,
            listen_host: "127.0.0.1".into(),
            domain_hint: String::new(),
            rules,
            fallback,
            allow_invalid_upstream_cert: false,
            force_cors: false,
            tls_mode: "off".into(),
            tls_cert: String::new(),
            tls_key: String::new(),
            remark: String::new(),
        }
    }

    /// 等待代理端口可连（引擎 apply 为异步对齐）
    fn wait_port(port: u16) {
        for _ in 0..50 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("代理端口 {port} 5 秒内未就绪");
    }

    #[test]
    fn validate_listener_rejects_loopback_self_port() {
        let mut l = listener_cfg(
            47001,
            vec![ProxyRule { prefix: "/a".into(), target: "http://127.0.0.1:1".into(), strip_prefix: true, rewrite_prefix: String::new(), ..Default::default() }],
            ProxyFallback { mode: "passthrough".into(), target: "http://127.0.0.1:47001".into() },
        );
        assert!(validate_listener(&l).is_err(), "兜底=本机+同端口必须判回环");
        l.fallback.target = "http://127.0.0.1:47002".into();
        assert!(validate_listener(&l).is_ok());
        // 前缀必须以 / 开头
        l.rules[0].prefix = "vmock".into();
        assert!(validate_listener(&l).is_err());
        l.rules[0].prefix = "/vmock".into();
        l.rules[0].target = "ftp://x".into();
        assert!(validate_listener(&l).is_err(), "目标仅允许 http/https");
    }

    #[test]
    fn rewritten_path_keeps_leading_slash() {
        let r = |prefix: &str, strip: bool, rw: &str| ProxyRule {
            prefix: prefix.into(),
            strip_prefix: strip,
            rewrite_prefix: rw.into(),
            ..Default::default()
        };
        assert_eq!(rewritten_path("/foo/bar", &r("/", true, "")), "/foo/bar");
        assert_eq!(rewritten_path("/api/x", &r("/api/", true, "")), "/x");
        assert_eq!(rewritten_path("/api/x", &r("/api", true, "/v2")), "/v2/x");
        assert_eq!(rewritten_path("/api", &r("/api", true, "/v2")), "/v2/");
        assert_eq!(rewritten_path("/api/x", &r("/api", false, "")), "/api/x");
    }

    #[test]
    fn validate_rejects_bad_rewrite_duplicate_and_rule_loop() {
        let mut l = listener_cfg(
            47201,
            vec![ProxyRule { prefix: "/a".into(), target: "http://127.0.0.1:1".into(), strip_prefix: true, rewrite_prefix: "api".into(), ..Default::default() }],
            ProxyFallback { mode: "reject404".into(), target: String::new() },
        );
        assert!(validate_listener(&l).is_err(), "改写前缀必须以 / 开头");
        l.rules[0].rewrite_prefix = "/api".into();
        assert!(validate_listener(&l).is_ok());
        l.rules.push(ProxyRule { prefix: "/a".into(), target: "http://127.0.0.1:2".into(), ..Default::default() });
        assert!(validate_listener(&l).is_err(), "同前缀同模式规则重复必须拒绝");
        l.rules.pop();
        l.rules[0].target = "http://127.0.0.1:47201".into();
        assert!(validate_listener(&l).is_err(), "规则目标自指同端口必须判回环");
    }

    // ---------------- P2/P3 端到端 ----------------

    use tokio_rustls::rustls::pki_types::ServerName;

    /// 读一个 keep-alive HTTP 响应（头 + content-length 定长 body）
    fn read_http_response(stream: &mut impl Read) -> (u16, String) {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).unwrap();
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf).to_string();
        let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let len: usize = head
            .to_ascii_lowercase()
            .split("content-length:")
            .nth(1)
            .and_then(|s| s.split("\r\n").next().and_then(|v| v.trim().parse().ok()))
            .unwrap_or(0);
        let mut body = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut body).unwrap();
        }
        (status, String::from_utf8_lossy(&body).to_string())
    }

    /// 测试专用校验器：跳过服务端证书与签名校验（仅验证 TLS 握手与转发链路）
    #[derive(Debug)]
    struct NoVerify;
    impl rustls::client::danger::ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            vec![
                rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
                rustls::SignatureScheme::RSA_PKCS1_SHA256,
                rustls::SignatureScheme::RSA_PSS_SHA256,
                rustls::SignatureScheme::ED25519,
            ]
        }
    }

    #[test]
    fn https_auto_listener_serves_forwarding() {
        let up = echo_upstream();
        let dir = std::env::temp_dir().join(format!("sp-proxy-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut l = listener_cfg(
            47014,
            vec![ProxyRule { prefix: "/api".into(), target: format!("http://127.0.0.1:{up}"), strip_prefix: true, rewrite_prefix: String::new(), ..Default::default() }],
            ProxyFallback { mode: "reject404".into(), target: String::new() },
        );
        l.tls_mode = "auto".into();
        l.domain_hint = "mock.dev.local".into();
        let engine = ProxyEngine::start(&dir, vec![("proj-tls".into(), l)]);
        wait_port(47014);
        // rustls 同步客户端：TLS 握手（SAN mock.dev.local）+ 转发链路
        let cfg = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(std::sync::Arc::new(NoVerify))
            .with_no_client_auth();
        let conn = rustls::ClientConnection::new(std::sync::Arc::new(cfg), "mock.dev.local".try_into().unwrap()).unwrap();
        let tcp = std::net::TcpStream::connect(("127.0.0.1", 47014)).unwrap();
        let mut stream = rustls::StreamOwned::new(conn, tcp);
        stream.write_all(b"GET /api/x?q=1 HTTP/1.1\r\nHost: mock.dev.local\r\n\r\n").unwrap();
        let (st, body) = read_http_response(&mut stream);
        assert_eq!(st, 200, "TLS 监听应完成握手并转发");
        assert_eq!(body, format!("{up}|/x?q=1|hop=true"));
        assert!(ca_cert_path(&dir).exists(), "自签 CA 应落盘供导入信任库");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 极简 WS 上游：101 握手后原样回显隧道字节
    fn ws_echo_upstream() -> u16 {
        let l = StdListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in l.incoming() {
                std::thread::spawn(move || {
                    let mut s = stream.unwrap();
                    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
                    let mut buf = Vec::new();
                    let mut byte = [0u8; 1];
                    loop {
                        match s.read(&mut byte) {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {
                                buf.push(byte[0]);
                                if buf.ends_with(b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n");
                    let mut b = [0u8; 4096];
                    loop {
                        match s.read(&mut b) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                if s.write_all(&b[..n]).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                });
            }
        });
        port
    }

    #[test]
    fn upgrade_tunnel_relays_bytes_bidirectionally() {
        let up = ws_echo_upstream();
        let dir = std::env::temp_dir().join(format!("sp-proxy-ws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = ProxyEngine::start(
            &dir,
            vec![(
                "proj-ws".into(),
                listener_cfg(
                    47015,
                    vec![ProxyRule { prefix: "/ws".into(), target: format!("http://127.0.0.1:{up}"), strip_prefix: true, rewrite_prefix: String::new(), ..Default::default() }],
                    ProxyFallback { mode: "reject404".into(), target: String::new() },
                ),
            )],
        );
        wait_port(47015);
        let mut s = std::net::TcpStream::connect(("127.0.0.1", 47015)).unwrap();
        s.write_all(b"GET /ws HTTP/1.1\r\nHost: h\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            s.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101"), "代理应回 101: {}", String::from_utf8_lossy(&head));
        // 隧道建立后字节双向透传
        s.write_all(b"hello-tunnel").unwrap();
        let mut buf = [0u8; 12];
        s.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello-tunnel");
        s.write_all(b"ping-2").unwrap();
        let mut buf2 = [0u8; 6];
        s.read_exact(&mut buf2).unwrap();
        assert_eq!(&buf2, b"ping-2");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_reruns_through_listener_and_records() {
        let up = echo_upstream();
        let dir = std::env::temp_dir().join(format!("sp-proxy-rp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = ProxyEngine::start(
            &dir,
            vec![(
                "proj-rp".into(),
                listener_cfg(
                    47016,
                    vec![ProxyRule { prefix: "/r".into(), target: format!("http://127.0.0.1:{up}"), strip_prefix: true, rewrite_prefix: String::new(), ..Default::default() }],
                    ProxyFallback { mode: "reject404".into(), target: String::new() },
                ),
            )],
        );
        wait_port(47016);
        let (st, _ms) = engine.replay(47016, "/r/abc").unwrap();
        assert_eq!(st, 200, "重放应经监听器命中规则并转发成功");
        std::thread::sleep(Duration::from_millis(300));
        assert!(engine.history("proj-rp", 50).iter().any(|e| e.path == "/r/abc"), "重放请求应计入历史");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forward_strip_fallback_404_and_history() {
        let up_rule = echo_upstream();
        let up_fb = echo_upstream();
        let dir = std::env::temp_dir().join(format!("sp-proxy-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = ProxyEngine::start(
            &dir,
            vec![(
                "proj-a".into(),
                listener_cfg(
                    47011,
                    vec![ProxyRule { prefix: "/vmock".into(), target: format!("http://127.0.0.1:{up_rule}"), strip_prefix: true, rewrite_prefix: String::new(), ..Default::default() }],
                    ProxyFallback { mode: "passthrough".into(), target: format!("http://127.0.0.1:{up_fb}") },
                ),
            )],
        );
        wait_port(47011);
        // 命中规则：/vmock/test → 剥离前缀 → /test，打到规则上游
        let (st, body) = http_get(47011, "/vmock/test", "");
        assert_eq!(st, 200);
        assert_eq!(body, format!("{up_rule}|/test|hop=true"), "前缀剥离 + 回环护栏头必须注入");
        // 未命中：兜底直通原站，路径原样、无重写
        let (st, body) = http_get(47011, "/other/x?q=1", "");
        assert_eq!(st, 200);
        assert_eq!(body, format!("{up_fb}|/other/x?q=1|hop=true"), "兜底直通必须保留完整路径与查询串");
        // 历史已记录 2 条
        std::thread::sleep(Duration::from_millis(300));
        let hist = engine.history("proj-a", 10);
        assert_eq!(hist.len(), 2, "每次请求都应入历史");
        assert_eq!(hist[0].hit, "fallback");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fallback_404_and_rewrite_and_self_loop_guard() {
        let dir = std::env::temp_dir().join(format!("sp-proxy-test2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = ProxyEngine::start(
            &dir,
            vec![
                (
                    "proj-b".into(),
                    listener_cfg(47012, vec![], ProxyFallback { mode: "reject404".into(), target: String::new() }),
                ),
                (
                    "proj-c".into(),
                    listener_cfg(
                        47013,
                        vec![
                            ProxyRule { prefix: "/vmock".into(), target: "http://127.0.0.1:1".into(), strip_prefix: false, rewrite_prefix: "/api".into(), ..Default::default() },
                            // 自指规则：目标 = 本监听器 → 第二跳命中回环护栏
                            ProxyRule { prefix: "/loop".into(), target: "http://127.0.0.1:47013".into(), strip_prefix: true, rewrite_prefix: String::new(), ..Default::default() },
                        ],
                        ProxyFallback { mode: "reject404".into(), target: String::new() },
                    ),
                ),
            ],
        );
        wait_port(47012);
        wait_port(47013);
        // 无规则 + 兜底 404
        let (st, _) = http_get(47012, "/anything", "");
        assert_eq!(st, 404, "reject404 兜底应返回 404");
        // 改写：/vmock/x → /api/x（不依赖上游可达，只看请求构造后打到哪）——
        // 此处目标 127.0.0.1:1 不可达，应得到 502 而非 404，证明走了规则分支
        let (st, _) = http_get(47013, "/vmock/x", "");
        assert_eq!(st, 502, "规则命中但上游不可达应返回 502");
        // 自指规则：第一跳注入 hop 头，第二跳识别自身 → 502 回环提示
        let (st, body) = http_get(47013, "/loop/x", "");
        assert_eq!(st, 502);
        assert!(body.contains("回环"), "自指转发应触发回环护栏: {body}");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 读完整响应（头 + content-length 定长 body），返回 (状态码, 头小写文本, body 字节)
    fn read_http_full(stream: &mut impl Read) -> (u16, String, Vec<u8>) {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).unwrap();
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf).to_string();
        let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let lower = head.to_ascii_lowercase();
        let len: usize = lower
            .split("content-length:")
            .nth(1)
            .and_then(|s| s.split("\r\n").next().and_then(|v| v.trim().parse().ok()))
            .unwrap_or(0);
        let mut body = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut body).unwrap();
        }
        (status, lower, body)
    }

    #[test]
    fn validate_listener_file_rules() {
        let dir = std::env::temp_dir().join(format!("sp-proxy-vf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.exe");
        std::fs::write(&real, b"mz").unwrap();
        let mk = |f: Box<dyn Fn(&mut ProxyRule)>| {
            let mut l = listener_cfg(47101, vec![], ProxyFallback { mode: "reject404".into(), target: String::new() });
            l.rules.push(ProxyRule { prefix: "/f".into(), ..Default::default() });
            f(&mut l.rules[0]);
            l
        };
        // 文件规则：路径为空 / 文件不存在 → 拒绝
        let l = mk(Box::new(|r| {
            r.kind = "file".into();
            r.file_path = String::new();
        }));
        assert!(validate_listener(&l).is_err(), "文件规则缺路径必须拒绝");
        let l = mk(Box::new(|r| {
            r.kind = "file".into();
            r.file_path = dir.join("missing.exe").to_string_lossy().to_string();
        }));
        assert!(validate_listener(&l).is_err(), "文件不存在必须拒绝");
        // 未知规则类型 / 匹配模式 → 拒绝
        let l = mk(Box::new(|r| r.kind = "weird".into()));
        assert!(validate_listener(&l).is_err());
        let l = mk(Box::new(|r| r.match_type = "regex".into()));
        assert!(validate_listener(&l).is_err());
        // 合法文件规则通过
        let l = mk(Box::new(|r| {
            r.kind = "file".into();
            r.file_path = real.to_string_lossy().to_string();
            r.match_type = "exact".into();
        }));
        assert!(validate_listener(&l).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_rule_serves_download_with_headers_and_errors() {
        let up = echo_upstream();
        let dir = std::env::temp_dir().join(format!("sp-proxy-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 中文文件名：验证 filename* UTF-8 编码
        let file = dir.join("zlos安装包-v2.exe");
        let content: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &content).unwrap();
        let missing = dir.join("missing-setup.exe");
        let engine = ProxyEngine::start(
            &dir,
            vec![(
                "proj-file".into(),
                listener_cfg(
                    47017,
                    vec![
                        // 精确文件规则：/vmock/zlos → 本地 exe 下载
                        ProxyRule {
                            prefix: "/vmock/zlos".into(),
                            kind: "file".into(),
                            match_type: "exact".into(),
                            file_path: file.to_string_lossy().to_string(),
                            download_name: "zlos-desk-client-setup.exe".into(),
                            ..Default::default()
                        },
                        // 文件规则（默认文件名 = 真实名，含中文）指向不存在的文件 → 404
                        ProxyRule {
                            prefix: "/vmock/missing".into(),
                            kind: "file".into(),
                            match_type: "exact".into(),
                            file_path: missing.to_string_lossy().to_string(),
                            ..Default::default()
                        },
                        // 前缀转发规则兜住 /vmock 下其余路径
                        ProxyRule { prefix: "/vmock".into(), target: format!("http://127.0.0.1:{up}"), strip_prefix: true, rewrite_prefix: String::new(), ..Default::default() },
                    ],
                    ProxyFallback { mode: "reject404".into(), target: String::new() },
                ),
            )],
        );
        wait_port(47017);
        // 命中文件规则：200 + 头三件套 + body 逐字节一致
        let mut s = std::net::TcpStream::connect(("127.0.0.1", 47017)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        s.write_all(b"GET /vmock/zlos HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").unwrap();
        let (st, head, body) = read_http_full(&mut s);
        assert_eq!(st, 200, "文件规则应返回 200");
        assert!(head.contains("content-type: application/vnd.microsoft.portable-executable"), "exe 应映射专有 MIME: {head}");
        assert!(head.contains(&format!("content-length: {}", content.len())), "必须带准确 Content-Length");
        assert!(head.contains("content-disposition: attachment"), "必须是下载响应头: {head}");
        assert!(head.contains("filename=\"zlos-desk-client-setup.exe\""), "自定义下载名: {head}");
        assert_eq!(body, content, "文件内容必须逐字节一致");
        // 带查询串仍精确命中（匹配只看路径）
        let mut s = std::net::TcpStream::connect(("127.0.0.1", 47017)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        s.write_all(b"GET /vmock/zlos?t=1 HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").unwrap();
        let (st, _, _) = read_http_full(&mut s);
        assert_eq!(st, 200, "查询串不参与匹配");
        // 精确规则不吞子路径：/vmock/zlos2 落到前缀转发规则
        let (st, body) = http_get(47017, "/vmock/zlos2", "");
        assert_eq!(st, 200);
        assert_eq!(body, format!("{up}|/zlos2|hop=true"), "精确规则不应吞掉子路径，应交给前缀转发规则");
        // 文件不存在 → 404 + 提示（真实文件名回填 filename*）
        let (st, body) = http_get(47017, "/vmock/missing", "");
        assert_eq!(st, 404, "文件不存在应返回 404");
        assert!(body.contains("文件不存在"), "404 响应应说明原因: {body}");
        assert!(body.contains("missing-setup.exe"), "404 响应应带文件路径: {body}");
        // 历史记录了文件命中
        std::thread::sleep(Duration::from_millis(300));
        let hist = engine.history("proj-file", 50);
        assert!(hist.iter().any(|e| e.hit == "file /vmock/zlos" && e.status == 200), "文件命中应入历史");
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
