//! servicepilot Tauri 后端：把核心库（store/manager/logsink）暴露为 IPC 命令。
//! 前端见 ../ui/（纯静态页面，经 window.__TAURI__.core.invoke 调用）。
//! 托盘 / 关窗最小化 / 开机自启 / 主题 见 settings.rs 与 build_tray。
//!
//! 合并版单文件入口：本 exe 同时承载 CLI 与 GUI，按参数分流——
//! 无参数 / `gui` = 图形管理台；`cli` = 交互式 REPL；其余参数 = 一次性 CLI 子命令。
//! CLI 实现在核心库 lib::cli，与独立 CLI 构建（src/main.rs）共用同一代码路径。
//!
//! release 为 windows 子系统：双击/自启/更新接力零 CMD 窗口。CLI 模式由
//! lib::cli::prepare_console 按需 AttachConsole 补齐标准句柄（bash/程序化调用
//! 传入的管道句柄不受影响；PowerShell 终端输出可见；cmd 下不等待完成，脚本
//! 取退出码请用 `start /wait /b`）。debug 构建仍为控制台子系统便于开发调试。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod crash;
mod gitbash;
mod settings;
mod startup;
mod term;
mod termpath;
mod updater;
mod webview_watchdog;
mod window_state;

use servicepilot::manager::{Manager, RunState, ServiceKey};
use servicepilot::orchestrate;
use servicepilot::store::{unique_clone_id, Project, ServiceCfg, Store};
use servicepilot::{activity, logsink, util};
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
    /// 终端会话集线器（多终端命令代理执行；输出收尾线程经同一把锁写历史）
    term: Arc<Mutex<term::TermHub>>,
    /// 退出保护 Job 句柄（0 = 未武装）。kill-on-close：GUI 进程死亡即整树终止全部服务。
    exit_job: AtomicIsize,
    data_dir: PathBuf,
    /// 上一次成功采集的总览快照：启动前构建/端口等待期间 Manager 锁被长持，
    /// 轮询走「快照 + 进行中标记」回放，保证界面状态持续刷新（不阻塞、不跳变）
    last_overview: Arc<Mutex<Option<OverviewDto>>>,
    /// 前端心跳（渲染进程挂死自愈看门狗的数据源）
    ui_alive: Arc<webview_watchdog::UiAlive>,
    /// 反向代理引擎（独立 tokio 运行时；监听器配置随 store 保存，启停经 apply 对齐）
    proxy: Arc<servicepilot::proxy::ProxyEngine>,
}

#[derive(Serialize, Clone)]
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
    /// 进行中阶段："" | "building"（启动前构建）| "starting"（启动中）。
    /// 非空时前端把「启动」换成可用的「停止」——此时 state 仍是 stopped，
    /// 进程尚未拉起，但任务必须能被终止
    phase: String,
}

#[derive(Serialize, Clone)]
struct LogChunk {
    offset: u64,
    lines: Vec<String>,
}

#[derive(Serialize, Clone)]
struct ProjectDto {
    id: String,
    name: String,
    remark: String,
    /// 绑定的工作空间（None = 未绑定）
    workdir: Option<String>,
}

#[derive(Serialize, Clone)]
struct OverviewDto {
    /// 全部项目（含暂无服务的——否则新项目在界面上不可见）
    projects: Vec<ProjectDto>,
    services: Vec<SvcRow>,
    /// 最近异常退出事件（新在前，最多 20 条）：前端对新事件弹错误告警
    crashes: Vec<CrashDto>,
}

#[derive(serde::Serialize, Clone)]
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

/// 进行中阶段字符串（"" = 空闲）；前端据此渲染「构建中/启动中 + 可用的停止按钮」
fn phase_str(key: &str) -> String {
    activity::phase_of(key).map(|p| p.as_str().to_string()).unwrap_or_default()
}

/// 把进行中标记合并进总览行（快照回放与实时采集共用；先清空避免任务结束后残留）
fn apply_activity(ov: &mut OverviewDto) {
    let active = activity::snapshot();
    for row in ov.services.iter_mut() {
        row.phase.clear();
    }
    for (key, phase) in active {
        if let Some(row) = ov
            .services
            .iter_mut()
            .find(|r| format!("{}/{}", r.proj_id, r.id) == key)
        {
            row.phase = phase.as_str().to_string();
        }
    }
}

