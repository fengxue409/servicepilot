//! 端口占用检测与进程清理（Windows：netstat -ano + tasklist/taskkill）。
//! 仅关注 TCP LISTENING（UDP 无连接状态、"占用"语义不明确）；GUI 首页展示用。

use std::collections::BTreeMap;
use std::process::Command;

/// 一个监听端口的占用者（同端口多 PID 时各占一行，GUI 逐行展示）
#[derive(Debug, Clone, serde::Serialize)]
pub struct PortOwner {
    pub port: u16,
    pub pid: u32,
    pub name: String,
}

/// 清理结果（GUI 实时反馈：逐条成功/失败）
#[derive(Debug, Clone, serde::Serialize)]
pub struct KillOutcome {
    pub pid: u32,
    pub name: String,
    pub ok: bool,
    pub msg: String,
}

/// 解析 `netstat -ano` 输出，提取 TCP LISTENING 行的 (端口, PID)。
/// 兼容 IPv4（0.0.0.0:135）与 IPv6（[::]:135）本地地址写法。
pub fn parse_netstat(output: &str) -> Vec<(u16, u32)> {
    let mut out = Vec::new();
    for line in output.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // TCP 行 5 列：协议 本地地址 远程地址 状态 PID（UDP 行 3 列无状态，自然跳过）
        if cols.len() != 5 || cols[0].ne("TCP") || cols[3].ne("LISTENING") {
            continue;
        }
        // 本地地址取最后一个冒号后的端口（IPv6 形如 [::]:8000 不会被 split(':') 误切）
        let local = cols[1];
        let Some(idx) = local.rfind(':') else { continue };
        let Ok(port) = local[idx + 1..].parse::<u16>() else { continue };
        let Ok(pid) = cols[4].parse::<u32>() else { continue };
        if pid == 0 {
            continue; // 0 不可杀，也无业务意义
        }
        out.push((port, pid));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// 解析 `tasklist /FO CSV /NH` 输出为 PID → 映像名（名称含逗号/空格，从右往左切更稳：
/// 固定 5 列 "name","pid","session","sess-num","mem"——右侧 4 列不含引号内逗号风险）
pub fn parse_tasklist(output: &str) -> BTreeMap<u32, String> {
    let mut map = BTreeMap::new();
    for line in output.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue; // 跳过空行与提示行
        }
        // 从左往右按引号分段：偶数段为值
        let parts: Vec<&str> = line.split('"').collect();
        // "a","b",... ⇒ split 引号后下标 1,3,5,7,9 为值；至少要有名称与 PID
        if parts.len() < 5 {
            continue;
        }
        let name = parts[1].to_string();
        if let Ok(pid) = parts[3].parse::<u32>() {
            map.insert(pid, name);
        }
    }
    map
}

fn run_capture(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .creation_flags_no_window()
        .output()
        .map_err(|e| format!("执行 {program} 失败: {e}"))?;
    // netstat/tasklist 输出跟随系统 ANSI 代码页（中文系统 GBK）：lossy 即可，
    // 进程名偶发乱码不影响 PID 与端口这两个关键字段
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.stdout.is_empty() {
        s = String::from_utf8_lossy(&out.stderr).into_owned();
    }
    Ok(s)
}

/// 枚举当前所有 TCP 监听端口及其占用进程（按端口号升序）
pub fn list_listening() -> Result<Vec<PortOwner>, String> {
    let netstat = run_capture("netstat", &["-ano", "-p", "tcp"])?;
    let pairs = parse_netstat(&netstat);
    if pairs.is_empty() {
        return Ok(vec![]);
    }
    let tasklist = run_capture("tasklist", &["/FO", "CSV", "/NH"])?;
    let names = parse_tasklist(&tasklist);
    let mut out: Vec<PortOwner> = pairs
        .into_iter()
        .map(|(port, pid)| PortOwner {
            port,
            pid,
            name: names.get(&pid).cloned().unwrap_or_else(|| "未知进程".into()),
        })
        .collect();
    out.sort_by_key(|o| (o.port, o.pid));
    Ok(out)
}

/// 强制结束一组 PID（跳过 0~4 的系统保留 PID），逐条返回结果供 GUI 展示
pub fn kill_pids(targets: &[(u32, String)]) -> Vec<KillOutcome> {
    targets
        .iter()
        .map(|(pid, name)| {
            if *pid <= 4 {
                return KillOutcome {
                    pid: *pid,
                    name: name.clone(),
                    ok: false,
                    msg: "系统保留进程，不允许结束".into(),
                };
            }
            let out = Command::new("taskkill")
                .args(["/F", "/PID", &pid.to_string()])
                .creation_flags_no_window()
                .output();
            match out {
                Ok(o) if o.status.success() => KillOutcome {
                    pid: *pid,
                    name: name.clone(),
                    ok: true,
                    msg: "已结束".into(),
                },
                Ok(o) => {
                    // taskkill 失败信息在 stderr（GBK），仅保留可读性，不影响 ok 判定
                    let msg = String::from_utf8_lossy(&o.stderr);
                    let msg = msg.split('\r').next().unwrap_or("").trim().to_string();
                    KillOutcome { pid: *pid, name: name.clone(), ok: false, msg }
                }
                Err(e) => KillOutcome {
                    pid: *pid,
                    name: name.clone(),
                    ok: false,
                    msg: format!("执行 taskkill 失败: {e}"),
                },
            }
        })
        .collect()
}

