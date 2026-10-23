//! 命令实现：REPL 与一次性子命令共用。

use servicepilot::manager::{Manager, RunState, ServiceKey};
use servicepilot::logsink;
use servicepilot::orchestrate;
use servicepilot::store::{unique_clone_id, Project, ServiceCfg, Store};
use servicepilot::util::{self, color::*};
use std::path::PathBuf;

pub struct Ctx {
    pub store: Store,
    pub manager: Manager,
    pub data_dir: PathBuf,
}

pub const HELP: &str = "\
ServicePilot 命令一览
──────────────────────────────────────────────────────────────
项目管理
  proj add <id> [名称] [备注]        添加项目
  proj edit <id> [名称] [备注]       编辑项目显示信息（id 不可变，省略的字段保留）
  proj clone <id> [新id]             克隆项目（含全部服务，新项目默认全部停止）
  proj rm <id>                       删除项目（运行中服务须先停止）
  proj show <id>                     查看项目与服务配置详情
服务管理
  svc add <项目> <id> <名称> --cmd <启动命令> [--dir <工作目录>] [--env K=V]...
        [--port <端口>] [--order <n>] [--deps <id,id>...] [--wait <秒>]
        添加服务；port=就绪检测端口，deps=依赖的服务（一键启动先启），
        order=同层启动顺序（小者先），wait=端口就绪等待秒数（默认 30）
  svc clone <项目> <id> [新id]       克隆服务（命令/目录/环境/端口/依赖全保留）
  svc rm <项目> <id>                 删除服务
  svc show <项目> <id>               查看服务配置
  svc mv <项目> <id> up|down         上移/下移服务（侧栏顺序=启动顺序同步）
运行控制
  start  <项目>/<服务> | <项目> | --all   启动；<项目> = 一键启动（按依赖顺序
        启动 + 端口就绪等待，任一失败自动回滚本次已启动的服务）
  stop   <项目>/<服务> | <项目> | --all   停止（<项目> 按依赖逆序停止）
  restart <项目>/<服务> | <项目> | --all  重启
  status | list                       服务状态总览
工作空间与版本控制
  ws bind <项目> <目录>               绑定工作空间（本地工作目录）
  ws unbind <项目>                    解除绑定
  ws show                             查看各项目绑定状态与版本控制类型
  vcs log <项目> [条数]               提交历史（作者/时间/信息/变更文件）
  vcs status <项目>                   待提交（未提交）变更列表
日志
  logs <项目>/<服务> [行数]           查看最近日志（默认 50 行）
  logs -f <项目>/<服务> [行数]        跟读日志（REPL 中按回车退出）；
                                      webpack 进度行自动单行原地刷新，不刷屏
其他
  save     立即保存配置    exit | quit  退出
目标简写：proj/svc 支持前缀匹配，唯一即可；<项目> 等价于该项目的全部服务";

fn save(ctx: &mut Ctx) {
    if let Err(e) = ctx.store.save() {
        println!("{}{}", RED, e);
    }
}

fn ok_prefix(msg: &str) {
    println!("{}✔{} {}", GREEN, RESET, msg);
}

fn err_prefix(msg: &str) {
    println!("{}✘{} {}", RED, RESET, msg);
}

// ---------------- 项目 ----------------

pub fn proj_add(ctx: &mut Ctx, args: &[String]) {
    if args.is_empty() {
        err_prefix("用法: proj add <id> [名称] [备注]");
        return;
    }
    let id = args[0].clone();
    if !util::valid_id(&id) {
        err_prefix("项目 id 只能包含字母/数字/下划线/连字符，长度 1~64");
        return;
    }
    if ctx.store.find_project(&id).is_some() {
        err_prefix(&format!("项目 \"{}\" 已存在", id));
        return;
    }
    ctx.store.data.projects.push(Project {
        id: id.clone(),
        name: args.get(1).cloned().unwrap_or_else(|| id.clone()),
        remark: args.get(2).cloned().unwrap_or_default(),
        services: vec![],
        workdir: None,
    });
    save(ctx);
    ok_prefix(&format!("项目 \"{}\" 已添加（当前共 {} 个项目）", id, ctx.store.data.projects.len()));
}

/// proj edit <id> [名称] [备注]：编辑项目显示信息（id 不可变，省略的字段保留原值）
pub fn proj_edit(ctx: &mut Ctx, args: &[String]) {
    let Some(id) = args.first() else {
        err_prefix("用法: proj edit <id> [名称] [备注]");
        return;
    };
    if ctx.store.find_project(id).is_none() {
        err_prefix(&format!("未找到项目 \"{}\"", id));
        return;
    }
    {
        let p = ctx.store.find_project_mut(id).unwrap();
        if let Some(n) = args.get(1) {
            p.name = if n.trim().is_empty() { id.clone() } else { n.trim().to_string() };
        }
        if let Some(r) = args.get(2) {
            p.remark = r.trim().to_string();
        }
    }
    let p = ctx.store.find_project(id).unwrap();
    let (name, remark) = (p.name.clone(), p.remark.clone());
    save(ctx);
    ok_prefix(&format!(
        "项目 {} 已更新（名称: {}，备注: {}）",
        id,
        name,
        if remark.is_empty() { "-" } else { &remark }
    ));
}