/// 无快照兜底：直接从磁盘配置构造（全部按已停止呈现，再叠加进行中标记）。
/// 只读 config.json，不碰 store/manager 锁，构建期间同样安全
fn overview_from_store(store: &Store) -> OverviewDto {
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
            services.push(SvcRow {
                proj_id: p.id.clone(),
                proj_name: p.name.clone(),
                id: s.id.clone(),
                name: s.name.clone(),
                command: s.command.clone(),
                workdir: s.workdir.clone(),
                env: s.env.clone(),
                state: "stopped".into(),
                exit_code: None,
                pid: None,
                uptime: None,
                port: s.port,
                depends_on: s.depends_on.clone(),
                order: s.order,
                wait_secs: s.wait_secs,
                build_command: s.build_command.clone(),
                build_timeout_secs: s.build_timeout_secs,
                classpath: s.classpath.clone(),
                phase: String::new(),
            });
        }
    }
    OverviewDto { projects, services, crashes: Vec::new() }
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
                phase: phase_str(&key.display()),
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
/// **绝不等锁**：启动前构建/端口等待期间 Manager 锁被启动线程长持（可达数分钟），
/// 阻塞等锁会让整个轮询卡死——界面进不了「构建中」，启动按钮也就永远停在可用态。
/// 抢到锁走实时采集；抢不到则回放上次快照并叠加进行中标记，轮询始终即时返回。
/// 锁序固定为 Manager → Store（与 svc_start 一致），避免两端交叉持有。
#[tauri::command]
async fn overview(state: tauri::State<'_, AppState>) -> Result<OverviewDto, String> {
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    let cache = state.last_overview.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<OverviewDto, String> {
        let Ok(mut m) = mgr.try_lock() else {
            let mut ov = match cache.lock().unwrap().clone() {
                Some(o) => o,
                None => overview_from_store(&Store::load(&data_dir)),
            };
            apply_activity(&mut ov);
            return Ok(ov);
        };
        // 配置从磁盘刷新：CLI 的 svc add/edit 要实时反映到界面
        store.lock().unwrap().data = Store::load(&data_dir).data;
        let s = store.lock().unwrap();
        // 与 state.json 同步：CLI 启动的服务最迟下个轮询周期出现在界面（可见可停）
        m.sync(&data_dir);
        let mut ov = build_overview(&s, &mut m, &data_dir);
        drop(s);
        apply_activity(&mut ov);
        *cache.lock().unwrap() = Some(ov.clone());
        Ok(ov)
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
    // 进行中（启动前构建/启动中）时没有可停的进程条目，且 Manager 锁正被启动线程持有。
    // 必须走取消通路：发取消信号 + 结束构建进程树，否则 stop 会一直等到构建结束。
    if let Some(msg) = activity::cancel_if_active(&k.display()) {
        return Ok(msg);
    }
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

/// 强制全量构建（忽略增量构建缓存）：怀疑缓存误判或产物被外部改动时用。
/// 与 CLI `svc build --full` 同通路：运行中拒绝、同服务构建互斥、输出进服务日志；
/// 期间登记「构建中」阶段供界面展示（可点「停止」终止）。
#[tauri::command]
async fn svc_build_full(state: tauri::State<'_, AppState>, key: String) -> Result<String, String> {
    let k = key_of(&key)?;
    let store = state.store.clone();
    let mgr = state.manager.clone();
    let data_dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut m = mgr.lock().unwrap();
        m.sync(&data_dir);
        let cfg = {
            let store = store.lock().unwrap();
            let proj = store
                .find_project(&k.proj)
                .ok_or_else(|| format!("未找到项目 \"{}\"", k.proj))?;
            proj.services
                .iter()
                .find(|s| s.id == k.svc)
                .cloned()
                .ok_or_else(|| format!("项目 {} 下未找到服务 \"{}\"", k.proj, k.svc))?
        };
        if cfg.build_command.trim().is_empty() {
            return Err("未配置构建命令（编辑服务设置构建命令）".into());
        }
        // devtools 冲突规避：与 CLI svc build 同规则
        if matches!(m.state_of(&k), Some((RunState::Running, _, _))) {
            return Err("服务正在运行，拒绝构建——请先停止，或用重启（先停后构建再启动）".into());
        }
        let wd = if !cfg.workdir.trim().is_empty() {
            let wd = PathBuf::from(cfg.workdir.trim());
            if !wd.is_dir() {
                return Err(format!("工作目录不存在: {}", wd.display()));
            }
            Some(wd)
        } else {
            None
        };
        let log_file = Manager::log_path(&data_dir, &k);
        if let Some(parent) = log_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _phase = activity::guard(&k.display(), activity::Phase::Building);
        match servicepilot::manager::run_build_ex(&cfg, wd.as_deref(), &log_file, Some(&k), true) {
            Ok(o) => Ok(format!("全量构建完成（耗时 {} 秒），日志: {}", o.secs, log_file.display())),
            Err(e) => Err(e),
        }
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
        proxy_listeners: Vec::new(),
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
    store.save()?;
    drop(store);
    // 删除项目必须同步引擎快照，否则监听器会继续占用端口直到重启
    state.proxy.apply(proxy_snapshot(&state.store.lock().unwrap()));
    state.proxy.history_clear(&id);
    Ok(())
}

/// 编辑项目（名称/备注/ID）。ID 变更时要求项目内无运行中服务（与删除一致），
/// 日志目录 <data>/logs/<旧id> 随改迁移以保留历史。
#[tauri::command]
fn edit_project(
    state: tauri::State<AppState>,
    id: String,
    new_id: Option<String>,
    name: String,
    remark: String,
) -> Result<(), String> {
    let nid = new_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let rename = nid.as_deref().is_some_and(|n| n != id);
    // 锁序与 delete_project 一致（mgr → store）；mgr 锁持有到函数结束，
    // 运行中检查与落库之间不容插入 start
    let mut mgr = state.manager.lock().unwrap();
    mgr.poll();
    if rename {
        let n = nid.as_ref().unwrap();
        if !util::valid_id(n) {
            return Err("项目 ID 只能包含字母/数字/下划线/连字符，长度 1~64".into());
        }
        let store = state.store.lock().unwrap();
        if store.find_project(n).is_some() {
            return Err(format!("项目 \"{}\" 已存在", n));
        }
        let running: Vec<String> = store
            .find_project(&id)
            .ok_or_else(|| format!("未找到项目 \"{}\"", id))?
            .services
            .iter()
            .map(|s| ServiceKey::new(&id, &s.id))
            .filter(|k| matches!(mgr.state_of(k), Some((RunState::Running, _, _))))
            .map(|k| k.display())
            .collect();
        if !running.is_empty() {
            return Err(format!("项目有运行中的服务，先停止再修改 ID: {}", running.join(", ")));
        }
    }
    let mut store = state.store.lock().unwrap();
    {
        let p = store.find_project_mut(&id).ok_or_else(|| format!("未找到项目 \"{}\"", id))?;
        if rename {
            p.id = nid.as_ref().unwrap().clone();
        }
        p.name = if name.trim().is_empty() { p.id.clone() } else { name.trim().to_string() };
        p.remark = remark.trim().to_string();
    }
    store.save()?;
    if rename {
        let old = state.data_dir.join("logs").join(&id);
        let new = state.data_dir.join("logs").join(nid.unwrap());
        // 迁移失败不阻断：历史日志留在旧目录，下次启动按新 id 重建
        if old.is_dir() && !new.exists() {
            let _ = std::fs::rename(&old, &new);
        }
    }
    Ok(())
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
    // 监听器 id/端口全局唯一，克隆项目不复制代理配置（否则会与原项目抢端口）
    np.proxy_listeners.clear();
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

/// 单文件差异文本：rev 为空 → 待提交变更 vs 基线；rev 非空 → 该提交内该文件差异
#[tauri::command]
async fn vcs_diff(
    state: tauri::State<'_, AppState>,
    proj: String,
    rev: Option<String>,
    path: String,
    action: Option<String>,
) -> Result<String, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        servicepilot::vcs::diff(std::path::Path::new(&dir), &vcs, rev.as_deref(), &path, action.as_deref().unwrap_or(""))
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

/// 区间导出：目标目录为空时默认导出到「桌面\ServicePilot导出\<项目>-<起>~<止>-<时间戳>」
fn export_default_dir(proj: &str, start: &str, end: &str, zip: bool) -> std::path::PathBuf {
    let base = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    let mut dir = std::path::PathBuf::from(base).join("Desktop").join("ServicePilot导出");
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    if zip {
        dir.push(format!("{proj}-{start}~{end}-{ts}.zip"));
    } else {
        dir.push(format!("{proj}-{start}~{end}-{ts}"));
    }
    dir
}

/// 区间导出变更文件包（按目录结构拷出 + 变更清单.txt）。两种 VCS 行为一致。
#[tauri::command]
async fn vcs_export_files(
    state: tauri::State<'_, AppState>,
    proj: String,
    start: String,
    end: String,
    dest: Option<String>,
) -> Result<String, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        let dest = match dest.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(d) => std::path::PathBuf::from(d),
            None => export_default_dir(&proj, start.trim(), end.trim(), false),
        };
        servicepilot::vcs::export_files(std::path::Path::new(&dir), &vcs, &proj, start.trim(), end.trim(), &dest)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 区间导出补丁包 zip（变更文件按目录结构 + 变更清单）。两种 VCS 行为一致。
#[tauri::command]
async fn vcs_export_patch(
    state: tauri::State<'_, AppState>,
    proj: String,
    start: String,
    end: String,
    dest: Option<String>,
) -> Result<String, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        let dest = match dest.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(d) => std::path::PathBuf::from(d),
            None => export_default_dir(&proj, start.trim(), end.trim(), true),
        };
        servicepilot::vcs::export_patch(std::path::Path::new(&dir), &vcs, &proj, start.trim(), end.trim(), &dest)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 补丁包加载比对：zip 条目 vs 当前工作副本，行级 diff + 合法性/冲突校验
#[tauri::command]
async fn vcs_patch_load(
    state: tauri::State<'_, AppState>,
    proj: String,
    zip_path: String,
) -> Result<servicepilot::patch::PatchDiff, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        servicepilot::patch::load_patch(std::path::Path::new(&dir), std::path::Path::new(zip_path.trim()), &vcs)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 补丁包导入：按整包/文件/变更行粒度应用，返回成功/失败/跳过明细
#[tauri::command]
async fn vcs_patch_apply(
    state: tauri::State<'_, AppState>,
    proj: String,
    zip_path: String,
    selections: Vec<servicepilot::patch::FileSelection>,
) -> Result<servicepilot::patch::ApplyReport, String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (dir, vcs) = {
            let store = store.lock().unwrap();
            vcs_dir_of(&store, &proj)?
        };
        servicepilot::patch::apply_patch(std::path::Path::new(&dir), std::path::Path::new(zip_path.trim()), &vcs, &selections)
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

// ---------------- 终端会话（多终端命令代理执行） ----------------

fn term_kind(kind: &str) -> Result<term::Kind, String> {
    term::Kind::parse(kind)
        .ok_or_else(|| "终端类型仅支持 cmd / powershell / bash / sh".into())
}

#[tauri::command]
fn term_list(state: tauri::State<AppState>) -> Vec<term::SessionDto> {
    state.term.lock().unwrap().list()
}

#[tauri::command]
fn term_create(
    state: tauri::State<AppState>,
    name: String,
    kind: String,
    workdir: String,
) -> Result<term::SessionDto, String> {
    let k = term_kind(&kind)?;
    state.term.lock().unwrap().create(&name, k, &workdir)
}

#[tauri::command]
fn term_update(
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
    id: u64,
    name: String,
    kind: String,
    workdir: String,
) -> Result<term::SessionDto, String> {
    let k = term_kind(&kind)?;
    state.term.lock().unwrap().update(id, &name, k, &workdir, &app)
}

#[tauri::command]
fn term_remove(state: tauri::State<AppState>, id: u64) -> Result<(), String> {
    state.term.lock().unwrap().remove(id)
}

#[tauri::command]
fn term_clear(state: tauri::State<AppState>, id: u64) -> Result<(), String> {
    state.term.lock().unwrap().clear(id)
}

/// 增量回放历史（前端切换会话 / 看门狗重载后补齐；since=0 全量）
#[tauri::command]
fn term_read(state: tauri::State<AppState>, id: u64, since: u64) -> Result<term::ReadDto, String> {
    state.term.lock().unwrap().read_since(id, since)
}

/// 提交命令：spawn 毫秒级，同步命令即可；输出经 term://line 事件流式推送
#[tauri::command]
fn term_submit(
    state: tauri::State<AppState>,
    app: tauri::AppHandle,
    id: u64,
    command: String,
) -> Result<String, String> {
    let hub = state.term.clone();
    term::submit(&hub, id, &command, &app)
}

#[tauri::command]
fn term_kill(state: tauri::State<AppState>, id: u64) -> Result<String, String> {
    state.term.lock().unwrap().kill(id)
}

#[tauri::command]
fn term_ctrl_c(state: tauri::State<AppState>, app: tauri::AppHandle, id: u64) -> Result<String, String> {
    let msg = state.term.lock().unwrap().ctrl_c(id)?;
    // 软中断看门狗：8s 后进程仍未退出（未被强杀）→ 推系统行提示升级手段，
    // 避免进程忽略 Ctrl+C 时用户不知道还有「再次 Ctrl+C / ■ 中断」这个出口
    let hub = state.term.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(8));
        if let Ok(mut h) = hub.lock() {
            h.warn_stuck_interrupt(id, &app);
        }
    });
    Ok(msg)
}

