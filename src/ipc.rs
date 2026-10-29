//! 本机 IPC：CLI 把启动/停止/重启请求转交常驻 GUI 代执行。
//!
//! 为什么需要：服务必须脱离发起终端存活。普通终端里 CLI 直接 spawn 即可；
//! 但 AI 沙箱等受限终端用 kill-on-close Job 包裹每条命令且拒绝 BREAKAWAY，
//! 由它直接启动的服务会随命令结束被整树误杀。GUI 由用户启动、不受此限，
//! 由它代为 spawn 并持有进程，CLI 只当遥控器——这也是「CLI 启动的服务
//! 实时出现在 GUI」零竞态的根本解法（状态天生在 GUI 里）。
//!
//! 协议：TCP 127.0.0.1 + 单行 JSON 请求 / 单行 JSON 响应。
//! 端口与令牌写在 <data_dir>/ipc.json（数据目录本身用户级隔离，令牌再挡一层
//! 跨用户本地进程）。GUI 未运行时 ipc.json 过期，客户端 ping 不通即走本地直启。

use serde::{Deserialize, Serialize};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

#[derive(Serialize, Deserialize, Clone)]
pub struct IpcInfo {
    pub port: u16,
    pub token: String,
}

#[derive(Serialize, Deserialize)]
struct IpcRequest {
    token: String,
    op: String,
    #[serde(default)]
    key: String,
}

#[derive(Serialize, Deserialize)]
pub struct IpcResponse {
    ok: bool,
    msg: String,
}

pub fn info_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("ipc.json")
}

pub fn write_info(data_dir: &Path, port: u16, token: &str) -> Result<(), String> {
    let info = IpcInfo { port, token: token.to_string() };
    let text = serde_json::to_string(&info).map_err(|e| e.to_string())?;
    std::fs::write(info_path(data_dir), text).map_err(|e| format!("写入 ipc.json 失败: {e}"))
}

pub fn read_info(data_dir: &Path) -> Option<IpcInfo> {
    let text = std::fs::read_to_string(info_path(data_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// 生成会话令牌：RandomState 内核含系统随机源，叠加时间/进程熵后取哈希。
/// 非密码学强度，但对「同机其他用户进程连进来」的威胁模型足够（数据目录
/// 本身也只有本用户可读）。
pub fn gen_token() -> String {
    let mut h = RandomState::new().build_hasher();
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        .hash(&mut h);
    std::process::id().hash(&mut h);
    let a = h.finish();
    let b = RandomState::new().build_hasher().finish();
    format!("{a:016x}{b:016x}")
}

/// GUI 是否在位（ipc.json 存在且 ping 得通）。连接超时给足余量但不宜久——
/// 这条路径只在「GUI 未运行」时走到，用户感知是命令前的短暂等待。
pub fn gui_alive(data_dir: &Path) -> bool {
    matches!(request_raw(data_dir, "ping", "", Some(Duration::from_millis(1200))), Ok(r) if r.ok)
}

/// 转发操作给 GUI。Ok(msg) = GUI 已执行；Err(transport) = GUI 不在位，调用方
/// 可走本地直启兜底。op：ping / start / stop / restart / start-nobuild /
/// restart-nobuild（--no-build 免启动前构建）/ start-project / stop-project。
/// 执行耗时（含启动前构建、一键编排的端口等待）可能达分钟级，读响应不设超时上限
/// ——连接由 GUI 在处理完后主动关闭。
pub fn request_raw(data_dir: &Path, op: &str, key: &str, connect_timeout: Option<Duration>) -> Result<IpcResponse, String> {
    let info = read_info(data_dir).ok_or_else(|| "GUI 未运行（无 ipc.json）".to_string())?;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], info.port));
    let mut stream = match connect_timeout {
        Some(t) => TcpStream::connect_timeout(&addr, t),
        None => TcpStream::connect(addr),
    }
    .map_err(|e| format!("GUI 连接失败: {e}"))?;
    let _ = stream.set_read_timeout(None); // 响应可能要等构建/编排完成
    let req = IpcRequest { token: info.token, op: op.to_string(), key: key.to_string() };
    let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| format!("发送请求失败: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader.read_line(&mut resp).map_err(|e| format!("等待 GUI 响应失败: {e}"))?;
    serde_json::from_str(resp.trim()).map_err(|e| format!("GUI 响应解析失败: {e}（响应: {}）", resp.trim()))
}

/// 便捷封装：GUI 在位则转发并返回 Some(结果)，不在位返回 None（调用方兜底）。
pub fn try_forward(data_dir: &Path, op: &str, key: &str) -> Option<Result<String, String>> {
    // 先用短超时探测：GUI 不在位时不要让用户等连接超时
    request_raw(data_dir, "ping", "", Some(Duration::from_millis(1200))).ok()?;
    Some(match request_raw(data_dir, op, key, None) {
        Ok(r) if r.ok => Ok(r.msg),
        Ok(r) => Err(r.msg),
        Err(e) => Err(e),
    })
}

// ---------------- GUI 侧服务端 ----------------

use std::net::TcpListener;
use std::sync::Arc;

/// 启动 IPC 服务线程：绑定 127.0.0.1 随机端口，写入 ipc.json，逐连接处理。
/// `dispatch(op, key) -> Result<String, String>` 由宿主（GUI）提供，内部自持锁。
pub fn serve(
    data_dir: &Path,
    dispatch: std::sync::Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>,
) -> Result<(), String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("IPC 端口绑定失败: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = gen_token();
    write_info(data_dir, port, &token)?;
    let token = Arc::new(token.to_string());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let dispatch = dispatch.clone();
            let token = token.clone();
            // 每连接一线程：start 可能携构建耗时数分钟，不能堵住后续请求
            std::thread::spawn(move || handle_conn(stream, &token, dispatch.as_ref()));
        }
    });
    Ok(())
}

fn handle_conn(stream: TcpStream, token: &str, dispatch: &dyn Fn(&str, &str) -> Result<String, String>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30))); // 只管读请求本身
    let mut reader = BufReader::new(stream.try_clone().expect("ipc: clone stream"));
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }
    let resp = match serde_json::from_str::<IpcRequest>(line.trim()) {
        Ok(req) if req.token == token => {
            let msg = dispatch(&req.op, &req.key);
            IpcResponse { ok: msg.is_ok(), msg: msg.unwrap_or_else(|e| e) }
        }
        Ok(_) => IpcResponse { ok: false, msg: "令牌校验失败（GUI 重启后请重试）".into() },
        Err(e) => IpcResponse { ok: false, msg: format!("请求解析失败: {e}") },
    };
    if let Ok(mut out) = stream.try_clone() {
        if let Ok(text) = serde_json::to_string(&resp) {
            let _ = out.write_all(text.as_bytes());
            let _ = out.write_all(b"\n");
        }
    }
}