/// proj clone <id> [新id]：克隆项目（含全部服务）。
/// 复制：名称加「副本」后缀、备注、全部服务（服务内命令/目录/环境/端口/依赖/顺序原样保留）；
/// 排除：项目 id（主键，按 -copy 规则生成）；运行态不复制（新项目全部停止）。
pub fn proj_clone(ctx: &mut Ctx, args: &[String]) {
    let Some(spec) = args.first() else {
        err_prefix("用法: proj clone <id> [新id]");
        return;
    };
    let src = match ctx.store.resolve_project(spec) {
        Ok(p) => p.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let ids: Vec<String> = ctx.store.data.projects.iter().map(|p| p.id.clone()).collect();
    let new_id = args.get(1).cloned().unwrap_or_else(|| unique_clone_id(&ids, &src.id));
    if !util::valid_id(&new_id) {
        err_prefix("新项目 id 只能包含字母/数字/下划线/连字符，长度 1~64");
        return;
    }
    if ctx.store.find_project(&new_id).is_some() {
        err_prefix(&format!("项目 \"{}\" 已存在", new_id));
        return;
    }
    let mut np = src.clone();
    np.id = new_id.clone();
    np.name = format!("{} 副本", src.name);
    ctx.store.data.projects.push(np);
    save(ctx);
    ok_prefix(&format!(
        "项目 {} 已克隆为 {}（{} 个服务，默认全部停止）",
        src.id,
        new_id,
        src.services.len()
    ));
}

pub fn proj_rm(ctx: &mut Ctx, args: &[String]) {
    let Some(id) = args.first() else {
        err_prefix("用法: proj rm <id>");
        return;
    };
    let Some(pos) = ctx.store.data.projects.iter().position(|p| &p.id == id) else {
        err_prefix(&format!("未找到项目 \"{}\"", id));
        return;
    };
    ctx.manager.poll();
    let running: Vec<String> = ctx
        .store
        .data
        .projects[pos]
        .services
        .iter()
        .map(|s| ServiceKey::new(id, &s.id))
        .filter(|k| matches!(ctx.manager.state_of(k), Some((RunState::Running, _, _))))
        .map(|k| k.display())
        .collect();
    if !running.is_empty() {
        err_prefix(&format!("项目有运行中的服务，先停止: {}", running.join(", ")));
        return;
    }
    ctx.store.data.projects.remove(pos);
    save(ctx);
    ok_prefix(&format!("项目 \"{}\" 已删除", id));
}

pub fn proj_show(ctx: &mut Ctx, args: &[String]) {
    let Some(spec) = args.first() else {
        err_prefix("用法: proj show <id>");
        return;
    };
    let proj = match ctx.store.resolve_project(spec) {
        Ok(p) => p.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    ctx.manager.poll();
    println!("{}{}  (id: {}){}", BOLD, proj.name, proj.id, RESET);
    if !proj.remark.is_empty() {
        println!("  备注: {}", proj.remark);
    }
    if proj.services.is_empty() {
        println!("  {}", format_args!("{}（无服务，用 svc add 添加）{}", GRAY, RESET));
        return;
    }
    for s in &proj.services {
        let key = ServiceKey::new(&proj.id, &s.id);
        let st = match ctx.manager.state_of(&key) {
            Some((RunState::Running, Some(pid), Some(t))) => {
                let secs = (chrono::Local::now() - t).num_seconds();
                format!("{}RUNNING{}  PID {:<7}  已运行 {}", GREEN, RESET, pid, util::fmt_duration(secs))
            }
            Some((RunState::Exited(c), _, _)) => format!(
                "{}EXITED{}{}",
                YELLOW,
                c.map(|x| format!("({})", x)).unwrap_or_default(),
                RESET
            ),
            _ => format!("{}STOPPED{}", GRAY, RESET),
        };
        println!("  ├─ {}{}{}  [{}]  {}", CYAN, s.id, RESET, st, s.name);
        println!("  │     命令: {}", s.command);
        if !s.workdir.is_empty() {
            println!("  │     目录: {}", s.workdir);
        }
        if let Some(p) = s.port {
            println!("  │     端口: {}", p);
        }
        if !s.depends_on.is_empty() {
            println!("  │     依赖: {}", s.depends_on.join(", "));
        }
        if !s.env.is_empty() {
            let envs: Vec<String> = s.env.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
            println!("  │     环境: {}", envs.join("  "));
        }
    }
}

// ---------------- 服务 ----------------

/// svc add <proj> <id> <name> --cmd <command> [--dir <dir>] [--env K=V]...
///        [--port <n>] [--order <n>] [--deps <id,id,...>] [--wait <secs>]
pub fn svc_add(ctx: &mut Ctx, args: &[String]) {
    if args.len() < 3 {
        err_prefix("用法: svc add <项目> <id> <名称> --cmd <启动命令> [--dir <目录>] [--env K=V]... [--port <端口>] [--order <n>] [--deps <id,id>] [--wait <秒>]");
        return;
    }
    let (proj_spec, id, name) = (args[0].clone(), args[1].clone(), args[2].clone());
    let proj = match ctx.store.resolve_project(&proj_spec) {
        Ok(p) => p.id.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    if !util::valid_id(&id) {
        err_prefix("服务 id 只能包含字母/数字/下划线/连字符，长度 1~64");
        return;
    }
    if ctx.store.find_project(&proj).unwrap().services.iter().any(|s| s.id == id) {
        err_prefix(&format!("项目 {} 下服务 \"{}\" 已存在", proj, id));
        return;
    }
    let mut command = String::new();
    let mut workdir = String::new();
    let mut env = std::collections::BTreeMap::new();
    let mut port: Option<u16> = None;
    let mut depends_on: Vec<String> = Vec::new();
    let mut order: i32 = 0;
    let mut wait_secs: Option<u64> = None;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--cmd" | "-c" => {
                if let Some(v) = args.get(i + 1) {
                    command = v.clone();
                    i += 2;
                } else {
                    err_prefix("--cmd 缺少参数");
                    return;
                }
            }
            "--dir" | "-d" => {
                if let Some(v) = args.get(i + 1) {
                    workdir = v.clone();
                    i += 2;
                } else {
                    err_prefix("--dir 缺少参数");
                    return;
                }
            }
            "--env" | "-e" => {
                let Some(kv) = args.get(i + 1) else {
                    err_prefix("--env 缺少参数");
                    return;
                };
                match kv.split_once('=') {
                    Some((k, v)) if !k.trim().is_empty() => {
                        env.insert(k.trim().to_string(), v.to_string());
                        i += 2;
                    }
                    _ => {
                        err_prefix(&format!("--env 参数格式应为 K=V，收到 \"{}\"", kv));
                        return;
                    }
                }
            }
            "--port" => {
                let Some(v) = args.get(i + 1).map(|s| s.as_str()) else {
                    err_prefix("--port 缺少参数");
                    return;
                };
                match v.parse::<u16>() {
                    Ok(p @ 1..=65535) => {
                        port = Some(p);
                        i += 2;
                    }
                    _ => {
                        err_prefix(&format!("--port 应为 1~65535 的端口号，收到 \"{}\"", v));
                        return;
                    }
                }
            }
            "--order" => {
                let Some(v) = args.get(i + 1).map(|s| s.as_str()) else {
                    err_prefix("--order 缺少参数");
                    return;
                };
                match v.parse::<i32>() {
                    Ok(n) => {
                        order = n;
                        i += 2;
                    }
                    _ => {
                        err_prefix(&format!("--order 应为整数，收到 \"{}\"", v));
                        return;
                    }
                }
            }
            "--deps" => {
                let Some(v) = args.get(i + 1).map(|s| s.as_str()) else {
                    err_prefix("--deps 缺少参数");
                    return;
                };
                let ids: Vec<String> = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                if ids.is_empty() {
                    err_prefix("--deps 应为逗号分隔的服务 id，如 --deps db,cache");
                    return;
                }
                for d in &ids {
                    if !util::valid_id(d) {
                        err_prefix(&format!("--deps 中的服务 id \"{}\" 含非法字符", d));
                        return;
                    }
                    if d == &id {
                        err_prefix("服务不能依赖自己");
                        return;
                    }
                }
                depends_on = ids;
                i += 2;
            }
            "--wait" => {
                let Some(v) = args.get(i + 1).map(|s| s.as_str()) else {
                    err_prefix("--wait 缺少参数");
                    return;
                };
                match v.parse::<u64>() {
                    Ok(n @ 1..=600) => {
                        wait_secs = Some(n);
                        i += 2;
                    }
                    _ => {
                        err_prefix(&format!("--wait 应为 1~600 的秒数，收到 \"{}\"", v));
                        return;
                    }
                }
            }
            other => {
                err_prefix(&format!(
                    "未知参数 \"{}\"（服务配置项请用 --cmd/--dir/--env/--port/--order/--deps/--wait）",
                    other
                ));
                return;
            }
        }
    }
    if command.trim().is_empty() {
        err_prefix("必须用 --cmd 提供启动命令");
        return;
    }
    if port.is_none() && wait_secs.is_some() {
        err_prefix("--wait 仅在配置了 --port 时生效");
        return;
    }
    if !workdir.is_empty() && !std::path::Path::new(&workdir).is_dir() {
        err_prefix(&format!("工作目录不存在: {}", workdir));
        return;
    }
    let has_dep_cfg = port.is_some() || !depends_on.is_empty();
    ctx.store
        .find_project_mut(&proj)
        .unwrap()
        .services
        .push(ServiceCfg {
            id: id.clone(),
            name,
            command,
            workdir,
            env,
            port,
            depends_on,
            order,
            wait_secs,
            build_command: String::new(),
            build_timeout_secs: None,
            classpath: vec![],
        });
    save(ctx);
    let hint = if has_dep_cfg {
        format!("（含依赖/端口配置，可一键启动: start {}）", proj)
    } else {
        format!("（用 start {}/{} 启动）", proj, id)
    };
    ok_prefix(&format!("服务 {}/{} 已添加{}", proj, id, hint));
}