/// 供前端补全：列出会话工作目录下的下级条目。dirs_only=true（cd 类命令）仅目录；
/// false（.\、ls/cp/mv 等路径上下文）目录与文件都列。片段以 \ / / 结尾时视为目录本身
#[tauri::command]
fn term_list_dirs(
    state: tauri::State<AppState>,
    id: u64,
    frag: String,
    dirs_only: bool,
) -> Result<Vec<term::PathEntry>, String> {
    state.term.lock().unwrap().list_children(id, &frag, dirs_only)
}

/// 切换会话管理员模式：开启后命令经 UAC 提权执行（执行中禁止切换）
#[tauri::command]
fn term_set_elevated(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    id: u64,
    on: bool,
) -> Result<term::SessionDto, String> {
    state.term.lock().unwrap().set_elevated(id, on, &app)
}

#[tauri::command]
fn term_open_project(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    pid: String,
) -> Result<term::SessionDto, String> {
    // 锁序：store / settings 各自短持锁取数据，term 锁最后取（避免 hub 长持锁阻塞服务管理）
    let (proj_name, workdir) = {
        let store = state.store.lock().unwrap();
        let p = store
            .data
            .projects
            .iter()
            .find(|p| p.id == pid)
            .ok_or_else(|| format!("未找到项目 {pid}（可能已被删除）"))?;
        let wd = p
            .workdir
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        (p.name.clone(), wd)
    };
    let kind = {
        let s = state.settings.lock().unwrap();
        // 设置值非法时回 OS 默认（Windows=cmd / 其他=sh）
        term::Kind::parse(s.term_default_kind.trim())
            .or_else(|| term::Kind::parse(settings::term_kind_default()))
            .unwrap_or(term::Kind::Cmd)
    };
    if workdir.is_empty() {
        return Err(format!("项目「{proj_name}」未绑定工作空间，请先在项目设置中配置工作目录"));
    }
    let (dto, created) = state
        .term
        .lock()
        .unwrap()
        .open_for_project(&pid, &proj_name, kind, &workdir)?;
    if created {
        let lines = state.term.lock().unwrap().push_sys_lines(
            dto.id,
            &format!(
                "[终端] 项目终端已就绪：{}（{}）",
                proj_name,
                kind.label()
            ),
        );
        if !lines.is_empty() {
            let _ = app.emit("term://line", term::LineEvent { sid: dto.id, lines });
        }
    }
    Ok(dto)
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
    s.term_default_kind = settings::norm_term_kind(&s.term_default_kind);
    s.term_paths = settings::norm_term_paths(&s.term_paths);
    s.update_source = updater::norm_source(&s.update_source);
    s.update_custom_mirror = updater::norm_mirror(&s.update_custom_mirror);
    // Git Bash 手动路径：空白即清空（回到自动检测）。前端已先校验，此处只做归一，
    // 不因路径当前无效而拒绝保存（用户可能先存路径再装 Git）；真正错误在启动 Bash 会话时报出
    s.git_bash_path = s.git_bash_path.trim().trim_matches('"').trim().to_string();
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
    // 落盘成功后才让新路径生效，保存失败时内存态与磁盘保持一致
    gitbash::set_manual(&s.git_bash_path);
    termpath::set_all(&s.term_paths);
    if let Some(w) = app.get_webview_window("main") {
        let t = if s.theme == "light" { tauri::Theme::Light } else { tauri::Theme::Dark };
        let _ = w.set_theme(Some(t));
    }
    *state.settings.lock().unwrap() = s.clone();
    Ok(s)
}

/// Git Bash 解析结果（设置界面展示：当前生效路径、来源、错误）
#[derive(serde::Serialize)]
struct GitBashInfo {
    /// 手动配置值（空 = 未配置，走自动检测）
    configured: String,
    /// 当前生效的 bash 路径（None = 未找到，Bash 会话将回落 PATH 上的 bash）
    path: Option<String>,
    /// manual | auto | none
    source: String,
    /// 手动配置无效时的错误说明
    error: Option<String>,
}

fn git_bash_info() -> GitBashInfo {
    let r = gitbash::resolve();
    GitBashInfo {
        configured: r.configured,
        path: r.path,
        source: r.source.to_string(),
        error: r.error,
    }
}

/// 当前生效的 Git Bash（设置界面打开时拉取）
#[tauri::command]
fn term_git_bash_info() -> GitBashInfo {
    git_bash_info()
}

/// 重新自动检测（忽略缓存）：返回检测到的路径，未找到为 None。
/// 手动配置有效时检测结果不生效，但仍返回以便界面提示「系统实际装在哪」
#[tauri::command]
fn term_git_bash_detect() -> Option<String> {
    gitbash::detect_fresh().map(|p| p.to_string_lossy().to_string())
}

/// 校验候选路径（不落库）：Ok = 规范化后的路径，Err = 具体原因
#[tauri::command]
fn term_git_bash_validate(path: String) -> Result<String, String> {
    gitbash::validate(&path).map(|p| p.to_string_lossy().to_string())
}