/// 反查指定端口的占用进程（仅在实际发生占用时调用——netstat/tasklist 两个子进程的开销可接受）
pub fn find_owner(port: u16) -> Option<PortOwner> {
    list_listening().ok()?.into_iter().find(|o| o.port == port)
}

/// 启动前端口占用预检：只探测该服务自己配置的端口（对 127.0.0.1 做一次 TCP
/// connect，毫秒级），不做全系统端口扫描；已被占用时反查占用进程名与 PID，
/// 在 spawn 之前就给出可直接行动的警告——否则进程启动后 bind 失败退出，
/// 只能等就绪超时、翻日志猜原因。GUI 单服务启动 / CLI start / 重启 /
/// 一键启动共用（start_cfg 单点生效）。
pub fn ensure_free(port: u16, svc_display: &str) -> Result<(), String> {
    if std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        return Ok(()); // 端口空闲，放行
    }
    let who = find_owner(port)
        .map(|o| format!("{}（PID {}）", o.name, o.pid))
        .unwrap_or_else(|| "未知进程".to_string());
    Err(format!(
        "启动前端口检测：端口 {port} 已被 {who} 占用，服务 \"{svc_display}\" 无法监听。请先释放端口（首页「端口检测」卡可清理）或修改服务的端口配置"
    ))
}

/// 释放指定端口：找出监听该端口的全部进程并强制结束（先查后杀，结果逐条返回）
pub fn kill_port(port: u16) -> Result<Vec<KillOutcome>, String> {
    let owners = list_listening()?;
    let targets: Vec<(u32, String)> = owners
        .iter()
        .filter(|o| o.port == port)
        .map(|o| (o.pid, o.name.clone()))
        .collect();
    if targets.is_empty() {
        return Err(format!("端口 {port} 当前没有监听进程"));
    }
    Ok(kill_pids(&targets))
}

trait CreationFlags {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

#[cfg(windows)]
impl CreationFlags for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        // GUI 主程序无控制台，netstat/taskkill 会闪黑窗；CREATE_NO_WINDOW 抑制
        self.creation_flags(0x0800_0000)
    }
}

#[cfg(not(windows))]
impl CreationFlags for Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netstat_parses_v4_v6_listening_only() {
        let sample = "\u{feff}\r\n
活动连接\r\n
  协议  本地地址          外部地址        状态           PID\r\n
  TCP    0.0.0.0:135           0.0.0.0:0              LISTENING       1232\r\n
  TCP    0.0.0.0:8000          0.0.0.0:0              LISTENING       9876\r\n
  TCP    [::]:135              [::]:0                 LISTENING       1232\r\n
  TCP    127.0.0.1:8000        127.0.0.1:52000        ESTABLISHED     9876\r\n
  TCP    127.0.0.1:52001       127.0.0.1:52002        TIME_WAIT       0\r\n
  UDP    0.0.0.0:5353          *:*                                    4567\r\n";
        let mut got = parse_netstat(sample);
        got.sort_unstable();
        assert_eq!(got, vec![(135, 1232), (8000, 9876)]);
    }

    #[test]
    fn netstat_ignores_garbage_lines() {
        assert!(parse_netstat("").is_empty());
        assert!(parse_netstat("TCP not-a-port x LISTENING y\n").is_empty());
        assert!(parse_netstat("TCP 1.2.3.4:80 0.0.0.0:0 LISTENING abc\n").is_empty());
    }

    #[test]
    fn tasklist_parses_csv_with_comma_in_name() {
        let sample = "\"app, v2.exe\",\"1234\",\"Console\",\"1\",\"12,345 K\"\r\n\"java.exe\",\"808\",\"Services\",\"0\",\"999,999 K\"\r\n信息: 没有运行的任务匹配指定标准。\r\n";
        let map = parse_tasklist(sample);
        assert_eq!(map.get(&1234).unwrap(), "app, v2.exe");
        assert_eq!(map.get(&808).unwrap(), "java.exe");
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn kill_pids_rejects_system_reserved() {
        let out = kill_pids(&[(4, "System".into()), (0, "Idle".into())]);
        assert_eq!(out.len(), 2);
        assert!(!out[0].ok && !out[1].ok);
        assert!(out[0].msg.contains("系统保留"));
    }

    #[cfg(windows)]
    #[test]
    fn list_and_kill_roundtrip_real_socket() {
        // 真链路：本进程开一个监听端口 → 能被枚举到且进程名是当前 exe → kill_port 能释放
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let owners = list_listening().unwrap();
        let mine: Vec<&PortOwner> = owners.iter().filter(|o| o.port == port).collect();
        assert_eq!(mine.len(), 1, "本进程监听端口应被枚举到: {port}");
        assert_eq!(mine[0].pid, std::process::id());
        assert!(!mine[0].name.is_empty());
        drop(listener); // 先停监听再验证 kill_port 的「无监听」分支
        assert!(kill_port(port).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn find_owner_and_ensure_free_real_socket() {
        // 真链路：本进程监听 → find_owner 反查到自己 → ensure_free 拦截并点名占用者；
        // 释放后 find_owner 查不到、ensure_free 放行
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let owner = find_owner(port).expect("监听中的端口应能反查到占用者");
        assert_eq!(owner.pid, std::process::id());
        let e = ensure_free(port, "svc-a").unwrap_err();
        assert!(
            e.contains("启动前端口检测") && e.contains("占用") && e.contains("svc-a") && e.contains("PID"),
            "警告应含占用者信息: {e}"
        );
        drop(listener);
        assert!(find_owner(port).is_none(), "端口释放后不应再查到占用者");
        assert!(ensure_free(port, "svc-a").is_ok(), "端口空闲应放行");
    }
}