/// svc clone <项目> <id> [新id]：克隆服务。
/// 复制：名称加「副本」后缀、命令、工作目录、环境变量、端口/依赖/顺序/等待；
/// 排除：服务 id（主键，同项目内按 -copy 规则生成）；运行态不复制（克隆件默认停止）。
pub fn svc_clone(ctx: &mut Ctx, args: &[String]) {
    if args.len() < 2 {
        err_prefix("用法: svc clone <项目> <id> [新id]");
        return;
    }
    let proj = match ctx.store.resolve_project(&args[0]) {
        Ok(p) => p.id.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let src_id = args[1].clone();
    let proj_obj = ctx.store.find_project(&proj).unwrap();
    let Some(src) = proj_obj.services.iter().find(|s| s.id == src_id) else {
        err_prefix(&format!("项目 {} 下未找到服务 \"{}\"", proj, src_id));
        return;
    };
    let ids: Vec<String> = proj_obj.services.iter().map(|s| s.id.clone()).collect();
    let new_id = args.get(2).cloned().unwrap_or_else(|| unique_clone_id(&ids, &src_id));
    if !util::valid_id(&new_id) {
        err_prefix("新服务 id 只能包含字母/数字/下划线/连字符，长度 1~64");
        return;
    }
    if ids.iter().any(|s| s == &new_id) {
        err_prefix(&format!("服务 \"{}\" 已存在", new_id));
        return;
    }
    let mut cfg = src.clone();
    cfg.id = new_id.clone();
    cfg.name = format!("{} 副本", src.name);
    ctx.store.find_project_mut(&proj).unwrap().services.push(cfg);
    save(ctx);
    ok_prefix(&format!(
        "服务 {}/{} 已克隆为 {}/{}（默认停止，可直接 start）",
        proj, src_id, proj, new_id
    ));
}

pub fn svc_rm(ctx: &mut Ctx, args: &[String]) {
    if args.len() < 2 {
        err_prefix("用法: svc rm <项目> <id>");
        return;
    }
    let proj = match ctx.store.resolve_project(&args[0]) {
        Ok(p) => p.id.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let id = args[1].clone();
    let key = ServiceKey::new(&proj, &id);
    ctx.manager.poll();
    if let Some((RunState::Running, _, _)) = ctx.manager.state_of(&key) {
        err_prefix(&format!("服务 {}/{} 正在运行，先 stop 再删除", proj, id));
        return;
    }
    let p = ctx.store.find_project_mut(&proj).unwrap();
    match p.services.iter().position(|s| s.id == id) {
        Some(pos) => {
            p.services.remove(pos);
            save(ctx);
            ok_prefix(&format!("服务 {}/{} 已删除", proj, id));
        }
        None => err_prefix(&format!("项目 {} 下未找到服务 \"{}\"", proj, id)),
    }
}

pub fn svc_show(ctx: &mut Ctx, args: &[String]) {
    if args.len() < 2 {
        err_prefix("用法: svc show <项目> <id>");
        return;
    }
    let proj = match ctx.store.resolve_project(&args[0]) {
        Ok(p) => p.id.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let proj_obj = ctx.store.find_project(&proj).unwrap();
    let Some(s) = proj_obj.services.iter().find(|s| s.id == args[1]) else {
        err_prefix(&format!("项目 {} 下未找到服务 \"{}\"", proj, args[1]));
        return;
    };
    println!("{}{}/{}{}  {}", CYAN, proj, s.id, RESET, s.name);
    println!("  命令: {}", s.command);
    println!(
        "  目录: {}",
        if s.workdir.is_empty() { "（继承工具当前目录）".to_string() } else { s.workdir.clone() }
    );
    println!(
        "  环境: {}",
        if s.env.is_empty() {
            "（无）".to_string()
        } else {
            s.env.iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join("  ")
        }
    );
    if let Some(p) = s.port {
        println!("  端口: {}（就绪等待 {}s）", p, s.wait_secs.unwrap_or(orchestrate::DEFAULT_WAIT_SECS));
    }
    if !s.depends_on.is_empty() {
        println!("  依赖: {}（一键启动时先启）", s.depends_on.join(", "));
    }
    if s.order != 0 {
        println!("  顺序: {}", s.order);
    }
    let key = ServiceKey::new(&proj, &s.id);
    ctx.manager.poll();
    let st = match ctx.manager.state_of(&key) {
        Some((RunState::Running, Some(pid), Some(t))) => {
            format!("{}RUNNING{}  PID {}  已运行 {}", GREEN, RESET, pid, util::fmt_duration((chrono::Local::now() - t).num_seconds()))
        }
        Some((RunState::Exited(c), _, _)) => {
            format!("{}EXITED{}{}", YELLOW, c.map(|x| format!("({})", x)).unwrap_or_default(), RESET)
        }
        _ => format!("{}STOPPED{}", GRAY, RESET),
    };
    println!("  状态: {}", st);
}

// ---------------- 目标解析与运行控制 ----------------

/// 上移/下移服务：svc mv <项目> <id> up|down（侧栏顺序与启动顺序同步）
pub fn svc_move(ctx: &mut Ctx, args: &[String]) {
    if args.len() < 3 {
        err_prefix("用法: svc mv <项目> <id> up|down");
        return;
    }
    let up = match args[2].as_str() {
        "up" => true,
        "down" => false,
        other => {
            err_prefix(&format!("方向只支持 up/down，收到 \"{other}\""));
            return;
        }
    };
    let proj = match ctx.store.resolve_project(&args[0]) {
        Ok(p) => p.id.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    match ctx.store.move_service(&proj, &args[1], up) {
        Ok(_) => ok_prefix(&format!(
            "服务 {}/{} 已{}",
            proj,
            args[1],
            if up { "上移" } else { "下移" }
        )),
        Err(e) => err_prefix(&e),
    }
}

/// 解析目标为服务键列表：
///   proj/svc → 单服务；proj → 项目全部服务；无 '/' 时先试项目再试全局唯一服务
pub fn resolve_keys(ctx: &mut Ctx, spec: &str) -> Result<Vec<ServiceKey>, String> {
    ctx.manager.poll();
    if let Some((p, s)) = spec.split_once('/') {
        let proj = ctx.store.resolve_project(p)?.id.clone();
        let proj_obj = ctx.store.find_project(&proj).unwrap();
        // 精确 id 优先（克隆会造出 src 与 src-copy 这类前缀重叠 id）
        if proj_obj.services.iter().any(|x| x.id == s) {
            return Ok(vec![ServiceKey::new(&proj, s)]);
        }
        let m: Vec<String> = proj_obj.services.iter().filter(|x| x.id.starts_with(s)).map(|x| x.id.clone()).collect();
        match m.len() {
            1 => Ok(vec![ServiceKey::new(&proj, &m[0])]),
            0 => Err(format!("项目 {} 下未找到服务 \"{}\"", proj, s)),
            _ => Err(format!("服务 \"{}\" 有多个前缀匹配: {}", s, m.iter().map(|x| format!("{}/{}", proj, x)).collect::<Vec<_>>().join(", "))),
        }
    } else if ctx.store.data.projects.iter().any(|p| p.id.starts_with(spec)) {
        let proj = ctx.store.resolve_project(spec)?.id.clone();
        let proj_obj = ctx.store.find_project(&proj).unwrap();
        if proj_obj.services.is_empty() {
            return Err(format!("项目 \"{}\" 没有服务", proj));
        }
        Ok(proj_obj.services.iter().map(|s| ServiceKey::new(&proj, &s.id)).collect())
    } else {
        // 全局按服务 id 前缀找唯一
        let mut m: Vec<ServiceKey> = vec![];
        for p in &ctx.store.data.projects {
            for s in &p.services {
                if s.id.starts_with(spec) {
                    m.push(ServiceKey::new(&p.id, &s.id));
                }
            }
        }
        match m.len() {
            1 => Ok(m),
            0 => Err(format!("未找到项目或服务 \"{}\"", spec)),
            _ => Err(format!(
                "服务 \"{}\" 有多个前缀匹配: {}",
                spec,
                m.iter().map(|k| k.display()).collect::<Vec<_>>().join(", ")
            )),
        }
    }
}

fn run_action(ctx: &mut Ctx, spec: &str, action: &str) {
    let keys = match resolve_keys(ctx, spec) {
        Ok(k) => k,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    for key in keys {
        let r = match action {
            "start" => ctx.manager.start(&ctx.store, &ctx.data_dir, &key),
            "stop" => ctx.manager.stop(&ctx.data_dir, &key),
            "restart" => ctx.manager.restart(&ctx.store, &ctx.data_dir, &key),
            _ => Ok(String::new()),
        };
        match r {
            Ok(msg) => ok_prefix(&msg),
            Err(e) => err_prefix(&format!("{}: {}", key.display(), e)),
        }
    }
}

/// 编排事件输出：里程碑打 `[d/t] 步骤`；心跳（等待进度）仅在 TTY 下 `\r` 原地刷新，
/// 非 TTY（日志重定向）跳过以免刷屏。was_tick/last_len 用于收尾换行与残影清理。
fn print_step(ev: &orchestrate::StepEvent, was_tick: &mut bool, last_len: &mut usize) {
    use std::io::{IsTerminal, Write};
    let tty = std::io::stdout().is_terminal();
    let line = ev.text();
    if ev.tick {
        if tty {
            let pad = (*last_len).saturating_sub(line.chars().count());
            print!("\r{line}{}", " ".repeat(pad));
            let _ = std::io::stdout().flush();
            *was_tick = true;
            *last_len = line.chars().count();
        }
        return;
    }
    if *was_tick && tty {
        println!(); // 心跳行未换行，里程碑前补换行
        *last_len = 0;
    }
    *was_tick = false;
    match ev.step.kind() {
        "err" => println!("{}{}{}", RED, line, RESET),
        "warn" => println!("{}{}{}", YELLOW, line, RESET),
        _ => println!("{}", line),
    }
}

/// 项目级一键启动（编排：依赖顺序 + 端口就绪 + 失败回滚）
fn orchestrate_start(ctx: &mut Ctx, proj_id: &str) -> Result<(), String> {
    let Some(proj) = ctx.store.find_project(proj_id).cloned() else {
        err_prefix(&format!("未找到项目 \"{}\"", proj_id));
        return Err(format!("未找到项目 \"{}\"", proj_id));
    };
    let mut was_tick = false;
    let mut last_len = 0usize;
    let r = orchestrate::start_project(&mut ctx.manager, &ctx.data_dir, &proj, |e| {
        print_step(&e, &mut was_tick, &mut last_len)
    });
    match r {
        Ok(summary) => {
            ok_prefix(&summary);
            Ok(())
        }
        Err(summary) => {
            err_prefix(&summary);
            Err(summary)
        }
    }
}

/// 项目级一键停止（依赖逆序）
fn orchestrate_stop(ctx: &mut Ctx, proj_id: &str) {
    let Some(proj) = ctx.store.find_project(proj_id).cloned() else {
        err_prefix(&format!("未找到项目 \"{}\"", proj_id));
        return;
    };
    let mut was_tick = false;
    let mut last_len = 0usize;
    let summary = orchestrate::stop_project(&mut ctx.manager, &ctx.data_dir, &proj, |e| {
        print_step(&e, &mut was_tick, &mut last_len)
    });
    ok_prefix(&summary);
}

// ---------------- 工作空间与版本控制（Git/SVN 行为一致） ----------------

/// 项目的工作目录 + 检测到的 VCS 类型
fn ws_of(ctx: &Ctx, pid: &str) -> Option<(String, Option<&'static str>)> {
    let p = ctx.store.find_project(pid)?;
    let vcs = p.workdir.as_deref().and_then(|d| servicepilot::vcs::detect(std::path::Path::new(d)));
    p.workdir.clone().map(|d| (d, vcs))
}

/// ws bind <项目> <目录> | ws unbind <项目> | ws show [项目]
pub fn ws_cmd(ctx: &mut Ctx, args: &[String]) {
    match args.first().map(|s| s.as_str()) {
        Some("bind") => {
            let (Some(pid), Some(dir)) = (args.get(1), args.get(2)) else {
                err_prefix("用法: ws bind <项目> <目录>");
                return;
            };
            let dir = dir.trim().trim_end_matches(['/', '\\']);
            if dir.is_empty() {
                err_prefix("工作目录不能为空");
                return;
            }
            if !std::path::Path::new(dir).is_dir() {
                err_prefix(&format!("目录不存在: {dir}"));
                return;
            }
            let Some(p) = ctx.store.find_project_mut(pid) else {
                err_prefix(&format!("未找到项目 \"{pid}\""));
                return;
            };
            p.workdir = Some(dir.to_string());
            if let Err(e) = ctx.store.save() {
                err_prefix(&e);
                return;
            }
            let vcs = servicepilot::vcs::detect(std::path::Path::new(dir));
            ok_prefix(&format!(
                "项目 {pid} 已绑定工作空间 {dir}（版本控制: {}）",
                vcs.unwrap_or("未检测到 Git/SVN")
            ));
        }
        Some("unbind") => {
            let Some(pid) = args.get(1) else {
                err_prefix("用法: ws unbind <项目>");
                return;
            };
            let Some(p) = ctx.store.find_project_mut(pid) else {
                err_prefix(&format!("未找到项目 \"{pid}\""));
                return;
            };
            if p.workdir.is_none() {
                err_prefix(&format!("项目 {pid} 未绑定工作空间"));
                return;
            }
            p.workdir = None;
            if let Err(e) = ctx.store.save() {
                err_prefix(&e);
                return;
            }
            ok_prefix(&format!("项目 {pid} 已解除工作空间绑定"));
        }
        Some("show") | None => {
            if ctx.store.data.projects.is_empty() {
                err_prefix("还没有项目");
                return;
            }
            for p in &ctx.store.data.projects {
                match ws_of(ctx, &p.id) {
                    Some((d, Some(v))) => ok_prefix(&format!("⎇ {} ({}) → {} [{}]", p.id, p.name, d, v)),
                    Some((d, None)) => ok_prefix(&format!("⎇ {} ({}) → {} [未检测到 Git/SVN]", p.id, p.name, d)),
                    None => ok_prefix(&format!("○ {} ({}) 未绑定", p.id, p.name)),
                }
            }
        }
        Some(other) => err_prefix(&format!("未知子命令 \"{other}\"；用法: ws bind|unbind|show")),
    }
}

fn need_ws(ctx: &Ctx, pid: &str) -> Option<(String, String)> {
    match ws_of(ctx, pid) {
        Some((d, Some(v))) => Some((d, v.to_string())),
        Some((_, None)) => {
            err_prefix("工作目录未检测到 Git/SVN 仓库（.git 或 .svn）");
            None
        }
        None => {
            err_prefix(&format!("项目 {pid} 未绑定工作空间（ws bind <项目> <目录>）"));
            None
        }
    }
}

/// vcs log <项目> [条数]
pub fn vcs_log_cmd(ctx: &mut Ctx, args: &[String]) {
    let Some(pid) = args.first() else {
        err_prefix("用法: vcs log <项目> [条数]");
        return;
    };
    let limit: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20).clamp(1, 100);
    let Some((dir, vcs)) = need_ws(ctx, pid) else { return };
    match servicepilot::vcs::log(std::path::Path::new(&dir), &vcs, limit) {
        Ok(commits) if commits.is_empty() => ok_prefix("仓库还没有提交记录"),
        Ok(commits) => {
            for c in &commits {
                let rev: String = c.revision.chars().take(8).collect();
                let date: String = c.date.chars().take(19).collect::<String>().replace('T', " ");
                println!("{}{}{} {} {} {}", GREEN, rev, RESET, c.author, date, c.message);
                for f in &c.files {
                    println!("    {}{}{} {}", YELLOW, f.action, RESET, f.path);
                }
            }
            ok_prefix(&format!("共 {} 条提交记录", commits.len()));
        }
        Err(e) => err_prefix(&e),
    }
}

/// vcs status <项目>
pub fn vcs_status_cmd(ctx: &mut Ctx, args: &[String]) {
    let Some(pid) = args.first() else {
        err_prefix("用法: vcs status <项目>");
        return;
    };
    let Some((dir, vcs)) = need_ws(ctx, pid) else { return };
    match servicepilot::vcs::status(std::path::Path::new(&dir), &vcs) {
        Ok(changes) if changes.is_empty() => ok_prefix("没有待提交的变更"),
        Ok(changes) => {
            for f in &changes {
                println!("{}{}{} {}", YELLOW, f.action, RESET, f.path);
            }
            ok_prefix(&format!("共 {} 个待提交变更", changes.len()));
        }
        Err(e) => err_prefix(&e),
    }
}

pub fn cmd_start(ctx: &mut Ctx, args: &[String]) {
    if args.first().map(|s| s.as_str()) == Some("--all") {
        let projs: Vec<String> = ctx
            .store
            .data
            .projects
            .iter()
            .filter(|p| !p.services.is_empty())
            .map(|p| p.id.clone())
            .collect();
        if projs.is_empty() {
            err_prefix("没有任何服务可启动");
            return;
        }
        let mut failed = 0;
        for pid in &projs {
            if orchestrate_start(ctx, pid).is_err() {
                failed += 1;
            }
        }
        if failed > 0 {
            err_prefix(&format!("--all 启动完成，其中 {} 个项目失败", failed));
        } else {
            ok_prefix(&format!("--all 启动完成，共 {} 个项目全部就绪", projs.len()));
        }
        return;
    }
    let Some(spec) = args.first() else {
        err_prefix("用法: start <项目>/<服务> | <项目> | --all");
        return;
    };
    // 项目级（含前缀匹配）→ 一键启动编排；否则按单个服务启动
    match ctx.store.resolve_project(spec) {
        Ok(p) => {
            let pid = p.id.clone();
            let _ = orchestrate_start(ctx, &pid);
        }
        Err(_) => run_action(ctx, spec, "start"),
    }
}

pub fn cmd_stop(ctx: &mut Ctx, args: &[String]) {
    if args.first().map(|s| s.as_str()) == Some("--all") {
        let projs: Vec<String> = ctx
            .store
            .data
            .projects
            .iter()
            .filter(|p| !p.services.is_empty())
            .map(|p| p.id.clone())
            .collect();
        if projs.is_empty() {
            err_prefix("没有任何已配置的项目");
            return;
        }
        for pid in &projs {
            orchestrate_stop(ctx, pid);
        }
        return;
    }
    let Some(spec) = args.first() else {
        err_prefix("用法: stop <项目>/<服务> | <项目> | --all");
        return;
    };
    match ctx.store.resolve_project(spec) {
        Ok(p) => {
            let pid = p.id.clone();
            orchestrate_stop(ctx, &pid);
        }
        Err(_) => run_action(ctx, spec, "stop"),
    }
}

pub fn cmd_restart(ctx: &mut Ctx, args: &[String]) {
    let Some(spec) = args.first() else {
        err_prefix("用法: restart <项目>/<服务> | <项目> | --all");
        return;
    };
    if spec == "--all" {
        let keys: Vec<ServiceKey> = ctx
            .store
            .data
            .projects
            .iter()
            .flat_map(|p| p.services.iter().map(|s| ServiceKey::new(&p.id, &s.id)))
            .collect();
        for key in keys {
            match ctx.manager.restart(&ctx.store, &ctx.data_dir, &key) {
                Ok(msg) => ok_prefix(&msg),
                Err(e) => err_prefix(&format!("{}: {}", key.display(), e)),
            }
        }
        return;
    }
    run_action(ctx, spec, "restart");
}

/// 状态总览表（无服务的项目也要列出，否则「添加了项目却看不到」）
pub fn cmd_status(ctx: &mut Ctx) {
    ctx.manager.poll();
    let mut rows: Vec<Vec<String>> = vec![vec![
        "PROJECT".into(),
        "SERVICE".into(),
        "STATE".into(),
        "PORT".into(),
        "PID".into(),
        "UPTIME/EXIT".into(),
        "NAME".into(),
    ]];
    let mut any = false;
    for p in &ctx.store.data.projects {
        any = true;
        if p.services.is_empty() {
            rows.push(vec![
                p.id.clone(),
                "-".into(),
                format!("{}---{}", GRAY, RESET),
                "-".into(),
                "-".into(),
                "-".into(),
                "（暂无服务，用 svc add 添加）".into(),
            ]);
            continue;
        }
        for s in &p.services {
            let key = ServiceKey::new(&p.id, &s.id);
            let (state, pid, up) = match ctx.manager.state_of(&key) {
                Some((RunState::Running, Some(pid), Some(t))) => (
                    format!("{}RUNNING{}", GREEN, RESET),
                    pid.to_string(),
                    util::fmt_duration((chrono::Local::now() - t).num_seconds()),
                ),
                Some((RunState::Exited(c), _, _)) => (
                    format!("{}EXITED{}{}", YELLOW, c.map(|x| format!("({})", x)).unwrap_or_default(), RESET),
                    "-".into(),
                    "-".into(),
                ),
                _ => (format!("{}STOPPED{}", GRAY, RESET), "-".into(), "-".into()),
            };
            let port = s.port.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
            rows.push(vec![p.id.clone(), s.id.clone(), state, port, pid, up, s.name.clone()]);
        }
    }
    if !any {
        println!("{}当前没有任何配置。用 proj add / svc add 添加。{}", GRAY, RESET);
        return;
    }
    util::print_table(&rows[1..], &[14, 14, 18, 7, 8, 12, 24]);
}

// ---------------- 日志 ----------------

/// logs [-f] <proj/svc> [n]
pub fn cmd_logs(ctx: &mut Ctx, args: &[String], stop: &dyn Fn() -> bool) {
    let mut follow = false;
    let mut rest: Vec<&String> = vec![];
    for a in args {
        if a == "-f" || a == "--follow" {
            follow = true;
        } else {
            rest.push(a);
        }
    }
    let Some(spec) = rest.first() else {
        err_prefix("用法: logs [-f] <项目>/<服务> [行数]");
        return;
    };
    let keys = match resolve_keys(ctx, spec) {
        Ok(k) => k,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    if keys.len() != 1 {
        err_prefix("logs 需要定位到唯一服务（用 项目/服务 形式）");
        return;
    }
    let key = &keys[0];
    let path = Manager::log_path(&ctx.data_dir, key);
    let n: usize = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(50);
    if follow {
        if let Err(e) = logsink::follow(&path, n, stop) {
            err_prefix(&e);
        }
    } else {
        match logsink::tail(&path, n) {
            Ok(lines) => {
                let total = lines.len();
                if total == 0 {
                    println!("{}（暂无日志）{}", GRAY, RESET);
                }
                for l in &lines {
                    println!("{}", l);
                }
                println!("{}── 共 {} 行，文件: {}{}", GRAY, total, path.display(), RESET);
            }
            Err(e) => err_prefix(&e),
        }
    }
}