/// 校验其他终端（cmd/powershell/sh）的候选可执行路径（不落库）：Ok = 规范化后的路径，Err = 具体原因
#[tauri::command]
fn term_path_validate(path: String) -> Result<String, String> {
    termpath::validate(&path).map(|p| p.to_string_lossy().to_string())
}

/// 其他终端路径的当前生效状态（设置界面按类型拉取，样式对齐 Git Bash）
#[derive(serde::Serialize)]
struct TermPathInfo {
    kind: String,
    /// settings 中配置的原始路径（空 = 未配置）
    configured: String,
    /// manual=配置生效时为规范化路径；default=未配置（启动时使用系统默认）
    path: Option<String>,
    /// manual | default
    source: &'static str,
    /// 未配置时的自动检测结果（仅供界面回显，与 Git Bash 的「自动检测：路径」对齐）
    detected: Option<String>,
    error: Option<String>,
}

#[tauri::command]
fn term_path_info(kind: String) -> TermPathInfo {
    let kind = kind.trim().to_lowercase();
    let configured = termpath::get(&kind).unwrap_or_default();
    match termpath::configured(&kind) {
        Ok(Some(p)) => TermPathInfo {
            kind,
            configured,
            path: Some(p),
            source: "manual",
            detected: None,
            error: None,
        },
        Ok(None) => {
            let detected = termpath::detect(&kind).map(|p| p.to_string_lossy().to_string());
            TermPathInfo {
                kind,
                configured,
                path: None,
                source: "default",
                detected,
                error: None,
            }
        }
        Err(e) => TermPathInfo { kind, configured, path: None, source: "manual", detected: None, error: Some(e) },
    }
}

/// 按类型自动检测系统终端可执行文件（不落库）：返回检测到的路径，未找到为 None
#[tauri::command]
fn term_path_detect(kind: String) -> Option<String> {
    termpath::detect(kind.trim()).map(|p| p.to_string_lossy().to_string())
}

