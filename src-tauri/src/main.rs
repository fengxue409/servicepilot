//! servicepilot Tauri 后端：把核心库（store/manager/logsink）暴露为 IPC 命令。
//! 前端见 ../ui/（纯静态页面，经 window.__TAURI__.core.invoke 调用）。
//! 托盘 / 关窗最小化 / 开机自启 / 主题 见 settings.rs 与 build_tray。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod settings;
mod updater;
mod webview_watchdog;
mod window_state;

use servicepilot::manager::{Manager, RunState, ServiceKey};
use servicepilot::orchestrate;
use servicepilot::store::{unique_clone_id, Project, ServiceCfg, Store};
use servicepilot::{logsink, util};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use tauri::Emitter as _; // emit：编排步骤实时推送前端
use tauri::Manager as _; // trait 匿名引入（get_webview_window/app_handle），避免与核心库 Manager 撞名

use settings::Settings;

/// 三块状态都用 Arc 包裹：async 命令可克隆 Arc 后移入 spawn_blocking 闭包，
/// 不让 &State 引用跨 await。命令里 state.store.lock() 用法不变。
struct AppState {
    store: Arc<Mutex<Store>>,
    manager: Arc<Mutex<Manager>>,
    settings: Arc<Mutex<Settings>>,
    /// 退出保护 Job 句柄（0 = 未武装）。kill-on-close：GUI 进程死亡即整树终止全部服务。
    exit_job: AtomicIsize,
    data_dir: PathBuf,
    /// 前端心跳（渲染进程挂死自愈看门狗的数据源）
    ui_alive: Arc<webview_watchdog::UiAlive>,
}

#[derive(Serialize)]
struct SvcRow {
    proj_id: String,
    proj_name: String,
    id: String,
    name: String,
    command: String,
    workdir: String,
    env: BTreeMap<String, String>,
    state: String, // running | exited | stopped
    exit_code: Option<i32>,
    pid: Option<u32>,
    uptime: Option<i64>,
    // 以下为编辑回填所需（此前缺失导致编辑服务时端口/依赖/顺序/等待被静默清空）
    port: Option<u16>,
    depends_on: Vec<String>,
    order: i32,
    wait_secs: Option<u64>,
    build_command: String,
    build_timeout_secs: Option<u64>,
    classpath: Vec<String>,
}

#[derive(Serialize)]
struct LogChunk {
    offset: u64,
    lines: Vec<String>,
}

#[derive(Serialize)]
struct ProjectDto {
    id: String,
    name: String,
    remark: String,
    /// 绑定的工作空间（None = 未绑定）
    workdir: Option<String>,
}

#[derive(Serialize)]
struct OverviewDto {
    /// 全部项目（含暂无服务的——否则新项目在界面上不可见）
    projects: Vec<ProjectDto>,
    services: Vec<SvcRow>,
    /// 最近异常退出事件（新在前，最多 20 条）：前端对新事件弹错误告警
    crashes: Vec<CrashDto>,
}

#[derive(serde::Serialize)]
struct CrashDto {
    key: String,
    pid: u32,
    exit_code: Option<i32>,
    /// 事件时间（RFC3339，前端以此去重）
    at: String,
    /// 从 svc.log 提取的失败原因单行摘要（可能为空）
    reason: String,
}

fn key_of(s: &str) -> Result<ServiceKey, String> {
    ServiceKey::parse(s).ok_or_else(|| format!("服务地址格式应为 项目/服务，收到 \"{}\"", s))
}

/// 组装总览：项目列表 + 服务行（无服务的项目也要出现，修复「添加项目后界面上不可见」）
fn build_overview(store: &Store, mgr: &mut Manager, data_dir: &std::path::Path) -> OverviewDto {
    mgr.poll();
    let projects = store
        .data
        .projects
        .iter()
        .map(|p| ProjectDto {
            id: p.id.clone(),
            name: p.name.clone(),
            remark: p.remark.clone(),
            workdir: p.workdir.clone(),
        })
        .collect();
    let mut services = Vec::new();
    for p in &store.data.projects {
        for s in &p.services {
            let key = ServiceKey::new(&p.id, &s.id);
            let (st, exit_code, pid, uptime) = match mgr.state_of(&key) {
                Some((RunState::Running, Some(pid), Some(t))) => (
                    "running".to_string(),
                    None,
                    Some(pid),
                    Some((chrono::Local::now() - t).num_seconds()),
                ),
                Some((RunState::Exited(c), _, _)) => ("exited".to_string(), c, None, None),
                _ => ("stopped".to_string(), None, None, None),
            };
            services.push(SvcRow {
                proj_id: p.id.clone(),
                proj_name: p.name.clone(),
                id: s.id.clone(),
                name: s.name.clone(),
                command: s.command.clone(),
                workdir: s.workdir.clone(),
                env: s.env.clone(),
                state: st,
                exit_code,
                pid,
                uptime,
                port: s.port,
                depends_on: s.depends_on.clone(),
                order: s.order,
                wait_secs: s.wait_secs,
                build_command: s.build_command.clone(),
                build_timeout_secs: s.build_timeout_secs,
                classpath: s.classpath.clone(),
            });
        }
    }
    let crashes = mgr
        .crashes()
        .iter()
        .take(20)
        .map(|c| {
            let log_file = Manager::log_path(data_dir, &c.key);
            let reason = servicepilot::manager::extract_fail_reason(&log_file).unwrap_or_default();
            CrashDto {
                key: c.key.display(),
                pid: c.pid,
                exit_code: c.exit_code,
                at: c.at.to_rfc3339(),
                reason,
            }
        })
        .collect();
    OverviewDto { projects, services, crashes }
}