fn main() {
    // —— WebView2 合成环境净化（仅本进程，不改用户系统设置） ——
    // 2026-12-07 真机定位：用户机器全局设置了
    //   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--disable-gpu-compositing
    // （Webview2 加载器按进程环境读取并追加给每个 WebView2 应用），强制所有
    // WebView2 走软件合成器。该机器同时装有向日葵/ToDesk 虚拟显示器驱动并
    // 频繁经历远程连接的显示拓扑切换/锁屏解锁，软件合成器在显示过渡后持续
    // 呈现按旧视口排版的帧（DOM 正确、屏幕下半截停在旧布局），且窗口级/
    // webview 级自愈全部无效——因为整条呈现管线都是软件路径。
    // 恢复默认 GPU 合成（Intel Iris Xe 足够），这是全部主流 Tauri 应用的路径。
    if std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").is_some() {
        // edition 2021 下 remove_var 是安全 API；2024 edition 将改为 unsafe，
        // 届时在此补 unsafe 块即可
        std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
        // GUI 子系统 eprintln 不可见，落盘便于现场验证修复是否生效
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true)
            .open(servicepilot::util::data_dir().join("webview-size.log"))
        {
            use std::io::Write;
            let _ = writeln!(
                f,
                "{} env WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS removed -> GPU compositing restored",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
            );
        }
    }

    // —— 合并入口分流：单文件同时承载 CLI 与 GUI ——
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        // 无参数 / gui：图形管理台（release windows 子系统零窗口；
        // debug 控制台构建下若控制台为本进程独享则隐藏）
        None | Some("gui") | Some("--gui") => {
            servicepilot::cli::hide_dedicated_console();
        }
        // cli：交互式 REPL（等价旧独立 CLI 的无参数行为）
        Some("cli") | Some("--cli") => {
            servicepilot::cli::run_interactive();
            return;
        }
        // 其余参数：一次性 CLI 子命令（help/version/start/stop/redeploy/...），
        // 参数处理与退出码与独立 CLI 完全一致
        Some(_) => {
            servicepilot::cli::run_oneshot(&args);
            return;
        }
    }

    // —— 以下为 GUI 路径（原 Tauri 启动流程） ——
    // 自更新重启接力：旧实例刚交换完 exe 拉起本进程，给它一拍时间完成退出
    //（托盘图标/退出清扫/端口释放），避免两代进程短暂并存争抢资源
    if std::env::var("SP_UPDATE_RELAUNCH").as_deref() == Ok("1") {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    // 上次自更新遗留的 *.exe.old（运行中的 exe 只能改名不能删除，这里收尾）
    let data_dir = util::data_dir();
    // 清理上次替换遗留的 *.exe.old 与已完成使命的暂存目录（暂存版本比当前新则保留待替换）
    updater::clean_old_exe(env!("CARGO_PKG_VERSION"), &data_dir.join("update"));
    let store = Store::load(&data_dir);
    if let Some(w) = &store.warning {
        eprintln!("[ServicePilot] {}", w);
    }
    let (cfg, sw) = Settings::load(&data_dir);
    if let Some(w) = sw {
        eprintln!("[ServicePilot] {}", w);
    }
    // Git Bash 手动配置：启动即生效（空值表示自动检测）
    gitbash::set_manual(&cfg.git_bash_path);
    // 其他终端路径配置：启动即生效
    termpath::set_all(&cfg.term_paths);
    // 「下次启动自动生效」：暂存目录里有比当前新的版本且（开关开启，或用户曾取消
    // 立即重启而写入延后标记）→ 原地交换后拉起新实例退出本进程（与 apply_update
    // 命令同一套交换逻辑）。此刻尚未建窗口/托盘/单实例互斥体，新实例可无冲突接力。
    // 失败不阻塞启动，暂存保留待手动替换。
    let stage_dir = data_dir.join("update");
    if cfg.update_auto_apply || updater::is_deferred(&stage_dir) {
        let stage = stage_dir;
        if let Some(v) = updater::staged_version(&stage) {
            if updater::is_newer(&v, env!("CARGO_PKG_VERSION")) {
                match updater::apply(&stage) {
                    Ok(()) => {
                        eprintln!("[ServicePilot] 已自动替换为暂存的新版本 v{v}，正在重启…");
                        if let Ok(cur) = std::env::current_exe() {
                            let _ = std::process::Command::new(&cur)
                                .env("SP_UPDATE_RELAUNCH", "1")
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .spawn();
                        }
                        std::process::exit(0);
                    }
                    Err(e) => {
                        eprintln!("[ServicePilot] 自动替换暂存更新失败（不影响本次启动，可手动重启替换）: {e}")
                    }
                }
            }
        }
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
    // 反向代理引擎：随启动对齐全部启用的监听器（独立 tokio 运行时线程）
    let proxy_engine = Arc::new(servicepilot::proxy::ProxyEngine::start(&data_dir, proxy_snapshot(&store)));
    let app_state = AppState {
        store: Arc::new(Mutex::new(store)),
        manager: Arc::new(Mutex::new(manager)),
        settings: Arc::new(Mutex::new(cfg)),
        term: Arc::new(Mutex::new(term::TermHub::new())),
        exit_job: AtomicIsize::new(exit_job),
        data_dir: data_dir.clone(),
        last_overview: Arc::new(Mutex::new(None)),
        ui_alive: Arc::new(webview_watchdog::UiAlive::new()),
        proxy: proxy_engine,
    };
    tauri::Builder::default()
        // 单实例限制（必须最先注册）：重复启动时由已有实例唤起主窗口，新进程直接退出。
        // 以应用 identifier（com.servicepilot.console）作互斥体名，进程退出内核自动释放
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }))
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
                        "start" | "stop" | "restart" | "start-nobuild" | "restart-nobuild" | "start-full" | "restart-full" => {
                            let k = ServiceKey::parse(key)
                                .ok_or_else(|| format!("服务地址格式应为 项目/服务，收到 \"{key}\""))?;
                            // stop 遇到进行中的构建/启动：走取消通路（不等 Manager 锁），
                            // 否则远端 CLI 的停止请求会被构建一直挂住
                            if op == "stop" {
                                if let Some(msg) = activity::cancel_if_active(&k.display()) {
                                    return Ok(msg);
                                }
                            }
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
                                        // CLI --full-build：忽略增量构建缓存强制全量
                                        "start-full" => mgr.start_full_build(&store, &ipc_dir, &k),
                                        "restart-full" => mgr.restart_full_build(&store, &ipc_dir, &k),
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
            // 恢复上次窗口位置/模式/尺寸/所在屏幕（屏不可用或数据损坏时回退默认居中）
            if let Some(w) = app.get_webview_window("main") {
                window_state::restore(&w, &app.state::<AppState>().data_dir);
                let _ = &w; // 窗口状态恢复完成后，显示交由前端 ready 信号 + 兜底定时器
            }
            // 兜底：页面事件/前端就绪信号丢失时仍能显示，避免窗口永久隐藏
            startup::schedule_fallback(app.handle().clone());
            // 加载超时兜底：12 秒未完成加载 → 写错误日志并退出
            startup::schedule_load_check(app.handle().clone(), app.state::<AppState>().data_dir.clone());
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
            // 尺寸变化（含最大化/还原）：不再无条件对 webview 做隐显重建——
            // GPU 合成默认恢复后它是健康环境下肉眼可见的整屏闪烁（每次窗口
            // 尺寸变化后闪一下，启动时最大化必触发一次）。兜底职责交给心跳
            // 探针：verify_webview_size 检出 >8px 失配时才 resync_webview，
            // 健康时零干预、零闪烁。
            // 关闭窗口 → 最小化到托盘（可在设置中关闭此行为）
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {                if window.label() == "main" {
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
            svc_build_full,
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
            vcs_diff,
            vcs_commit,
            vcs_export_files,
            vcs_export_patch,
            vcs_patch_load,
            vcs_patch_apply,
            get_settings,
            set_settings,
            ui_heartbeat,
            window_ready,
            report_fatal_error,
            window_minimize,
            window_close,
            window_toggle_maximize,
            window_start_resize,
            app_version,
            repo_url,
            open_repo_url,
            open_vscode,
            check_update,
            prepare_update,
            apply_update,
            defer_update,
            update_staged,
            update_progress,
            vcs_ignore_read,
            vcs_ignore_save,
            vcs_ignore_exclude,
            term_list,
            term_create,
            term_update,
            term_remove,
            term_clear,
            term_read,
            term_submit,
            term_kill,
            term_ctrl_c,
            term_list_dirs,
            term_set_elevated,
            term_open_project,
            term_git_bash_info,
            term_git_bash_detect,
            term_git_bash_validate,
            term_path_info,
            term_path_detect,
            term_path_validate,
            proxy_listeners,
            proxy_listener_save,
            proxy_listener_delete,
            proxy_listener_toggle,
            proxy_test_connect,
            proxy_history,
            proxy_history_clear,
            proxy_ca_info,
            proxy_ca_open_dir,
            proxy_replay,
            proxy_export_config,
            proxy_import_config,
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
fn ui_heartbeat(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    w: Option<f64>,
    h: Option<f64>,
    cb: Option<f64>,
    cr: Option<f64>,
    ob: Option<f64>,
    oh: Option<f64>,
    it: Option<f64>,
) {
    state.ui_alive.beat();
    // 顺带上报的视口尺寸：与窗口客户区对不上就说明 WebView2 边界陈旧（见
    // startup::resync_webview 的注释），这里做一次带节流的自愈。
    if let (Some(jw), Some(jh)) = (w, h) {
        if let Some(wv) = app.get_webview_window("main") {
            verify_webview_size(&wv, jw, jh, cb, cr, ob, oh, it, &state.data_dir);
        }
    }
}

/// WebView2 视口（前端 innerWidth/Height，CSS px）与窗口客户区（物理 px）比对。
/// 一致（≤8px 容差，覆盖小数 DPI 取整）时零干预；不一致才强制对齐一次。
/// cb/cr 为前端 .term-card 的 bottom/right（CSS px）：随心跳落盘，用于在用户机器上
/// 区分「布局坏了」（rect 偏小）与「像素陈旧」（rect 正确但屏幕是旧帧）。
fn verify_webview_size(
    wv: &tauri::WebviewWindow,
    js_w: f64,
    js_h: f64,
    cb: Option<f64>,
    cr: Option<f64>,
    ob: Option<f64>,
    oh: Option<f64>,
    it: Option<f64>,
    data_dir: &std::path::Path,
) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static LAST_FIX: Mutex<Option<Instant>> = Mutex::new(None);
    static FIRST_OK: Mutex<bool> = Mutex::new(true);
    static LAST_PROBE: Mutex<String> = Mutex::new(String::new());

    let Ok(sz) = wv.inner_size() else { return };
    if sz.width == 0 || sz.height == 0 {
        return;
    }
    let sf = wv.scale_factor().unwrap_or(1.0);
    let dw = (js_w * sf - sz.width as f64).abs();
    let dh = (js_h * sf - sz.height as f64).abs();
    if dw <= 8.0 && dh <= 8.0 {
        // 已一致：清掉节流标记，下次真出问题能立即纠正
        if let Ok(mut last) = LAST_FIX.lock() {
            *last = None;
        }
        // 布局探针：仅在卡片 rect 变化时记录（正常时只在首拍落一行，零噪音）。
        // ob/oh = .term-out 底边/高度，it = 输入行顶边：输出区没拉伸（布局坏）
        // 时 oh 偏小、it 贴着内容；合成器旧帧时 DOM 三者全部正常而屏幕不对。
        if let (Some(cbv), Some(crv)) = (cb, cr) {
            let probe = format!(
                "card bottom={cbv} right={crv} out bottom={ob:?} h={oh:?} input top={it:?}"
            );
            let changed = LAST_PROBE.lock().map(|mut p| {
                let diff = *p != probe;
                *p = probe.clone();
                diff
            }).unwrap_or(false);
            let first = FIRST_OK.lock().map(|mut f| std::mem::replace(&mut *f, false)).unwrap_or(false);
            if first || changed {
                note_size(
                    data_dir,
                    &format!("ok js={js_w}x{js_h} client={}x{} sf={sf} {}", sz.width, sz.height, probe),
                );
            }
        }
        return;
    }
    // 节流 5 秒：心跳每 3 秒一次，避免连续纠正造成抖动
    if let Ok(mut last) = LAST_FIX.lock() {
        if let Some(t) = *last {
            if t.elapsed() < Duration::from_secs(5) {
                return;
            }
        }
        *last = Some(Instant::now());
    }
    note_size(
        data_dir,
        &format!("mismatch js={js_w}x{js_h} client={}x{} sf={sf} -> resync", sz.width, sz.height),
    );
    startup::resync_webview(wv);
}

/// 尺寸校验落盘（追加，失败静默）：排查「界面按旧尺寸布局、底部空白」时据此定位。
fn note_size(data_dir: &std::path::Path, line: &str) {
    use std::io::Write;
    let p = data_dir.join("webview-size.log");
    // 便携/全新环境下 data 目录可能尚不存在：先建目录，避免日志静默丢失
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{t} {line}");
    }
}

/// 前端入口脚本已执行：标记页面加载成功并立即显示主窗口（幂等）
#[tauri::command]
fn window_ready(app: tauri::AppHandle) {
    startup::mark_page_loaded();
    startup::reveal(&app);
}

/// 前端未捕获异常：写带时间戳的错误日志并退出应用
#[tauri::command]
fn report_fatal_error(
    app: tauri::AppHandle,
    state: tauri::State<AppState>,
    kind: String,
    message: String,
    detail: String,
) {
    crash::report(&app, &state.data_dir, &kind, &message, &detail);
}

/// 前端自绘标题栏的窗口控制：最小化 / 最大化还原
#[tauri::command]
fn window_minimize(window: tauri::Window) {
    let _ = window.minimize();
}

/// 自绘标题栏关闭按钮专用：走 Tauri close() 触发 CloseRequested（保留 close_to_tray 托盘行为）。
/// 不能用前端 DOM window.close()——wry 对 WebView2 的 WindowCloseRequested 直接 DestroyWindow，
/// 绕过 CloseRequested 且事件循环不退出，导致窗口销毁后进程残留（「关闭后无法退出」）
#[tauri::command]
fn window_close(window: tauri::Window) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_toggle_maximize(window: tauri::Window) {
    if window.is_maximized().unwrap_or(false) {
        let _ = window.unmaximize();
    } else {
        let _ = window.maximize();
    }
}

/// 前端自绘标题栏的边缘缩放：8 向拖拽（Tauri 原生拖拽，避免 JS 计算尺寸）
#[tauri::command]
fn window_start_resize(window: tauri::Window, edge: String) {
    use tauri_runtime::ResizeDirection;
    let e = match edge.as_str() {
        "top" => ResizeDirection::North,
        "bottom" => ResizeDirection::South,
        "left" => ResizeDirection::West,
        "right" => ResizeDirection::East,
        "top-left" => ResizeDirection::NorthWest,
        "top-right" => ResizeDirection::NorthEast,
        "bottom-left" => ResizeDirection::SouthWest,
        "bottom-right" => ResizeDirection::SouthEast,
        _ => return,
    };
    let _ = window.start_resize_dragging(e);
}

/// 应用版本号（来自 Cargo.toml，侧栏左下角展示）
#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// 软件仓库地址（单一来源：Cargo.toml 的 repository 字段，改那里一处即可同步设置页入口）
#[tauri::command]
fn repo_url() -> String {
    env!("CARGO_PKG_REPOSITORY").to_string()
}

/// 用系统默认浏览器打开软件仓库页面。
/// Windows 用 explorer.exe（与 proxy_ca_open_dir 打开目录一致）：无控制台黑框，
/// URL 走 argv 传递不经 cmd 元字符解析；其它平台给开发/测试环境兜底。
#[tauri::command]
fn open_repo_url() -> Result<(), String> {
    let url = env!("CARGO_PKG_REPOSITORY");
    #[cfg(windows)]
    let opened = std::process::Command::new("explorer")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    #[cfg(target_os = "macos")]
    let opened = std::process::Command::new("open").arg(url).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let opened = std::process::Command::new("xdg-open").arg(url).spawn();
    opened.map(|_| ()).map_err(|e| format!("打开仓库页面失败: {e}"))
}

/// VS Code 可执行文件候选路径（按优先级）：
/// 环境变量 SERVICEPILOT_VSCODE_PATH 显式指定 → Windows 常见安装位置 → PATH 中的 code。
#[cfg(windows)]
fn vscode_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(p) = std::env::var("SERVICEPILOT_VSCODE_PATH") {
        let p = p.trim();
        if !p.is_empty() {
            out.push(PathBuf::from(p));
        }
    }
    // 用户级安装（%LOCALAPPDATA%\Programs\Microsoft VS Code）与系统级安装
    if let Ok(base) = std::env::var("LOCALAPPDATA") {
        out.push(PathBuf::from(base).join("Programs").join("Microsoft VS Code").join("Code.exe"));
    }
    for var in ["PROGRAMFILES", "PROGRAMFILES(X86)"] {
        if let Ok(base) = std::env::var(var) {
            out.push(PathBuf::from(base).join("Microsoft VS Code").join("Code.exe"));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            out.push(dir.join("code.exe"));
            out.push(dir.join("code.cmd"));
        }
    }
    out
}

/// 取第一个真实存在的候选文件（供 open_vscode 定位 VS Code；空候选/都不存在返回 None）
#[cfg(any(windows, test))]
fn first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

/// Windows 下的无窗口直启：CREATE_NO_WINDOW 隐藏 cmd 宿主黑框（Code.exe 是 GUI 进程不受影响）
#[cfg(windows)]
fn spawn_detached(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
}

/// 经 ShellExecuteW「open」启动（等价资源管理器双击）：遵循系统提权策略，
/// 当目标 exe 被勾选「以管理员身份运行」/清单 requireAdministrator 时由系统弹 UAC 授权。
/// 返回值为 ShellExecuteW 结果（>32 成功）。
#[cfg(windows)]
fn shell_open(exe: &std::path::Path, arg: &str) -> Result<(), String> {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }
    let op = wide(OsStr::new("open"));
    let file = wide(exe.as_os_str());
    // 目录可能含空格，作为参数整体加引号（目录已校验存在，不含双引号）
    let params = wide(OsStr::new(&format!("\"{arg}\"")));
    let workdir = wide(OsStr::new(arg));
    let r = unsafe {
        ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), file.as_ptr(), params.as_ptr(), workdir.as_ptr(), 1)
    };
    if r > 32 {
        Ok(())
    } else {
        Err(match r as i32 {
            // SE_ERR_ACCESSDENIED：多为 UAC 被取消或无权限（Code.exe 已校验存在，参数有效）
            5 => "启动 VS Code 失败：权限不足或已取消管理员授权（该机器上 VS Code 设为以管理员身份运行，需在 UAC 提示中点「是」）".to_string(),
            code => format!("启动 VS Code 失败（ShellExecute 错误码 {code}）"),
        })
    }
}

/// Windows 启动 VS Code：先无窗口直启；若目标 exe 被系统标记为需提权
/// （os error 740 ERROR_ELEVATION_REQUIRED，如兼容性设置勾选了「以管理员身份运行」），
/// CreateProcess 直启必然失败，退回 ShellExecute「open」由系统弹 UAC 后启动。
#[cfg(windows)]
fn launch_vscode(dir: &str) -> Result<(), String> {
    let exe = first_existing(&vscode_candidates()).ok_or_else(|| {
        "未找到 VS Code：请安装 Visual Studio Code，或把 code 加入 PATH，或用环境变量 SERVICEPILOT_VSCODE_PATH 指定 Code.exe 路径".to_string()
    })?;
    let ext = exe
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "cmd" || ext == "bat" {
        // .cmd 包装脚本需经 cmd /C 执行（argv 直传，不经 shell 拼接）
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(&exe).arg(dir);
        return spawn_detached(&mut c)
            .map(|_| ())
            .map_err(|e| format!("启动 VS Code 失败: {e}"));
    }
    let mut c = std::process::Command::new(&exe);
    c.arg(dir);
    match spawn_detached(&mut c) {
        Ok(_) => Ok(()),
        Err(e) if e.raw_os_error() == Some(740) => shell_open(&exe, dir),
        Err(e) => Err(format!("启动 VS Code 失败: {e}")),
    }
}

/// 在 VS Code 中打开指定目录（项目工作空间 / 服务工作目录）。
/// 启动过程可能阻塞（UAC 授权等待），放后台线程避免卡住界面。
#[tauri::command]
async fn open_vscode(dir: String) -> Result<(), String> {
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        return Err("未绑定工作空间，请先在设置中配置工作目录".into());
    }
    let path = PathBuf::from(&dir);
    if !path.is_dir() {
        return Err(format!("工作目录不存在: {}", path.display()));
    }
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        {
            launch_vscode(&dir)
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .args(["-a", "Visual Studio Code", &dir])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("启动 VS Code 失败: {e}"))
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            std::process::Command::new("code")
                .arg(&dir)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("启动 VS Code 失败（请确认已安装 code 命令）: {e}"))
        }
    })
    .await
    .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 检查更新：GitHub Releases 最新版本与当前比较（项目已开源免 Token；