/// 全量总览（项目 + 服务行含运行状态），前端每 1.2s 轮询。
/// async + spawn_blocking：一键启动期间 manager 锁被长持，若此命令仍同步跑在
/// 主线程，轮询会阻塞 UI 事件循环 ⇒ 窗口未响应（卡死根因之一）。
#[tauri::command]
async fn overview(state: tauri::State<'_, AppState>) -> Result<OverviewDto, String> {
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // 配置也从磁盘刷新：CLI 的 svc add/edit 要实时反映到界面
        store.lock().unwrap().data = Store::load(&data_dir).data;
        let store = store.lock().unwrap();
        let mut mgr = mgr.lock().unwrap();
        // 与 state.json 同步：CLI 启动的服务最迟下个轮询周期出现在界面（可见可停）
        mgr.sync(&data_dir);
        Ok(build_overview(&store, &mut mgr, &data_dir))
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

#[tauri::command]
async fn svc_start(state: tauri::State<'_, AppState>, key: String) -> Result<String, String> {
    let k = key_of(&key)?;
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut mgr = mgr.lock().unwrap();
        // 先同步再启动：CLI 刚启动的同名服务立刻可见，「已在运行」判定才准确
        mgr.sync(&data_dir);
        let store = store.lock().unwrap();
        mgr.start(&store, &data_dir, &k)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

#[tauri::command]
async fn svc_stop(state: tauri::State<'_, AppState>, key: String) -> Result<String, String> {
    let k = key_of(&key)?;
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    // stop 含 taskkill 逐级兜底，可能秒级耗时，同样不能占主线程
    tauri::async_runtime::spawn_blocking(move || {
        let mut mgr = mgr.lock().unwrap();
        // 先同步再停：CLI 启动的服务无需等轮询收养即可直接停
        mgr.sync(&data_dir);
        mgr.stop(&data_dir, &k)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

#[tauri::command]
async fn svc_restart(state: tauri::State<'_, AppState>, key: String) -> Result<String, String> {
    let k = key_of(&key)?;
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut mgr = mgr.lock().unwrap();
        mgr.sync(&data_dir);
        let store = store.lock().unwrap();
        mgr.restart(&store, &data_dir, &k)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 仅启动（跳过启动前构建）：AI/脚本已 `svc build` 自行编译好的场景，或构建钩子
/// 是全量 clean package 时免 1 小时等待直接拉起
#[tauri::command]
async fn svc_start_nobuild(state: tauri::State<'_, AppState>, key: String) -> Result<String, String> {
    let k = key_of(&key)?;
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut mgr = mgr.lock().unwrap();
        mgr.sync(&data_dir);
        let store = store.lock().unwrap();
        mgr.start_skip_build(&store, &data_dir, &k)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 仅重启（跳过启动前构建）：先停旧实例再免构建拉起（编译产物已就位时用）
#[tauri::command]
async fn svc_restart_nobuild(state: tauri::State<'_, AppState>, key: String) -> Result<String, String> {
    let k = key_of(&key)?;
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut mgr = mgr.lock().unwrap();
        mgr.sync(&data_dir);
        let store = store.lock().unwrap();
        mgr.restart_skip_build(&store, &data_dir, &k)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

#[tauri::command]
fn read_log(state: tauri::State<AppState>, key: String, offset: u64) -> Result<LogChunk, String> {
    let k = key_of(&key)?;
    let path = Manager::log_path(&state.data_dir, &k);
    let (new_offset, lines) = logsink::read_since(&path, offset)?;
    Ok(LogChunk { offset: new_offset, lines })
}

/// 新建项目；可选携带工作空间目录（存在性校验后直接绑定）。返回绑定状态含 VCS 类型。
#[tauri::command]
fn add_project(
    state: tauri::State<AppState>,
    id: String,
    name: String,
    remark: String,
    workdir: Option<String>,
) -> Result<VcsInfoDto, String> {
    let id = id.trim().to_string();
    if !util::valid_id(&id) {
        return Err("项目 ID 只能包含字母/数字/下划线/连字符，长度 1~64".into());
    }
    let workdir = match workdir.map(|w| w.trim().trim_end_matches(['/', '\\']).to_string()) {
        Some(w) if !w.is_empty() => {
            if !std::path::Path::new(&w).is_dir() {
                return Err(format!("工作目录不存在: {w}"));
            }
            Some(w)
        }
        _ => None,
    };
    let mut store = state.store.lock().unwrap();
    if store.find_project(&id).is_some() {
        return Err(format!("项目 \"{}\" 已存在", id));
    }
    store.data.projects.push(Project {
        id: id.clone(),
        name: if name.trim().is_empty() { id.clone() } else { name.trim().to_string() },
        remark: remark.trim().to_string(),
        services: vec![],
        workdir: workdir.clone(),
    });
    store.save()?;
    drop(store);
    let store = state.store.lock().unwrap();
    Ok(vcs_info_of(&store, &id)?)
}

/// 新增（orig=None）或编辑（orig=Some(原ID)）服务；deps 为逗号分隔的服务 id
#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn save_service(
    state: tauri::State<AppState>,
    proj: String,
    id: String,
    name: String,
    command: String,
    workdir: String,
    env: BTreeMap<String, String>,
    orig: Option<String>,
    port: Option<u16>,
    deps: Option<String>,
    order: Option<i32>,
    wait: Option<u64>,
    build_command: Option<String>,
    build_to: Option<u64>,
    classpath: Option<Vec<String>>,
) -> Result<(), String> {
    let id = id.trim().to_string();
    let command = command.trim().to_string();
    if !util::valid_id(&id) {
        return Err("服务 ID 只能包含字母/数字/下划线/连字符，长度 1~64".into());
    }
    if command.is_empty() {
        return Err("启动命令不能为空".into());
    }
    if !workdir.trim().is_empty() && !std::path::Path::new(workdir.trim()).is_dir() {
        return Err(format!("工作目录不存在: {}", workdir.trim()));
    }
    let depends_on: Vec<String> = deps
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    for d in &depends_on {
        if !util::valid_id(d) {
            return Err(format!("依赖的服务 id \"{d}\" 含非法字符"));
        }
        if d == &id {
            return Err("服务不能依赖自己".into());
        }
    }
    let wait_secs = wait.filter(|_| port.is_some());
    let build_command = build_command.unwrap_or_default().trim().to_string();
    // 构建超时仅在配置了构建命令时生效（与 wait/port 的联动语义一致）
    let build_timeout_secs = build_to.filter(|_| !build_command.is_empty());
    let classpath: Vec<String> = classpath
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let cfg = ServiceCfg {
        id: id.clone(),
        name: if name.trim().is_empty() { id.clone() } else { name.trim().to_string() },
        command,
        workdir: workdir.trim().to_string(),
        env,
        port,
        depends_on,
        order: order.unwrap_or(0),
        wait_secs,
        build_command,
        build_timeout_secs,
        classpath,
    };
    let mut store = state.store.lock().unwrap();
    let p = store.find_project_mut(&proj).ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
    match orig {
        Some(oid) => {
            let slot = p.services.iter_mut().find(|s| s.id == oid).ok_or("原服务已被删除")?;
            *slot = cfg;
        }
        None => {
            if p.services.iter().any(|s| s.id == id) {
                return Err(format!("服务 \"{}\" 已存在", id));
            }
            p.services.push(cfg);
        }
    }
    store.save()
}

/// 扫描工作目录的 classpath 候选条目（*.jar 与 classes 目录，深度≤3，跳过
/// 点开头隐藏目录与 node_modules）。GUI「自动扫描」按钮调用，结果由前端
/// 分组勾选后填充；size/mtime 供列表对齐展示。
#[tauri::command]
fn scan_classpath(workdir: String) -> Result<Vec<servicepilot::manager::CpEntry>, String> {
    let root = std::path::PathBuf::from(workdir.trim());
    if workdir.trim().is_empty() {
        return Err("请先填写工作目录，再执行自动扫描".into());
    }
    if !root.is_dir() {
        return Err(format!("工作目录不存在: {}", workdir.trim()));
    }
    Ok(servicepilot::manager::scan_classpath(&root))
}

/// 枚举当前 TCP 监听端口及占用进程（首页「端口检测」卡）
#[tauri::command]
fn list_ports() -> Result<Vec<servicepilot::ports::PortOwner>, String> {
    servicepilot::ports::list_listening()
}

/// 强制结束一组进程（一键清理 / 手动按 PID 清理）；逐条结果供前端实时反馈
#[tauri::command]
fn kill_pids(pids: Vec<u32>) -> Result<Vec<servicepilot::ports::KillOutcome>, String> {
    // 名称由后端现查（前端只传 PID，避免篡改显示名导致确认弹窗误导）
    let owners = servicepilot::ports::list_listening().unwrap_or_default();
    let targets: Vec<(u32, String)> = pids
        .iter()
        .map(|pid| {
            let name = owners
                .iter()
                .find(|o| o.pid == *pid)
                .map(|o| o.name.clone())
                .unwrap_or_else(|| "未知进程".into());
            (*pid, name)
        })
        .collect();
    Ok(servicepilot::ports::kill_pids(&targets))
}

/// 释放指定端口（手动按端口清理）：先查监听进程再强制结束
#[tauri::command]
fn kill_port(port: u16) -> Result<Vec<servicepilot::ports::KillOutcome>, String> {
    servicepilot::ports::kill_port(port)
}

#[tauri::command]
fn delete_service(state: tauri::State<AppState>, key: String) -> Result<(), String> {
    let k = key_of(&key)?;
    {
        let mut mgr = state.manager.lock().unwrap();
        mgr.poll();
        if let Some((RunState::Running, _, _)) = mgr.state_of(&k) {
            return Err("服务正在运行，请先停止再删除".into());
        }
    }
    let mut store = state.store.lock().unwrap();
    let p = store.find_project_mut(&k.proj).ok_or_else(|| format!("未找到项目 \"{}\"", k.proj))?;
    match p.services.iter().position(|s| s.id == k.svc) {
        Some(pos) => {
            p.services.remove(pos);
            store.save()
        }
        None => Err(format!("项目 {} 下未找到服务 \"{}\"", k.proj, k.svc)),
    }
}

#[tauri::command]
fn delete_project(state: tauri::State<AppState>, id: String) -> Result<(), String> {
    let mut mgr = state.manager.lock().unwrap();
    mgr.poll();
    {
        let store = state.store.lock().unwrap();
        let Some(p) = store.find_project(&id) else {
            return Err(format!("未找到项目 \"{}\"", id));
        };
        let running: Vec<String> = p
            .services
            .iter()
            .map(|s| ServiceKey::new(&id, &s.id))
            .filter(|k| matches!(mgr.state_of(k), Some((RunState::Running, _, _))))
            .map(|k| k.display())
            .collect();
        if !running.is_empty() {
            return Err(format!("项目有运行中的服务，先停止: {}", running.join(", ")));
        }
    }
    let mut store = state.store.lock().unwrap();
    if let Some(pos) = store.data.projects.iter().position(|p| p.id == id) {
        store.data.projects.remove(pos);
    }
    store.save()
}

/// 编辑项目显示信息（名称/备注；id 不可变）
#[tauri::command]
fn edit_project(state: tauri::State<AppState>, id: String, name: String, remark: String) -> Result<(), String> {
    let mut store = state.store.lock().unwrap();
    {
        let p = store.find_project_mut(&id).ok_or_else(|| format!("未找到项目 \"{}\"", id))?;
        p.name = if name.trim().is_empty() { id.clone() } else { name.trim().to_string() };
        p.remark = remark.trim().to_string();
    }
    store.save()
}

/// 克隆项目（含全部服务）：id 排除按 -copy 规则生成，名称加「副本」，运行态不复制。
/// 返回新项目 id，前端据此刷新/定位。
#[tauri::command]
fn clone_project(state: tauri::State<AppState>, id: String, new_id: Option<String>) -> Result<String, String> {
    let mut store = state.store.lock().unwrap();
    let src = store.find_project(&id).cloned().ok_or_else(|| format!("未找到项目 \"{}\"", id))?;
    let ids: Vec<String> = store.data.projects.iter().map(|p| p.id.clone()).collect();
    let new_id = new_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| unique_clone_id(&ids, &src.id));
    if !util::valid_id(&new_id) {
        return Err("新项目 ID 只能包含字母/数字/下划线/连字符，长度 1~64".into());
    }
    if store.find_project(&new_id).is_some() {
        return Err(format!("项目 \"{}\" 已存在", new_id));
    }
    let mut np = src.clone();
    np.id = new_id.clone();
    np.name = format!("{} 副本", src.name);
    store.data.projects.push(np);
    store.save()?;
    Ok(new_id)
}

/// 克隆服务：同上，id 在项目内唯一。返回 新项目/新服务 键。
#[tauri::command]
fn clone_service(state: tauri::State<AppState>, key: String, new_id: Option<String>) -> Result<String, String> {
    let k = key_of(&key)?;
    let mut store = state.store.lock().unwrap();
    let new_key;
    {
        let proj = store
            .find_project_mut(&k.proj)
            .ok_or_else(|| format!("未找到项目 \"{}\"", k.proj))?;
        let src = proj
            .services
            .iter()
            .find(|s| s.id == k.svc)
            .cloned()
            .ok_or_else(|| format!("项目 {} 下未找到服务 \"{}\"", k.proj, k.svc))?;
        let ids: Vec<String> = proj.services.iter().map(|s| s.id.clone()).collect();
        let new_id = new_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| unique_clone_id(&ids, &src.id));
        if !util::valid_id(&new_id) {
            return Err("新服务 ID 只能包含字母/数字/下划线/连字符，长度 1~64".into());
        }
        if ids.iter().any(|s| s == &new_id) {
            return Err(format!("服务 \"{}\" 已存在", new_id));
        }
        let mut cfg = src.clone();
        cfg.id = new_id.clone();
        cfg.name = format!("{} 副本", src.name);
        proj.services.push(cfg);
        new_key = ServiceKey::new(&k.proj, &new_id).display();
    }
    store.save()?;
    Ok(new_key)
}

/// 上移/下移服务：交换相邻声明位置并归一 order，界面顺序与启动顺序同步
#[tauri::command]
fn move_service(state: tauri::State<AppState>, key: String, dir: String) -> Result<(), String> {
    let k = key_of(&key)?;
    let up = match dir.as_str() {
        "up" => true,
        "down" => false,
        _ => return Err("方向只支持 up/down".into()),
    };
    state.store.lock().unwrap().move_service(&k.proj, &k.svc, up)
}

/// 拖动排序：服务移到同项目内目标下标（移除后语义，越界收敛），order 归一
#[tauri::command]
fn move_service_index(state: tauri::State<AppState>, key: String, index: usize) -> Result<(), String> {
    let k = key_of(&key)?;
    state.store.lock().unwrap().move_service_to(&k.proj, &k.svc, index)
}

/// 拖动排序：项目移到目标下标（移除后语义，越界收敛）
#[tauri::command]
fn move_project_index(state: tauri::State<AppState>, id: String, index: usize) -> Result<(), String> {
    state.store.lock().unwrap().move_project_to(&id, index)
}

/// 项目一键启动（依赖顺序 + 端口就绪 + 失败回滚）。
#[derive(Serialize)]
struct OrchOut {
    ok: bool,
    lines: Vec<String>,
}

/// 一键启动：耗时可能 30~90s（逐服务端口就绪等待）。
/// ★ 卡死根因修复：Tauri 2 同步命令的函数体在主线程（IPC 分发处）内联执行，
///   旧版 fn proj_start 的 sleep/端口等待全在 UI 事件循环上跑 ⇒ 窗口「未响应」。
///   现改 async + spawn_blocking：编排移入阻塞线程池；store 锁只短暂持有
///   （克隆 Project 即释放），manager 锁保持全程（状态一致性）。
///   每步经 `proj://step` 事件实时推送前端，等待期可见进度。
#[tauri::command]
async fn proj_start(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    proj: String,
) -> Result<OrchOut, String> {
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut mgr = mgr.lock().unwrap();
        // 先同步：CLI 启动的服务尚未收养时，一键启动的端口预检会误报占用
        mgr.sync(&data_dir);
        // store 锁：只覆盖查表克隆，绝不在编排期间持有
        let proj_obj = {
            let store = store.lock().unwrap();
            store.find_project(&proj).cloned()
        }
        .ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
        let mut lines: Vec<String> = Vec::new();
        let r = orchestrate::start_project(&mut mgr, &data_dir, &proj_obj, |e| {
            if !e.tick {
                lines.push(e.step.line()); // 总结收集只留里程碑，心跳不入档
            }
            let _ = app.emit("proj://step", e.text()); // [d/t] 进度 / (pct%) 心跳实时推送
        });
        let ok = r.is_ok();
        lines.push(r.unwrap_or_else(|s| s)); // 总结行放最后
        Ok(OrchOut { ok, lines })
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 一键停止（依赖逆序）：taskkill 逐个停，秒级耗时，同样移出主线程
#[tauri::command]
async fn proj_stop(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    proj: String,
) -> Result<OrchOut, String> {
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut mgr = mgr.lock().unwrap();
        mgr.sync(&data_dir);
        let proj_obj = {
            let store = store.lock().unwrap();
            store.find_project(&proj).cloned()
        }
        .ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
        let mut lines: Vec<String> = Vec::new();
        let summary = orchestrate::stop_project(&mut mgr, &data_dir, &proj_obj, |e| {
            lines.push(e.step.line());
            let _ = app.emit("proj://step", e.text());
        });
        lines.push(summary);
        Ok(OrchOut { ok: true, lines })
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 工作空间绑定状态 + 版本控制类型
#[derive(Serialize)]
struct VcsInfoDto {
    proj: String,
    workdir: Option<String>,
    /// "git" | "svn" | null（已绑定但未检测到版本控制）
    vcs: Option<String>,
}

fn vcs_info_of(store: &Store, proj: &str) -> Result<VcsInfoDto, String> {
    let p = store.find_project(proj).ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
    let vcs = p.workdir.as_deref().and_then(|d| servicepilot::vcs::detect(std::path::Path::new(d)));
    Ok(VcsInfoDto { proj: proj.to_string(), workdir: p.workdir.clone(), vcs: vcs.map(String::from) })
}

/// 绑定/切换工作空间：目录必须存在；返回绑定后的状态（含检测到的 VCS 类型）
#[tauri::command]
async fn bind_workspace(state: tauri::State<'_, AppState>, proj: String, path: String) -> Result<VcsInfoDto, String> {
    let store = state.store.clone();
    let dir = path.trim().trim_end_matches(['/', '\\']).to_string();
    let proj_for_task = proj.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if dir.is_empty() {
            return Err("工作目录不能为空".into());
        }
        let p = std::path::Path::new(&dir);
        if !p.is_dir() {
            return Err(format!("目录不存在: {dir}"));
        }
        let mut store = store.lock().unwrap();
        let proj_obj = store
            .find_project_mut(&proj_for_task)
            .ok_or_else(|| format!("未找到项目 \"{}\"", proj_for_task))?;
        proj_obj.workdir = Some(dir.clone());
        store.save()?;
        drop(store);
        Ok(())
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))??;
    let store = state.store.lock().unwrap();
    let info = vcs_info_of(&store, &proj)?;
    Ok(info)
}

/// 解除工作空间绑定
#[tauri::command]
async fn unbind_workspace(state: tauri::State<'_, AppState>, proj: String) -> Result<VcsInfoDto, String> {
    let store = state.store.clone();
    let proj_for_task = proj.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut store = store.lock().unwrap();
        let proj_obj = store
            .find_project_mut(&proj_for_task)
            .ok_or_else(|| format!("未找到项目 \"{}\"", proj_for_task))?;
        if proj_obj.workdir.is_none() {
            return Err("该项目未绑定工作空间".to_string());
        }
        proj_obj.workdir = None;
        store.save()
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))??;
    let store = state.store.lock().unwrap();
    Ok(vcs_info_of(&store, &proj)?)
}

/// 只做目录→VCS 类型检测（绑定前预览用），不改配置
#[tauri::command]
async fn vcs_detect(path: String) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        Ok(servicepilot::vcs::detect(std::path::Path::new(path.trim())).map(String::from))
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 查询绑定状态（页面加载时逐项目刷新）
#[tauri::command]
async fn vcs_info(state: tauri::State<'_, AppState>, proj: String) -> Result<VcsInfoDto, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let store = store.lock().unwrap();
        vcs_info_of(&store, &proj)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 提交历史（含作者/时间/提交信息/变更文件列表）。两种 VCS 行为一致。
#[tauri::command]
async fn vcs_log(state: tauri::State<'_, AppState>, proj: String, limit: Option<u32>) -> Result<Vec<servicepilot::vcs::CommitEntry>, String> {
    let store = state.store.clone();
    let limit = limit.unwrap_or(20).clamp(1, 100);
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            let p = store.find_project(&proj).ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
            match (&p.workdir, p.workdir.as_deref().and_then(|d| servicepilot::vcs::detect(std::path::Path::new(d)))) {
                (Some(d), Some(v)) => (d.clone(), v.to_string()),
                (Some(_), None) => return Err("工作目录未检测到 Git/SVN 仓库（.git 或 .svn）".to_string()),
                (None, _) => return Err("项目未绑定工作空间，请先在「编辑项目」中绑定".to_string()),
            }
        };
        servicepilot::vcs::log(std::path::Path::new(&dir), &vcs, limit)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 待提交（未提交）变更列表。两种 VCS 行为一致。
/// 解析项目绑定的工作目录与 VCS 类型（vcs_* 命令共用）
fn vcs_dir_of(store: &Store, proj: &str) -> Result<(String, String), String> {
    let p = store.find_project(proj).ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
    match (&p.workdir, p.workdir.as_deref().and_then(|d| servicepilot::vcs::detect(std::path::Path::new(d)))) {
        (Some(d), Some(v)) => Ok((d.clone(), v.to_string())),
        (Some(_), None) => Err("工作目录未检测到 Git/SVN 仓库（.git 或 .svn）".to_string()),
        (None, _) => Err("项目未绑定工作空间，请先在「编辑项目」中绑定".to_string()),
    }
}

#[tauri::command]
async fn vcs_status(state: tauri::State<'_, AppState>, proj: String) -> Result<Vec<servicepilot::vcs::FileChange>, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        servicepilot::vcs::status(std::path::Path::new(&dir), &vcs)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 忽略文件在线编辑：读取（文件不存在返回空内容）
#[derive(Serialize)]
struct VcsIgnoreDto {
    proj: String,
    file: String,
    content: String,
}

#[tauri::command]
async fn vcs_ignore_read(state: tauri::State<'_, AppState>, proj: String) -> Result<VcsIgnoreDto, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        let file = servicepilot::vcs::ignore_file_name(&vcs)?.to_string();
        let content = servicepilot::vcs::read_ignore(std::path::Path::new(&dir), &vcs)?;
        Ok(VcsIgnoreDto { proj, file, content })
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 忽略文件在线编辑：保存（写入后规则在下一次加载变更列表时自动生效）
#[tauri::command]
async fn vcs_ignore_save(
    state: tauri::State<'_, AppState>,
    proj: String,
    content: String,
) -> Result<(), String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        servicepilot::vcs::write_ignore(std::path::Path::new(&dir), &vcs, &content)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 右键「排除此文件」：把规则（精确/模糊均可，前端构造）追加进忽略文件并立即生效
#[tauri::command]
async fn vcs_ignore_exclude(
    state: tauri::State<'_, AppState>,
    proj: String,
    pattern: String,
) -> Result<String, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        let file = servicepilot::vcs::ignore_file_name(&vcs)?.to_string();
        let added = servicepilot::vcs::append_ignore(std::path::Path::new(&dir), &vcs, &pattern)?;
        Ok(if added {
            format!("已加入 {file}：{pattern}")
        } else {
            "该规则已存在，无需重复添加".to_string()
        })
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 选择性提交（含可选推送）：files=勾选的路径；push 仅 Git 生效。
#[tauri::command]
async fn vcs_commit(
    state: tauri::State<'_, AppState>,
    proj: String,
    files: Vec<String>,
    message: String,
    push: bool,
) -> Result<String, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            let p = store.find_project(&proj).ok_or_else(|| format!("未找到项目 \"{}\"", proj))?;
            match (&p.workdir, p.workdir.as_deref().and_then(|d| servicepilot::vcs::detect(std::path::Path::new(d)))) {
                (Some(d), Some(v)) => (d.clone(), v.to_string()),
                (Some(_), None) => return Err("工作目录未检测到 Git/SVN 仓库（.git 或 .svn）".to_string()),
                (None, _) => return Err("项目未绑定工作空间，请先在「编辑项目」中绑定".to_string()),
            }
        };
        servicepilot::vcs::commit(std::path::Path::new(&dir), &vcs, &files, &message, push)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 读取设置（前端启动时拉一次，之后用 set_settings 增量改）
#[tauri::command]
fn get_settings(state: tauri::State<AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

/// 保存设置并应用副作用：开机自启写注册表、原生窗口主题跟随、退出保护运行时武装
#[tauri::command]
fn set_settings(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    new: Settings,
) -> Result<Settings, String> {
    let mut s = new;
    if s.theme != "dark" && s.theme != "light" {
        s.theme = "dark".into();
    }
    s.log_font_size = settings::clamp_log_font_size(s.log_font_size);
    {
        let cur = state.settings.lock().unwrap();
        if cur.auto_start != s.auto_start {
            s.apply_autostart()?;
        }
        // 退出保护运行时开启：立即武装（关闭无法从已挂入的 Job 摘除进程，重启应用后完全解除）
        if s.kill_on_exit && !cur.kill_on_exit && state.exit_job.load(Ordering::SeqCst) == 0 {
            let job = state.manager.lock().unwrap().arm_exit_job();
            state.exit_job.store(job, Ordering::SeqCst);
        }
    }
    s.save(&state.data_dir)?;
    if let Some(w) = app.get_webview_window("main") {
        let t = if s.theme == "light" { tauri::Theme::Light } else { tauri::Theme::Dark };
        let _ = w.set_theme(Some(t));
    }
    *state.settings.lock().unwrap() = s.clone();
    Ok(s)
}

fn main() {
    // 自更新重启接力：旧实例刚交换完 exe 拉起本进程，给它一拍时间完成退出
    //（托盘图标/退出清扫/端口释放），避免两代进程短暂并存争抢资源
    if std::env::var("SP_UPDATE_RELAUNCH").as_deref() == Ok("1") {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    // 上次自更新遗留的 *.exe.old（运行中的 exe 只能改名不能删除，这里收尾）
    updater::clean_old_exe();
    let data_dir = util::data_dir();
    let store = Store::load(&data_dir);
    if let Some(w) = &store.warning {
        eprintln!("[ServicePilot] {}", w);
    }
    let (cfg, sw) = Settings::load(&data_dir);
    if let Some(w) = sw {
        eprintln!("[ServicePilot] {}", w);
    }
    let mut manager = Manager::new();
    for a in manager.reattach(&data_dir) {
        eprintln!("[ServicePilot] {}", a);
    }
    // 「退出时终止所有服务」：启动时按设置武装 kill-on-close Job。
    // GUI 自身挂入后，之后 spawn 的服务进程自动继承；崩溃/强杀等异常退出由 OS 兜底。
    let exit_job = if cfg.kill_on_exit {
        let job = manager.arm_exit_job();
        if job != 0 {
            eprintln!("[ServicePilot] 退出保护已武装（kill-on-close Job）：应用退出时将终止全部服务");
        } else {
            eprintln!("[ServicePilot] 退出保护武装失败，将仅依赖正常退出清扫");
        }
        job
    } else {
        0
    };
    let app_state = AppState {
        store: Arc::new(Mutex::new(store)),
        manager: Arc::new(Mutex::new(manager)),
        settings: Arc::new(Mutex::new(cfg)),
        exit_job: AtomicIsize::new(exit_job),
        data_dir: data_dir.clone(),
        ui_alive: Arc::new(webview_watchdog::UiAlive::new()),
    };
    tauri::Builder::default()
        .manage(app_state)
        .setup(|app| {
            build_tray(app)?;
            // 本机 IPC 服务：CLI（尤其 AI 沙箱等受限终端）把 start/stop/restart
            // 转交本 GUI 代执行——GUI spawn 的服务不受宿主 kill-on-close Job 影响，
            // 且状态/日志天然在本进程内实时可见。监听 127.0.0.1 随机端口 +
            // 数据目录内令牌文件双重限定
            {
                let st = app.state::<AppState>();
                let dstore = st.store.clone();
                let dmgr = st.manager.clone();
                let ddir = st.data_dir.clone();
                let ipc_dir = ddir.clone();
                let dispatch = move |op: &str, key: &str| -> Result<String, String> {
                    match op {
                        "ping" => Ok(format!("pong v{}", env!("CARGO_PKG_VERSION"))),
                        "start" | "stop" | "restart" | "start-nobuild" | "restart-nobuild" => {
                            let k = ServiceKey::parse(key)
                                .ok_or_else(|| format!("服务地址格式应为 项目/服务，收到 \"{key}\""))?;
                            // CLI 可能改过 config.json（svc add/edit），先从磁盘刷新
                            dstore.lock().unwrap().data = Store::load(&ipc_dir).data;
                            let mut mgr = dmgr.lock().unwrap();
                            mgr.sync(&ipc_dir);
                            match op {
                                "stop" => mgr.stop(&ipc_dir, &k),
                                _ => {
                                    let store = dstore.lock().unwrap();
                                    match op {
                                        "start" => mgr.start(&store, &ipc_dir, &k),
                                        "restart" => mgr.restart(&store, &ipc_dir, &k),
                                        // CLI --no-build：AI/脚本自行编译好后免构建拉起
                                        "start-nobuild" => mgr.start_skip_build(&store, &ipc_dir, &k),
                                        _ => mgr.restart_skip_build(&store, &ipc_dir, &k),
                                    }
                                }
                            }
                        }
                        "start-project" | "stop-project" => {
                            dstore.lock().unwrap().data = Store::load(&ipc_dir).data;
                            let mut mgr = dmgr.lock().unwrap();
                            mgr.sync(&ipc_dir);
                            let proj_obj = dstore
                                .lock()
                                .unwrap()
                                .find_project(key)
                                .cloned()
                                .ok_or_else(|| format!("未找到项目 \"{key}\""))?;
                            let mut lines: Vec<String> = Vec::new();
                            if op == "start-project" {
                                let r = orchestrate::start_project(&mut mgr, &ipc_dir, &proj_obj, |_| {});
                                lines.push(r.unwrap_or_else(|s| s));
                            } else {
                                let summary =
                                    orchestrate::stop_project(&mut mgr, &ipc_dir, &proj_obj, |e| lines.push(e.step.line()));
                                lines.push(summary);
                            }
                            Ok(lines.join("\n"))
                        }
                        other => Err(format!("未知操作 \"{other}\"")),
                    }
                };
                if let Err(e) = servicepilot::ipc::serve(&ddir, std::sync::Arc::new(dispatch)) {
                    eprintln!("[ServicePilot] IPC 服务启动失败（CLI 将走本地直启）: {e}");
                }
            }
            // 恢复上次窗口位置/尺寸/最大化（多显示器失效时自动回退居中）
            if let Some(w) = app.get_webview_window("main") {
                window_state::restore(&w, &app.state::<AppState>().data_dir);
            }
            // WebView2 渲染进程挂死看门狗：窗口可见但心跳长时间缺失时自动重载主视图，
            // 消除「长时间运行后界面黑屏只能重启」的问题（详见 webview_watchdog 模块注释）
            let ui_alive = app.state::<AppState>().ui_alive.clone();
            let data_dir = app.state::<AppState>().data_dir.clone();
            let watchdog = Arc::new(webview_watchdog::Watchdog::new(ui_alive, data_dir));
            let handle = app.handle().clone();
            std::thread::spawn(move || watchdog.run(handle));
            Ok(())
        })
        .on_window_event(|window, event| {
            // 关闭窗口 → 最小化到托盘（可在设置中关闭此行为）
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let to_tray = window
                        .app_handle()
                        .state::<AppState>()
                        .settings
                        .lock()
                        .unwrap()
                        .close_to_tray;
                    // 窗口几何在此刻仍可读：无论随后隐藏还是退出，都先落盘
                    if let Some(wv) = window.app_handle().get_webview_window("main") {
                        if let Some(st) = window_state::capture(&wv) {
                            let _ = window_state::save(&window.app_handle().state::<AppState>().data_dir, &st);
                        }
                    }
                    if to_tray {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            overview,
            svc_start,
            svc_stop,
            svc_restart,
            svc_start_nobuild,
            svc_restart_nobuild,
            read_log,
            add_project,
            edit_project,
            save_service,
            delete_service,
            scan_classpath,
            list_ports,
            kill_pids,
            kill_port,
            delete_project,
            clone_project,
            clone_service,
            move_service,
            move_service_index,
            move_project_index,
            proj_start,
            proj_stop,
            bind_workspace,
            unbind_workspace,
            vcs_detect,
            vcs_info,
            vcs_log,
            vcs_status,
            vcs_commit,
            get_settings,
            set_settings,
            ui_heartbeat,
            app_version,
            check_update,
            perform_update,
            update_progress,
            vcs_ignore_read,
            vcs_ignore_save,
            vcs_ignore_exclude
        ])
        .build(tauri::generate_context!())
        .expect("ServicePilot 管理台运行失败")
        .run(|app, event| {
            // 中央退出钩子：托盘退出、关闭窗口退出、代码内 exit 都会触发。
            // 设置开启时显式清扫全部运行中服务（异常退出的兜底由 kill-on-close Job 承担）。
            if let tauri::RunEvent::ExitRequested { .. } = event {
                // 托盘退出路径窗口是隐藏的（不走 CloseRequested），在此兜底保存窗口状态
                if let Some(w) = app.get_webview_window("main") {
                    if let Some(st) = window_state::capture(&w) {
                        let _ = window_state::save(&app.state::<AppState>().data_dir, &st);
                    }
                }
                sweep_on_exit(app);
            }
        });
}

/// 退出清扫：按设置逐个停止全部运行中服务。幂等（重复触发时后续为空操作）。
fn sweep_on_exit(app: &tauri::AppHandle) {
    static SWEPT: AtomicBool = AtomicBool::new(false);
    if SWEPT.swap(true, Ordering::SeqCst) {
        return;
    }
    let state = app.state::<AppState>();
    let enabled = state.settings.lock().unwrap().kill_on_exit;
    if !enabled {
        return;
    }
    let mut mgr = state.manager.lock().unwrap();
    let (stopped, errs) = mgr.stop_all(&state.data_dir);
    if stopped > 0 || !errs.is_empty() {
        eprintln!(
            "[ServicePilot] 退出清扫：停止 {} 个服务{}",
            stopped,
            if errs.is_empty() { String::new() } else { format!("（失败: {}）", errs.join("; ")) }
        );
    }
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 前端存活心跳：页面可见时由 app.js 定时调用；看门狗据此判定渲染进程是否挂死
#[tauri::command]
fn ui_heartbeat(state: tauri::State<AppState>) {
    state.ui_alive.beat();
}

/// 应用版本号（来自 Cargo.toml，侧栏左下角展示）
#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// 检查更新：GitHub Releases 最新版本与当前比较（私有仓库需设置中配 Token）
#[tauri::command]
fn check_update(state: tauri::State<AppState>) -> Result<updater::UpdateInfo, String> {
    let token = state.settings.lock().unwrap().github_token.trim().to_string();
    updater::check(env!("CARGO_PKG_VERSION"), &token)
}

/// 执行更新：下载安装包→解压→原地交换→拉起新实例；本进程随后退出。
/// async + spawn_blocking：下载分钟级耗时，同步命令会占死主线程，
/// 前端 update_progress 轮询命令就永远轮不到执行。
#[tauri::command]
async fn perform_update(app: tauri::AppHandle, state: tauri::State<'_, AppState>) -> Result<String, String> {
    let token = state.settings.lock().unwrap().github_token.trim().to_string();
    let ver = tauri::async_runtime::spawn_blocking(move || updater::perform(&token, env!("CARGO_PKG_VERSION")))
        .await
        .map_err(|e| format!("后台任务失败: {e}"))??;
    // 拉起新实例再退出：SP_UPDATE_RELAUNCH 让新实例先睡一拍，等旧进程退出
    // 释放单实例资源（托盘图标/端口/文件锁）后再继续初始化
    if let Ok(cur) = std::env::current_exe() {
        let _ = std::process::Command::new(&cur)
            .env("SP_UPDATE_RELAUNCH", "1")
            .spawn();
    }
    app.exit(0);
    Ok(ver)
}

/// 更新进度快照（前端 400ms 轮询；phase 见 updater::UpdateProgress）
#[tauri::command]
fn update_progress() -> updater::UpdateProgress {
    updater::progress()
}

/// 系统托盘：左键显示主窗口，右键菜单（打开主界面 / 退出应用）
fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let open = MenuItem::with_id(app, "open", "打开主界面", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出应用", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;

    TrayIconBuilder::with_id("sp-tray")
        .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?.clone())
        .tooltip("ServicePilot 管理台")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "open" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use servicepilot::store::ConfigData;

    /// 回归：无服务的项目也必须出现在总览里（修复「添加项目界面不可见」）
    #[test]
    fn empty_service_project_still_listed() {
        let mut store = Store { path: PathBuf::from("unused"), data: ConfigData::default(), warning: None };
        store.data.projects.push(Project {
            id: "app1".into(),
            name: "演示应用".into(),
            remark: String::new(),
            services: vec![],
            workdir: None,
        });
        store.data.projects.push(Project {
            id: "demo".into(),
            name: "演示".into(),
            remark: String::new(),
            services: vec![ServiceCfg {
                id: "web".into(),
                name: "前端".into(),
                command: "node x.js".into(),
                workdir: String::new(),
                env: Default::default(),
                port: None,
                depends_on: vec![],
                order: 0,
                wait_secs: None,
                build_command: String::new(),
                build_timeout_secs: None,
                classpath: vec![],
            }],
            workdir: None,
        });
        let mut mgr = Manager::new();
        let ov = build_overview(&store, &mut mgr, &std::env::temp_dir());
        assert_eq!(ov.projects.len(), 2, "空服务项目也必须出现在项目列表");
        assert!(ov.crashes.is_empty(), "无崩溃时应返回空事件列表");
        assert!(ov.projects.iter().any(|p| p.id == "app1"));
        assert_eq!(ov.services.len(), 1, "只有 demo 项目的服务产生服务行");
        assert_eq!(ov.services[0].proj_id, "demo");
    }
}