/// 更新源按设置探测，auto 时官方/代理源并发自动寻找可用源）。
/// async + spawn_blocking：探测要外调 curl（秒级），同步命令会占死主线程导致界面未响应。
#[tauri::command]
async fn check_update(state: tauri::State<'_, AppState>) -> Result<updater::UpdateInfo, String> {
    let (pref, mirror) = {
        let s = state.settings.lock().unwrap();
        (s.update_source.clone(), s.update_custom_mirror.clone())
    };
    tauri::async_runtime::spawn_blocking(move || updater::check(env!("CARGO_PKG_VERSION"), &pref, &mirror))
        .await
        .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 后台预下载：下载→解压→暂存到 <data>/update/，不交换不重启。
/// 完成后前端在左下角提醒用户重启替换。async + spawn_blocking：下载分钟级耗时，
/// 同步命令会占死主线程，前端 update_progress 轮询命令就永远轮不到执行。
#[tauri::command]
async fn prepare_update(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let (pref, mirror) = {
        let s = state.settings.lock().unwrap();
        (s.update_source.clone(), s.update_custom_mirror.clone())
    };
    let stage = state.data_dir.join("update");
    tauri::async_runtime::spawn_blocking(move || updater::prepare(&stage, env!("CARGO_PKG_VERSION"), &pref, &mirror))
        .await
        .map_err(|e| format!("后台任务失败: {e}"))?
}

/// 重启替换：用暂存的新版本原地交换当前程序，拉起新实例后退出本进程。
/// SP_UPDATE_RELAUNCH 让新实例先睡一拍，等旧进程退出释放单实例资源
/// （托盘图标/端口/文件锁）后再继续初始化。
#[tauri::command]
fn apply_update(app: tauri::AppHandle, state: tauri::State<AppState>) -> Result<(), String> {
    updater::apply(&state.data_dir.join("update"))?;
    if let Ok(cur) = std::env::current_exe() {
        // stdio 显式置 null：GUI 子系统进程自身标准句柄可能为陈旧值，
        // 不显式置空会让新实例继承失效句柄，后续 curl 外调报「句柄无效 (os error 6)」
        let _ = std::process::Command::new(&cur)
            .env("SP_UPDATE_RELAUNCH", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    app.exit(0);
    Ok(())
}

/// 已暂存待替换的新版本号（重启后仍可查询，供前端恢复左下角提醒条）
#[tauri::command]
fn update_staged(state: tauri::State<AppState>) -> Option<String> {
    updater::staged_version(&state.data_dir.join("update"))
}

/// 用户取消立即重启：标记暂存更新为「下次启动生效」
#[tauri::command]
fn defer_update(state: tauri::State<AppState>) -> Result<(), String> {
    updater::mark_deferred(&state.data_dir.join("update"))
}

/// 更新进度快照（前端 400ms 轮询；phase 见 updater::UpdateProgress）
#[tauri::command]
fn update_progress() -> updater::UpdateProgress {
    updater::progress()
}

// ---------------- 反向代理 ----------------

/// 收集全部项目的监听器快照（引擎全量对齐的输入）
fn proxy_snapshot(store: &Store) -> Vec<(String, servicepilot::proxy::ProxyListener)> {
    store
        .data
        .projects
        .iter()
        .flat_map(|p| p.proxy_listeners.iter().map(move |l| (p.id.clone(), l.clone())))
        .collect()
}

/// 项目监听器列表（附运行状态：running=监听中；error 非空为绑定失败等）
#[derive(Serialize, Clone)]
struct ProxyListenerDto {
    #[serde(flatten)]
    listener: servicepilot::proxy::ProxyListener,
    running: bool,
    error: String,
}

fn proxy_dto_list(state: &AppState, proj: &str) -> Vec<ProxyListenerDto> {
    let statuses = state.proxy.statuses();
    state
        .store
        .lock()
        .unwrap()
        .find_project(proj)
        .map(|p| {
            p.proxy_listeners
                .iter()
                .map(|l| {
                    let st = statuses.get(&l.id).cloned().unwrap_or(servicepilot::proxy::ListenerStatus { running: false, error: String::new() });
                    ProxyListenerDto { listener: l.clone(), running: st.running, error: st.error }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 项目监听器列表（含引擎运行状态与近期请求一并返回，省一次往返）
#[tauri::command]
fn proxy_listeners(state: tauri::State<AppState>, proj: String) -> Result<(Vec<ProxyListenerDto>, Vec<servicepilot::proxy::HistoryEntry>), String> {
    let list = proxy_dto_list(&state, &proj);
    let history = state.proxy.history(&proj, 100);
    Ok((list, history))
}

/// 保存（新增或编辑）监听器：校验（含回环检测）→ 持久化 → 引擎对齐
#[tauri::command]
fn proxy_listener_save(
    state: tauri::State<AppState>,
    proj: String,
    listener: servicepilot::proxy::ProxyListener,
    orig_id: Option<String>,
) -> Result<Vec<ProxyListenerDto>, String> {
    let mut l = listener;
    l.id = l.id.trim().to_string();
    l.domain_hint = l.domain_hint.trim().to_string();
    for r in &mut l.rules {
        r.prefix = r.prefix.trim().to_string();
        r.target = r.target.trim().to_string();
        r.file_path = r.file_path.trim().to_string();
        r.download_name = r.download_name.trim().to_string();
        if r.kind.is_empty() {
            r.kind = "proxy".into();
        }
        if r.match_type.is_empty() {
            r.match_type = "prefix".into();
        }
    }
    let orig = orig_id.unwrap_or_default();
    // 新增用时间戳短 id；编辑沿用原 id（端口唯一性按 id 排除自身）
    let new_id = if orig.is_empty() {
        format!("pl-{}", chrono::Local::now().format("%Y%m%d%H%M%S%3f"))
    } else {
        orig.clone()
    };
    l.id = new_id.clone();
    servicepilot::proxy::validate_listener(&l)?;
    let mut store = state.store.lock().unwrap();
    // 端口唯一性：与其他项目的监听器不允许同端口（本项目内以编辑覆盖为准）
    for p in &store.data.projects {
        for other in &p.proxy_listeners {
            if other.listen_port == l.listen_port && other.id != l.id {
                return Err(format!("端口 {} 已被项目 \"{}\" 的监听器占用", l.listen_port, p.id));
            }
        }
    }
    let project = store
        .find_project_mut(&proj)
        .ok_or_else(|| format!("项目不存在: {proj}"))?;
    if orig.is_empty() {
        project.proxy_listeners.push(l);
    } else if let Some(slot) = project.proxy_listeners.iter_mut().find(|x| x.id == orig) {
        *slot = l;
    } else {
        return Err(format!("监听器不存在: {orig}"));
    }
    store.save()?;
    drop(store);
    state.proxy.apply(proxy_snapshot(&state.store.lock().unwrap()));
    Ok(proxy_dto_list(&state, &proj))
}

/// 删除监听器并停掉对应监听
#[tauri::command]
fn proxy_listener_delete(state: tauri::State<AppState>, proj: String, id: String) -> Result<Vec<ProxyListenerDto>, String> {
    let mut store = state.store.lock().unwrap();
    let project = store.find_project_mut(&proj).ok_or_else(|| format!("项目不存在: {proj}"))?;
    let before = project.proxy_listeners.len();
    project.proxy_listeners.retain(|l| l.id != id);
    if project.proxy_listeners.len() == before {
        return Err(format!("监听器不存在: {id}"));
    }
    store.save()?;
    drop(store);
    state.proxy.apply(proxy_snapshot(&state.store.lock().unwrap()));
    Ok(proxy_dto_list(&state, &proj))
}

/// 启用/停用监听器（停用即关闭监听释放端口）
#[tauri::command]
fn proxy_listener_toggle(state: tauri::State<AppState>, proj: String, id: String, enabled: bool) -> Result<Vec<ProxyListenerDto>, String> {
    let mut store = state.store.lock().unwrap();
    let project = store.find_project_mut(&proj).ok_or_else(|| format!("项目不存在: {proj}"))?;
    let slot = project.proxy_listeners.iter_mut().find(|l| l.id == id).ok_or_else(|| format!("监听器不存在: {id}"))?;
    slot.enabled = enabled;
    // 仅启用时校验：停用不应被历史遗留的非法配置（如文件已删）挡住
    if enabled {
        servicepilot::proxy::validate_listener(slot)?;
    }
    store.save()?;
    drop(store);
    state.proxy.apply(proxy_snapshot(&state.store.lock().unwrap()));
    Ok(proxy_dto_list(&state, &proj))
}

/// 上游可达性探测（GET，5s 超时），返回 (状态码, 耗时 ms)
#[tauri::command]
fn proxy_test_connect(state: tauri::State<AppState>, target: String, allow_invalid_cert: bool) -> Result<(u16, u64), String> {
    state.proxy.test_connect(&target, allow_invalid_cert)
}

/// 近期请求历史（每监听器环形共享总池，按项目过滤，最新在前）
#[tauri::command]
fn proxy_history(state: tauri::State<AppState>, proj: String, limit: Option<usize>) -> Vec<servicepilot::proxy::HistoryEntry> {
    state.proxy.history(&proj, limit.unwrap_or(100))
}

/// 清空项目请求历史
#[tauri::command]
fn proxy_history_clear(state: tauri::State<AppState>, proj: String) {
    state.proxy.history_clear(&proj)
}

/// 自签 CA 证书信息（auto 模式 TLS 用；引导用户导入系统信任库）
#[derive(Serialize, Clone)]
struct CaInfoDto {
    path: String,
    exists: bool,
}

#[tauri::command]
fn proxy_ca_info(state: tauri::State<AppState>) -> CaInfoDto {
    let p = servicepilot::proxy::ca_cert_path(&state.data_dir);
    CaInfoDto { path: p.display().to_string(), exists: p.exists() }
}

/// 打开 CA 证书所在目录（资源管理器）
#[tauri::command]
fn proxy_ca_open_dir(state: tauri::State<AppState>) {
    let dir = state.data_dir.join("proxy-ca");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::process::Command::new("explorer")
        .arg(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// 请求重放：向监听端口按原路径重发 GET（重新走匹配规则，结果计入历史）
#[tauri::command]
fn proxy_replay(state: tauri::State<AppState>, port: u16, path: String) -> Result<(u16, u64), String> {
    state.proxy.replay(port, &path)
}

/// 导出项目反向代理配置到「桌面\ServicePilot导出\<项目>-反向代理-<时间戳>.json」，返回落盘路径
#[tauri::command]
fn proxy_export_config(state: tauri::State<AppState>, proj: String) -> Result<String, String> {
    let store = state.store.lock().unwrap();
    let p = store.find_project(&proj).ok_or_else(|| format!("项目不存在: {proj}"))?;
    let doc = serde_json::json!({ "version": 1, "project": proj, "listeners": p.proxy_listeners });
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    drop(store);
    let base = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    let dir = std::path::PathBuf::from(base).join("Desktop").join("ServicePilot导出");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
    let path = dir.join(format!("{}-反向代理-{}.json", proj, chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&path, text).map_err(|e| format!("写入导出文件失败: {e}"))?;
    Ok(path.display().to_string())
}

#[derive(Serialize)]
struct ProxyImportResult {
    imported: usize,
    skipped: Vec<String>,
}

/// 导入监听器配置（兼容导出文件与纯数组）：逐条校验、跳过端口冲突/非法项，
/// 导入后默认停用（避免直接占用端口），由用户确认后再启用
#[tauri::command]
fn proxy_import_config(
    state: tauri::State<AppState>,
    proj: String,
    json: String,
) -> Result<ProxyImportResult, String> {
    let val: serde_json::Value = serde_json::from_str(&json).map_err(|e| format!("配置文件不是合法 JSON: {e}"))?;
    let arr = match &val {
        serde_json::Value::Array(a) => a.clone(),
        serde_json::Value::Object(o) => o
            .get("listeners")
            .and_then(|v| v.as_array())
            .cloned()
            .ok_or_else(|| "配置缺少 listeners 数组".to_string())?,
        _ => return Err("配置格式不支持（需监听器数组或含 listeners 的对象）".into()),
    };
    let mut store = state.store.lock().unwrap();
    let mut used_ports: std::collections::HashSet<u16> = store
        .data
        .projects
        .iter()
        .flat_map(|p| p.proxy_listeners.iter().map(|l| l.listen_port))
        .collect();
    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S%3f");
    let mut to_add = Vec::new();
    let mut skipped = Vec::new();
    for (i, item) in arr.iter().enumerate() {
        let mut l: servicepilot::proxy::ProxyListener = match serde_json::from_value(item.clone()) {
            Ok(l) => l,
            Err(e) => {
                skipped.push(format!("第 {} 条: 字段格式错误（{e}）", i + 1));
                continue;
            }
        };
        l.enabled = false;
        l.id = format!("pl-{stamp}-{i}");
        if used_ports.contains(&l.listen_port) {
            skipped.push(format!("第 {} 条（端口 {}）: 端口已被现有监听器占用", i + 1, l.listen_port));
            continue;
        }
        match servicepilot::proxy::validate_listener(&l) {
            Ok(()) => {
                used_ports.insert(l.listen_port);
                to_add.push(l);
            }
            Err(e) => skipped.push(format!("第 {} 条（端口 {}）: {e}", i + 1, l.listen_port)),
        }
    }
    let imported = to_add.len();
    let project = store.find_project_mut(&proj).ok_or_else(|| format!("项目不存在: {proj}"))?;
    project.proxy_listeners.extend(to_add);
    store.save()?;
    drop(store);
    state.proxy.apply(proxy_snapshot(&state.store.lock().unwrap()));
    Ok(ProxyImportResult { imported, skipped })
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
            proxy_listeners: Vec::new(),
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
            proxy_listeners: Vec::new(),
        });
        let mut mgr = Manager::new();
        let ov = build_overview(&store, &mut mgr, &std::env::temp_dir());
        assert_eq!(ov.projects.len(), 2, "空服务项目也必须出现在项目列表");
        assert!(ov.crashes.is_empty(), "无崩溃时应返回空事件列表");
        assert!(ov.projects.iter().any(|p| p.id == "app1"));
        assert_eq!(ov.services.len(), 1, "只有 demo 项目的服务产生服务行");
        assert_eq!(ov.services[0].proj_id, "demo");
    }

    /// VS Code 定位：跳过不存在的候选，命中第一个真实文件
    #[test]
    fn first_existing_picks_real_file() {
        let dir = std::env::temp_dir().join(format!("sp-vscode-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let real = dir.join("Code.exe");
        std::fs::write(&real, b"x").unwrap();
        assert_eq!(first_existing(&[dir.join("missing.exe"), real.clone()]), Some(real));
        assert_eq!(first_existing(&[dir.join("missing.exe")]), None);
        assert_eq!(first_existing(&[]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
