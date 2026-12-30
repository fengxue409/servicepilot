//! 命令实现：REPL 与一次性子命令共用。

use servicepilot::ipc;
use servicepilot::manager::{Manager, RunState, ServiceKey};
use servicepilot::logsink;
use servicepilot::orchestrate;
use servicepilot::store::{unique_clone_id, Project, ServiceCfg, Store};
use servicepilot::util::{self, color::*};
use std::path::PathBuf;
use std::time::{Duration, Instant};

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
        [--build <构建命令>] [--build-timeout <秒>] [--classpath <a;b;c>]
        添加服务；port=就绪检测端口，deps=依赖的服务（一键启动先启），
        order=同层启动顺序（小者先），wait=端口就绪等待秒数（默认 30），
        build=启动前构建（失败不启动），classpath=注入 CLASSPATH 的条目（; 分隔）
  svc edit <项目> <id> [--name <新名称>] [--cmd ...] [--dir ...] [--env K=V]...
        [--env-del K]... [--port <n>] [--order <n>] [--deps ...] [--wait <秒>]
        [--build ...] [--build-timeout <秒>] [--classpath ...]
        编辑服务配置；省略的字段保留原值；--port 0 / --deps \"\" / --build \"\"
        等传空值即清除该项；运行中的服务编辑后重启才生效
  svc build <项目>/<服务> | <项目> [--full]
        只执行启动前构建（不启动服务），输出进服务日志；
        用于编译验证或提前产出部署物。默认增量：自上次成功构建后
        工作目录无变更则直接跳过（缓存命中）；--full 忽略缓存强制全量。
        运行中服务拒绝构建（devtools 边跑边 clean 竞态）；同服务并发构建互斥
  svc clone <项目> <id> [新id]       克隆服务（命令/目录/环境/端口/依赖全保留）
  svc rm <项目> <id>                 删除服务
  svc show <项目> <id>               查看服务配置
  svc mv <项目> <id> up|down         上移/下移服务（侧栏顺序=启动顺序同步）
端口检测
  ports list [项目]                  TCP 监听端口总览；带项目只列其配置端口
                                     （占用行含 PID/进程名，空闲行单独标注）
  ports kill-port <端口> [--yes]     清理占用指定端口的进程（--yes 跳过确认）
  ports kill-pid <PID> [--yes]       按 PID 强制结束进程（--yes 跳过确认）
运行控制（服务均为后台守护式：启动后 CLI 立即返回，终端不被占用；
CLI 与 GUI 共享运行状态，任一侧启动的服务在另一侧可见可停）
  start  <项目>/<服务> | <项目> | --all [--wait <秒>] [--no-build] [--full-build]
        启动；<项目> = 一键启动（按依赖顺序启动 + 端口就绪等待，任一失败自动
        回滚本次已启动的服务）；单服务加 --wait <秒> 则轮询端口就绪后才返回；
        --no-build 跳过启动前构建（仅单服务；先 svc build 自行编译后免构建拉起）；
        --full-build 强制全量构建（忽略增量缓存，仅单服务；
        默认增量：工作目录无变更自动跳过构建）
  stop   <项目>/<服务> | <项目> | --all   停止（<项目> 按依赖逆序停止）
  restart <项目>/<服务> | <项目> | --all [--no-build] [--full-build]
        重启（--no-build 跳过启动前构建 / --full-build 强制全量构建，仅单服务）
  redeploy <项目>/<服务> [--no-build] [--full-build] [--wait <秒>]
        一键重新部署（AI 推荐工作流）：停止（如在跑）→ 等旧进程真正退出 →
        启动前构建（--no-build 跳过 / --full-build 强制全量；默认增量，无变更跳过）
        → 免构建启动 → 端口就绪等待（默认 60 秒）；
        任一步失败输出原因并以退出码 1 结束（AI/脚本拿确定性信号）
  status | list                       服务状态总览（STATE/PID/运行时长；
                                      异常退出的服务附带失败原因摘要）
工作空间与版本控制
  ws bind <项目> <目录>               绑定工作空间（本地工作目录）
  ws unbind <项目>                    解除绑定
  ws show                             查看各项目绑定状态与版本控制类型
  vcs log <项目> [条数]               提交历史（作者/时间/信息/变更文件）
  vcs status <项目>                   待提交（未提交）变更列表
  vcs export <项目> <开始> <结束|latest> [目标目录]
                                      区间导出变更文件包（按目录结构拷出 + 变更清单.txt）
  vcs patch <项目> <开始> <结束|latest> [补丁包.zip]
                                      区间导出补丁包（变更文件按目录结构打进 zip）
                                      省略目标时导出到「桌面\\ServicePilot导出\\」（git 支持哈希前缀）
  vcs patch-diff <项目> <补丁包.zip>   补丁包与工作副本比对摘要（新增/变更/二进制/冲突）
  vcs patch-import <项目> <zip> [--all | --file <路径>]...
                                      补丁包导入（整包/按文件；行级选择请用 GUI 导入弹窗）
日志
  logs <项目>/<服务> [行数]           查看最近日志（默认 50 行；logs x/y 3 = 最近 3 行）
  logs -f <项目>/<服务> [行数]        跟读日志（REPL 中按回车退出）；
                                      webpack 进度行自动单行原地刷新，不刷屏
其他
  gui      打开图形管理台（合并版单文件：无参数/双击运行即进入 GUI）
  cli      进入交互式命令行（REPL）模式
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
        proxy_listeners: Vec::new(),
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

/// svc add / svc edit 共用的可选参数集合：
/// Option 外层 = 用户是否提供（edit 省略即保留原值）；
/// Option 内层 = 清除语义（--port 0 / --wait 0 / --build-timeout 0 / --deps "" 等）。
#[derive(Default, Debug)]
pub struct SvcEdits {
    pub name: Option<String>,
    pub command: Option<String>,
    pub workdir: Option<String>,
    pub env_upsert: std::collections::BTreeMap<String, String>,
    pub env_del: Vec<String>,
    pub port: Option<Option<u16>>,
    pub depends_on: Option<Vec<String>>,
    pub order: Option<i32>,
    pub wait_secs: Option<Option<u64>>,
    pub build_command: Option<String>,
    pub build_timeout_secs: Option<Option<u64>>,
    pub classpath: Option<Vec<String>>,
}

/// add / edit 共用的服务参数解析：add 要求 --cmd 必填且取值不得为空，
/// edit 允许一切缺省（保留原值）、空值表示清除。校验错误统一返回 Err 文本。
pub fn parse_svc_args(args: &[String], is_add: bool) -> Result<SvcEdits, String> {
    let mut o = SvcEdits::default();
    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let val = |i: &mut usize| -> Result<String, String> {
            let v = args.get(*i + 1).cloned().ok_or_else(|| format!("{flag} 缺少参数"))?;
            *i += 2;
            Ok(v)
        };
        match flag {
            "--cmd" | "-c" => {
                let v = val(&mut i)?;
                if is_add && v.trim().is_empty() {
                    return Err("--cmd 启动命令不能为空".into());
                }
                o.command = Some(v);
            }
            "--name" => {
                let v = val(&mut i)?;
                if v.trim().is_empty() {
                    return Err("--name 不能为空".into());
                }
                o.name = Some(v);
            }
            "--dir" | "-d" => {
                o.workdir = Some(val(&mut i)?);
            }
            "--env" | "-e" => {
                let kv = val(&mut i)?;
                match kv.split_once('=') {
                    Some((k, _)) if k.trim().is_empty() => {
                        return Err(format!("--env 参数格式应为 K=V，收到 \"{kv}\""));
                    }
                    Some((k, v)) => {
                        o.env_upsert.insert(k.trim().to_string(), v.to_string());
                    }
                    None => return Err(format!("--env 参数格式应为 K=V，收到 \"{kv}\"")),
                }
            }
            "--env-del" => {
                let k = val(&mut i)?;
                if k.trim().is_empty() {
                    return Err("--env-del 缺少要删除的环境变量名".into());
                }
                o.env_del.push(k.trim().to_string());
            }
            "--port" => {
                let v = val(&mut i)?;
                let p = v.parse::<u16>().map_err(|_| format!("--port 应为 0~65535 的端口号，收到 \"{v}\"（0 表示清除）"))?;
                if is_add && p == 0 {
                    return Err("--port 应为 1~65535 的端口号".into());
                }
                o.port = Some(if p == 0 { None } else { Some(p) });
            }
            "--order" => {
                let v = val(&mut i)?;
                o.order = Some(v.parse::<i32>().map_err(|_| format!("--order 应为整数，收到 \"{v}\""))?);
            }
            "--deps" => {
                let v = val(&mut i)?;
                let ids: Vec<String> = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                if ids.is_empty() && is_add {
                    return Err("--deps 应为逗号分隔的服务 id，如 --deps db,cache".into());
                }
                for d in &ids {
                    if !util::valid_id(d) {
                        return Err(format!("--deps 中的服务 id \"{d}\" 含非法字符"));
                    }
                }
                o.depends_on = Some(ids);
            }
            "--wait" => {
                let v = val(&mut i)?;
                let n = v.parse::<u64>().map_err(|_| format!("--wait 应为 0~600 的秒数，收到 \"{v}\"（0 表示清除）"))?;
                if n > 600 {
                    return Err(format!("--wait 应为 0~600 的秒数，收到 \"{v}\""));
                }
                if is_add && n == 0 {
                    return Err("--wait 应为 1~600 的秒数".into());
                }
                o.wait_secs = Some(if n == 0 { None } else { Some(n) });
            }
            "--build" => {
                let v = val(&mut i)?;
                if is_add && v.trim().is_empty() {
                    return Err("--build 构建命令不能为空（清除构建请用 svc edit，传空串）".into());
                }
                o.build_command = Some(v);
            }
            "--build-timeout" => {
                let v = val(&mut i)?;
                let n = v.parse::<u64>().map_err(|_| format!("--build-timeout 应为 0~3600 的秒数，收到 \"{v}\"（0 表示清除）"))?;
                if n > 3600 {
                    return Err(format!("--build-timeout 应为 0~3600 的秒数，收到 \"{v}\""));
                }
                if is_add && n == 0 {
                    return Err("--build-timeout 应为 1~3600 的秒数".into());
                }
                o.build_timeout_secs = Some(if n == 0 { None } else { Some(n) });
            }
            "--classpath" => {
                let v = val(&mut i)?;
                // Windows CLASSPATH 分隔符 ; 拆分为条目；edit 时多次提供即合并覆盖
                let entries: Vec<String> = v.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                o.classpath = Some(match o.classpath.take() {
                    Some(prev) if !entries.is_empty() => {
                        let mut all = prev;
                        all.extend(entries);
                        all
                    }
                    Some(prev) => prev,
                    None => entries,
                });
            }
            other => {
                let supported = "--cmd/--dir/--env/--port/--order/--deps/--wait/--build/--build-timeout/--classpath/--name/--env-del";
                return Err(format!("未知参数 \"{other}\"（服务配置项请用 {supported}）"));
            }
        }
    }
    if is_add && o.command.is_none() {
        return Err("必须用 --cmd 提供启动命令".into());
    }
    if is_add && o.wait_secs.is_some() && o.port.is_none() {
        return Err("--wait 仅在配置了 --port 时生效".into());
    }
    Ok(o)
}

/// svc add <proj> <id> <name> --cmd <command> [--dir <dir>] [--env K=V]...
///        [--port <n>] [--order <n>] [--deps <id,id,...>] [--wait <secs>]
///        [--build <cmd>] [--build-timeout <secs>] [--classpath <a;b;c>]
pub fn svc_add(ctx: &mut Ctx, args: &[String]) {
    if args.len() < 3 {
        err_prefix("用法: svc add <项目> <id> <名称> --cmd <启动命令> [--dir <目录>] [--env K=V]... [--port <端口>] [--order <n>] [--deps <id,id>] [--wait <秒>] [--build <命令>] [--build-timeout <秒>] [--classpath <a;b;c>]");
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
    let o = match parse_svc_args(&args[3..], true) {
        Ok(o) => o,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    if o.depends_on.as_ref().is_some_and(|d| d.iter().any(|x| x == &id)) {
        err_prefix("服务不能依赖自己");
        return;
    }
    let command = o.command.unwrap_or_default();
    let workdir = o.workdir.unwrap_or_default();
    if !workdir.is_empty() && !std::path::Path::new(&workdir).is_dir() {
        err_prefix(&format!("工作目录不存在: {}", workdir));
        return;
    }
    let has_dep_cfg = o.port.flatten().is_some() || o.depends_on.as_ref().is_some_and(|d| !d.is_empty());
    ctx.store
        .find_project_mut(&proj)
        .unwrap()
        .services
        .push(ServiceCfg {
            id: id.clone(),
            name,
            command,
            workdir,
            env: o.env_upsert,
            port: o.port.flatten(),
            depends_on: o.depends_on.unwrap_or_default(),
            order: o.order.unwrap_or(0),
            wait_secs: o.wait_secs.flatten(),
            build_command: o.build_command.unwrap_or_default(),
            build_timeout_secs: o.build_timeout_secs.flatten(),
            classpath: o.classpath.unwrap_or_default(),
        });
    save(ctx);
    let mut hints: Vec<String> = Vec::new();
    if has_dep_cfg {
        hints.push(format!("含依赖/端口配置，可一键启动: start {}", proj));
    } else {
        hints.push(format!("用 start {}/{} 启动", proj, id));
    }
    if ctx
        .store
        .find_project(&proj)
        .unwrap()
        .services
        .iter()
        .any(|s| s.id == id && !s.build_command.is_empty())
    {
        hints.push("启动前会执行构建".into());
    }
    ok_prefix(&format!("服务 {}/{} 已添加（{}）", proj, id, hints.join("；")));
}

/// svc edit <项目> <id> [flags...]：编辑服务配置。
/// 省略的字段保留原值；--port 0 / --wait 0 / --build-timeout 0 / --deps "" /
/// --build "" / --classpath "" / --dir "" 表示清除对应配置项。
/// 运行中的服务允许编辑（提示重启后生效）。
pub fn svc_edit(ctx: &mut Ctx, args: &[String]) {
    if args.len() < 2 {
        err_prefix("用法: svc edit <项目> <id> [--name <新名称>] [--cmd ...] [--dir ...] [--env K=V]... [--env-del K]... [--port <n>] [--order <n>] [--deps ...] [--wait <秒>] [--build ...] [--build-timeout <秒>] [--classpath ...]（help 查看清除语义）");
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
    if ctx.store.find_project(&proj).unwrap().services.iter().all(|s| s.id != id) {
        err_prefix(&format!("项目 {} 下未找到服务 \"{}\"", proj, id));
        return;
    }
    let o = match parse_svc_args(&args[2..], false) {
        Ok(o) => o,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    if o.depends_on.as_ref().is_some_and(|d| d.iter().any(|x| x == &id)) {
        err_prefix("服务不能依赖自己");
        return;
    }
    // 组合校验：wait 生效前提是有端口（清除端口而保留 wait 同样非法）
    let (cur_port, cur_wait) = {
        let s = ctx.store.find_project(&proj).unwrap().services.iter().find(|s| s.id == id).unwrap();
        (s.port, s.wait_secs)
    };
    let new_port = o.port.unwrap_or(cur_port);
    let new_wait = o.wait_secs.unwrap_or(cur_wait);
    if new_port.is_none() && new_wait.is_some() {
        err_prefix("--wait 仅在配置了 --port 时生效（--port 0 需同时 --wait 0）");
        return;
    }
    // 工作目录存在性：非空新值必须存在；--dir "" 表示清除（回退继承当前目录）
    if let Some(wd) = o.workdir.as_deref() {
        if !wd.is_empty() && !std::path::Path::new(wd).is_dir() {
            err_prefix(&format!("工作目录不存在: {}", wd));
            return;
        }
    }
    let mut changed: Vec<String> = Vec::new();
    {
        let p = ctx.store.find_project_mut(&proj).unwrap();
        let Some(s) = p.services.iter_mut().find(|s| s.id == id) else { unreachable!() };
        if let Some(v) = o.name {
            changed.push(format!("名称→{}", v));
            s.name = v;
        }
        if let Some(v) = o.command {
            changed.push(format!("命令→{}", v));
            s.command = v;
        }
        if let Some(v) = o.workdir {
            changed.push(if v.is_empty() { "目录→（清除）".into() } else { format!("目录→{}", v) });
            s.workdir = v;
        }
        for (k, v) in o.env_upsert {
            changed.push(format!("环境 {}→{}", k, if v.is_empty() { "（空）" } else { &v }));
            s.env.insert(k, v);
        }
        for k in o.env_del {
            if s.env.remove(&k).is_some() {
                changed.push(format!("环境 {}→（删除）", k));
            }
        }
        if let Some(v) = o.port {
            changed.push(match v {
                Some(p) => format!("端口→{}", p),
                None => "端口→（清除）".into(),
            });
            s.port = v;
        }
        if let Some(v) = o.depends_on {
            changed.push(if v.is_empty() { "依赖→（清除）".into() } else { format!("依赖→{}", v.join(",")) });
            s.depends_on = v;
        }
        if let Some(v) = o.order {
            changed.push(format!("顺序→{}", v));
            s.order = v;
        }
        if let Some(v) = o.wait_secs {
            changed.push(match v {
                Some(w) => format!("等待→{}s", w),
                None => "等待→（清除）".into(),
            });
            s.wait_secs = v;
        }
        if let Some(v) = o.build_command {
            changed.push(if v.is_empty() { "构建→（清除）".into() } else { format!("构建→{}", v) });
            s.build_command = v;
        }
        if let Some(v) = o.build_timeout_secs {
            changed.push(match v {
                Some(t) => format!("构建超时→{}s", t),
                None => "构建超时→（清除）".into(),
            });
            s.build_timeout_secs = v;
        }
        if let Some(v) = o.classpath {
            changed.push(if v.is_empty() { "CLASSPATH→（清除）".into() } else { format!("CLASSPATH→{} 条", v.len()) });
            s.classpath = v;
        }
    }
    if changed.is_empty() {
        err_prefix("没有提供任何要修改的字段（--cmd/--dir/--env/--port/--order/--deps/--wait/--build/--build-timeout/--classpath/--name）");
        return;
    }
    save(ctx);
    let running = {
        ctx.manager.poll();
        matches!(ctx.manager.state_of(&ServiceKey::new(&proj, &id)), Some((RunState::Running, _, _)))
    };
    let running_hint = if running { "；服务运行中，重启后生效" } else { "" };
    ok_prefix(&format!("服务 {}/{} 已更新: {}{}", proj, id, changed.join("，"), running_hint));
}

/// svc build <项目>/<服务> | <项目> [--full]：只执行启动前构建（不启动服务）。
/// 默认增量：自上次成功构建后无文件变更则跳过（缓存命中）；--full 忽略缓存强制全量。
/// 输出与启动路径完全一致地追加进服务日志；用于编译验证或提前产出部署物。
pub fn svc_build(ctx: &mut Ctx, args: &[String]) {
    let mut full = false;
    let mut specs: Vec<&str> = Vec::new();
    for a in args {
        if a == "--full" {
            full = true;
        } else {
            specs.push(a.as_str());
        }
    }
    let Some(spec) = specs.first() else {
        err_prefix("用法: svc build <项目>/<服务> | <项目> [--full]");
        return;
    };
    let keys = match resolve_keys(ctx, spec) {
        Ok(k) => k,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let mut failed = 0usize;
    let mut skipped = 0usize;
    for key in &keys {
        let Some(cfg) = ctx
            .store
            .find_project(&key.proj)
            .and_then(|p| p.services.iter().find(|s| s.id == key.svc))
            .cloned()
        else {
            continue;
        };
        if cfg.build_command.trim().is_empty() {
            err_prefix(&format!("{}: 未配置构建命令（svc edit --build 设置）", key.display()));
            skipped += 1;
            continue;
        }
        // devtools 冲突规避：运行中服务的类文件正被 JVM 热加载，此时 clean/覆盖
        // 会让上下文刷新落在「类已删、未编完」的窗口 → 启动失败（2026-10-29 P0）
        if matches!(ctx.manager.state_of(&key), Some((RunState::Running, _, _))) {
            err_prefix(&format!(
                "{}: 服务正在运行，拒绝构建——运行中 clean 会触发 devtools 类丢失竞态。请先 stop，或用 restart（先停后构建再启动）",
                key.display()
            ));
            failed += 1;
            continue;
        }
        // 工作目录解析与 start_cfg 一致：服务目录优先，不存在先拦截
        let wd = if !cfg.workdir.trim().is_empty() {
            let wd = PathBuf::from(cfg.workdir.trim());
            if !wd.is_dir() {
                err_prefix(&format!("{}: 工作目录不存在: {}", key.display(), wd.display()));
                failed += 1;
                continue;
            }
            Some(wd)
        } else {
            None
        };
        let log_file = Manager::log_path(&ctx.data_dir, &key);
        if let Some(parent) = log_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        println!(
            "{}构建 {}:{} {}{}",
            CYAN,
            key.display(),
            RESET,
            cfg.build_command,
            if full { "（--full 强制全量）" } else { "" }
        );
        match servicepilot::manager::run_build_ex(&cfg, wd.as_deref(), &log_file, Some(key), full) {
            Ok(o) => {
                if o.skipped {
                    ok_prefix(&format!("{} 增量构建缓存命中: {}（未执行构建命令；强制重建用 svc build {} --full）", key.display(), o.note, key.display()));
                } else {
                    ok_prefix(&format!("{} 构建完成（耗时 {} 秒），日志: {}", key.display(), o.secs, log_file.display()));
                }
            }
            Err(e) => {
                err_prefix(&format!("{}: {}", key.display(), e));
                failed += 1;
            }
        }
    }
    if failed > 0 {
        err_prefix(&format!("构建完成: {} 成功 / {} 失败{}", keys.len() - failed - skipped, failed, if skipped > 0 { format!(" / {} 未配置构建", skipped) } else { String::new() }));
    } else if skipped > 0 {
        err_prefix(&format!("构建完成: {} 成功 / {} 未配置构建", keys.len() - skipped, skipped));
    }
}

// ---------------- 端口检测与清理 ----------------

/// ports list [项目]：TCP 监听端口总览；带项目只列该项目配置的端口
/// （占用行含 PID/进程名并标注所属服务，配置但空闲的端口单独一行）。
pub fn ports_list(ctx: &mut Ctx, args: &[String]) {
    let listening = match servicepilot::ports::list_listening() {
        Ok(l) => l,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let Some(proj_spec) = args.first() else {
        println!("{}{:<8}{:<9}{}{}", BOLD, "PORT", "PID", "NAME", RESET);
        for o in &listening {
            println!("  {:<8}{:<9}{}", o.port, o.pid, o.name);
        }
        ok_prefix(&format!("共 {} 个 TCP 监听端口", listening.len()));
        return;
    };
    let proj = match ctx.store.resolve_project(proj_spec) {
        Ok(p) => p.id.clone(),
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    // 配置端口 → 服务 id 列表（多服务共用一个端口时逐一标注）
    let mut configured: Vec<(u16, Vec<String>)> = Vec::new();
    for s in &ctx.store.find_project(&proj).unwrap().services {
        if let Some(p) = s.port {
            match configured.iter_mut().find(|(pp, _)| *pp == p) {
                Some((_, ids)) => ids.push(s.id.clone()),
                None => configured.push((p, vec![s.id.clone()])),
            }
        }
    }
    if configured.is_empty() {
        err_prefix(&format!("项目 {} 没有配置任何端口（svc add --port / svc edit --port）", proj));
        return;
    }
    configured.sort_by_key(|(p, _)| *p);
    for (port, sids) in &configured {
        let owners: Vec<_> = listening.iter().filter(|o| o.port == *port).collect();
        if owners.is_empty() {
            println!("  {}{:<8}{} 空闲（配置: {}）", GRAY, port, RESET, sids.join("/"));
        } else {
            for o in &owners {
                println!("  {}{:<8}{} PID {:<7} {}（{}）", GREEN, port, RESET, o.pid, o.name, sids.join("/"));
            }
        }
    }
    let busy = configured.iter().filter(|(p, _)| listening.iter().any(|o| o.port == *p)).count();
    ok_prefix(&format!("项目 {} 配置 {} 个端口: {} 占用 / {} 空闲", proj, configured.len(), busy, configured.len() - busy));
}

/// 清理前的用户确认：--yes 直接放行；交互终端读 y/N；非交互终端拒绝（安全默认）
fn confirm_kill(targets: &[(u32, String)], yes: bool) -> bool {
    use std::io::{IsTerminal, Write};
    if yes {
        return true;
    }
    if !std::io::stdin().is_terminal() {
        err_prefix("非交互终端下清理操作需要 --yes 显式确认");
        return false;
    }
    println!("将强制结束以下进程（进程内未保存的数据将丢失）:");
    for (pid, name) in targets {
        println!("  PID {:<8} {}", pid, name);
    }
    print!("确认清理？[y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn print_kill_outcomes(outcomes: &[servicepilot::ports::KillOutcome]) {
    for o in outcomes {
        if o.ok {
            ok_prefix(&format!("PID {} ({}) 已结束", o.pid, o.name));
        } else {
            err_prefix(&format!("PID {} ({}): {}", o.pid, o.name, o.msg));
        }
    }
}

/// ports kill-port <端口> [--yes]：清理占用指定端口的进程
///（先查 targets → 确认 → 杀；kill_port 是确认后杀的一体函数，这里需要把确认插在中间）
pub fn ports_kill_port(args: &[String]) {
    let Some(p) = args.first().and_then(|s| s.parse::<u16>().ok()) else {
        err_prefix("用法: ports kill-port <端口> [--yes]");
        return;
    };
    let listening = match servicepilot::ports::list_listening() {
        Ok(l) => l,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let targets: Vec<(u32, String)> = listening
        .iter()
        .filter(|o| o.port == p)
        .map(|o| (o.pid, o.name.clone()))
        .collect();
    if targets.is_empty() {
        ok_prefix(&format!("端口 {} 当前空闲", p));
        return;
    }
    if !confirm_kill(&targets, args.iter().any(|a| a == "--yes" || a == "-y")) {
        err_prefix("已取消");
        return;
    }
    let results = servicepilot::ports::kill_pids(&targets);
    print_kill_outcomes(&results);
}

/// ports kill-pid <PID> [--yes]：按 PID 强制结束进程（系统保留 PID 由后端拒绝）
pub fn ports_kill_pid(args: &[String]) {
    let Some(pid) = args.first().and_then(|s| s.parse::<u32>().ok()) else {
        err_prefix("用法: ports kill-pid <PID> [--yes]");
        return;
    };
    let name = servicepilot::ports::list_listening()
        .ok()
        .and_then(|l| l.iter().find(|o| o.pid == pid).map(|o| o.name.clone()))
        .unwrap_or_else(|| "<未知进程>".into());
    if !confirm_kill(&[(pid, name.clone())], args.iter().any(|a| a == "--yes" || a == "-y")) {
        err_prefix("已取消");
        return;
    }
    let results = servicepilot::ports::kill_pids(&[(pid, name)]);
    print_kill_outcomes(&results);
}

/// ports 子命令入口
pub fn ports_cmd(ctx: &mut Ctx, args: &[String]) {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => ports_list(ctx, if args.first().map(|s| s.as_str()) == Some("list") { &args[1..] } else { args }),
        Some("kill-port") => ports_kill_port(&args[1..]),
        Some("kill-pid") => ports_kill_pid(&args[1..]),
        Some(other) => {
            err_prefix(&format!("未知子命令 \"{other}\"；用法: ports list [项目] | kill-port <端口> [--yes] | kill-pid <PID> [--yes]"));
        }
    }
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
    if !s.build_command.is_empty() {
        println!("  构建: {}（启动前执行，超时 {}s）", s.build_command, s.build_timeout_secs.unwrap_or(600));
    }
    if !s.classpath.is_empty() {
        println!("  CLASSPATH: {}", s.classpath.join(";"));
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

fn run_action(ctx: &mut Ctx, spec: &str, action: &str, skip_build: bool, full_build: bool) {
    let keys = match resolve_keys(ctx, spec) {
        Ok(k) => k,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    // skip_build 时改用 -nobuild 后缀 op，full_build 用 -full 后缀，GUI dispatch 据此分流
    let op = if skip_build && action != "stop" {
        format!("{action}-nobuild")
    } else if full_build {
        format!("{action}-full")
    } else {
        action.to_string()
    };
    for key in keys {
        // 优先转交 GUI 守护进程执行：GUI（用户启动，不受限终端 Job 约束）spawn
        // 的服务才能脱离 AI 沙箱等受限终端存活；GUI 未在位才本地直启
        match ipc::try_forward(&ctx.data_dir, &op, &key.display()) {
            Some(r) => match r {
                Ok(msg) => ok_prefix(&format!("[GUI 代执行] {msg}")),
                Err(e) => err_prefix(&format!("{}: {}", key.display(), e)),
            },
            None => {
                let r = match (action, skip_build, full_build) {
                    ("start", false, false) => ctx.manager.start(&ctx.store, &ctx.data_dir, &key),
                    ("start", true, _) => ctx.manager.start_skip_build(&ctx.store, &ctx.data_dir, &key),
                    ("start", false, true) => ctx.manager.start_full_build(&ctx.store, &ctx.data_dir, &key),
                    ("stop", _, _) => ctx.manager.stop(&ctx.data_dir, &key),
                    ("restart", false, false) => ctx.manager.restart(&ctx.store, &ctx.data_dir, &key),
                    ("restart", true, _) => ctx.manager.restart_skip_build(&ctx.store, &ctx.data_dir, &key),
                    ("restart", false, true) => ctx.manager.restart_full_build(&ctx.store, &ctx.data_dir, &key),
                    _ => Ok(String::new()),
                };
                match r {
                    Ok(msg) => ok_prefix(&msg),
                    Err(e) => err_prefix(&format!("{}: {}", key.display(), e)),
                }
            }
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
    // 优先转交 GUI 守护进程编排（服务由 GUI spawn 才能脱离受限终端存活）
    if let Some(r) = ipc::try_forward(&ctx.data_dir, "start-project", proj_id) {
        return match r {
            Ok(summary) => {
                ok_prefix(&format!("[GUI 代执行] {summary}"));
                Ok(())
            }
            Err(summary) => {
                err_prefix(&summary);
                Err(summary)
            }
        };
    }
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
    if let Some(r) = ipc::try_forward(&ctx.data_dir, "stop-project", proj_id) {
        match r {
            Ok(summary) => ok_prefix(&format!("[GUI 代执行] {summary}")),
            Err(summary) => err_prefix(&summary),
        }
        return;
    }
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

/// vcs export <项目> <开始> <结束|latest> [目标目录]
/// 区间变更文件按原目录结构拷出，附变更清单.txt（部署增量包）
pub fn vcs_export_cmd(ctx: &mut Ctx, args: &[String]) {
    let [pid, start, end] = if args.len() >= 3 { [args[0].as_str(), args[1].as_str(), args[2].as_str()] } else {
        err_prefix("用法: vcs export <项目> <开始版本> <结束版本|latest> [目标目录]");
        return;
    };
    let Some((dir, vcs)) = need_ws(ctx, pid) else { return };
    let dest = args.get(3).map(std::path::PathBuf::from).unwrap_or_else(|| default_export_dir(pid, start, end, false));
    match servicepilot::vcs::export_files(std::path::Path::new(&dir), &vcs, pid, start, end, &dest) {
        Ok(s) => ok_prefix(&s),
        Err(e) => err_prefix(&e),
    }
}

/// vcs patch <项目> <开始> <结束|latest> [zip路径]
/// 区间变更文件打包 zip 补丁包（按目录结构 + 变更清单）
pub fn vcs_patch_cmd(ctx: &mut Ctx, args: &[String]) {
    let [pid, start, end] = if args.len() >= 3 { [args[0].as_str(), args[1].as_str(), args[2].as_str()] } else {
        err_prefix("用法: vcs patch <项目> <开始版本> <结束版本|latest> [补丁包.zip]");
        return;
    };
    let Some((dir, vcs)) = need_ws(ctx, pid) else { return };
    let dest = args.get(3).map(std::path::PathBuf::from).unwrap_or_else(|| default_export_dir(pid, start, end, true));
    match servicepilot::vcs::export_patch(std::path::Path::new(&dir), &vcs, pid, start, end, &dest) {
        Ok(s) => ok_prefix(&s),
        Err(e) => err_prefix(&e),
    }
}

/// CLI 省略目标路径时的默认导出位置：桌面\ServicePilot导出\<项目>-<起>~<止>-<时间戳>
fn default_export_dir(proj: &str, start: &str, end: &str, zip: bool) -> std::path::PathBuf {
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

/// vcs patch-diff <项目> <zip>：补丁包与工作副本比对摘要
pub fn vcs_patch_diff_cmd(ctx: &mut Ctx, args: &[String]) {
    let [pid, zip] = if args.len() >= 2 { [args[0].as_str(), args[1].as_str()] } else {
        err_prefix("用法: vcs patch-diff <项目> <补丁包.zip>");
        return;
    };
    let Some((dir, vcs)) = need_ws(ctx, pid) else { return };
    match servicepilot::patch::load_patch(std::path::Path::new(&dir), std::path::Path::new(zip), &vcs) {
        Ok(d) => {
            for r in &d.rejected {
                println!("{}✗ {} — {}{}", RED, r.0, r.1, RESET);
            }
            for f in &d.files {
                let tag = match f.status.as_str() {
                    "new" => format!("{}新增{}", GREEN, RESET),
                    "same" => format!("{}一致{}", RESET, RESET),
                    "changed" => format!("{}变更{}", YELLOW, RESET),
                    "binary" => format!("{}二进制{}", YELLOW, RESET),
                    "oversize" => format!("{}超大{}", YELLOW, RESET),
                    s => s.to_string(),
                };
                let conf = if f.conflict { " ⚠本地有未提交修改" } else { "" };
                println!("{tag} {} (+{} -{}){}",
                    f.path, f.ins_count, f.del_count, conf);
            }
            let n = d.files.len();
            ok_prefix(&format!("共 {} 个文件，拒绝 {} 条", n, d.rejected.len()));
        }
        Err(e) => err_prefix(&e),
    }
}

/// vcs patch-import <项目> <zip> [--all | --file <路径>]...：补丁包导入（行级选择经 GUI）
pub fn vcs_patch_import_cmd(ctx: &mut Ctx, args: &[String]) {
    let Some(pid) = args.first() else {
        err_prefix("用法: vcs patch-import <项目> <补丁包.zip> [--all | --file <路径>]...");
        return;
    };
    let Some(zip) = args.get(1) else {
        err_prefix("用法: vcs patch-import <项目> <补丁包.zip> [--all | --file <路径>]...");
        return;
    };
    let mut all = false;
    let mut files: Vec<String> = Vec::new();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--all" => all = true,
            "--file" => match args.get(i + 1) {
                Some(f) => {
                    files.push(f.replace('\\', "/").trim_start_matches('/').to_string());
                    i += 1;
                }
                None => {
                    err_prefix("--file 需要跟文件路径");
                    return;
                }
            },
            other => {
                err_prefix(&format!("未知参数: {other}（--all 全包导入；--file <路径> 按文件整文件导入；行级导入请用 GUI）"));
                return;
            }
        }
        i += 1;
    }
    if !all && files.is_empty() {
        err_prefix("未指定导入范围：--all 全包导入，或 --file <路径> 按文件导入（可多次）");
        return;
    }
    let Some((dir, vcs)) = need_ws(ctx, pid) else { return };
    // 先比对：--all 跳过 same；--file 校验路径存在
    let d = match servicepilot::patch::load_patch(std::path::Path::new(&dir), std::path::Path::new(zip), &vcs) {
        Ok(d) => d,
        Err(e) => {
            err_prefix(&e);
            return;
        }
    };
    let known: std::collections::HashSet<&str> = d.files.iter().map(|f| f.path.as_str()).collect();
    for f in &files {
        if !known.contains(f.as_str()) {
            err_prefix(&format!("补丁包中不存在文件: {f}（拒绝导入）"));
            return;
        }
    }
    let selections: Vec<servicepilot::patch::FileSelection> = d
        .files
        .iter()
        .filter(|f| f.status != "same")
        .map(|f| servicepilot::patch::FileSelection {
            path: f.path.clone(),
            mode: if all || files.iter().any(|p| p == &f.path) { "all".into() } else { "none".into() },
            lines: vec![],
            wc_hash: Some(f.wc_hash.clone()),
        })
        .collect();
    match servicepilot::patch::apply_patch(std::path::Path::new(&dir), std::path::Path::new(zip), &vcs, &selections) {
        Ok(r) => {
            for f in &r.files {
                let tag = match f.action.as_str() {
                    "applied" => format!("{}✓{}", GREEN, RESET),
                    "failed" => format!("{}✗{}", RED, RESET),
                    _ => format!("{}—{}", YELLOW, RESET),
                };
                println!("{tag} {}: {}", f.path, f.detail);
            }
            ok_prefix(&format!("导入完成：成功 {}，跳过 {}，失败 {}", r.applied, r.skipped, r.failed));
        }
        Err(e) => err_prefix(&e),
    }
}

pub fn cmd_start(ctx: &mut Ctx, args: &[String]) {
    // --wait <秒>：单服务启动后轮询端口就绪再返回（AI/脚本拿确定性信号，避免盲等）
    // --no-build：跳过启动前构建（仅单服务；先 svc build 自行编译好再免构建拉起）
    // --full-build：强制全量构建（忽略增量构建缓存，仅单服务）
    let mut wait_secs: Option<u64> = None;
    let mut no_build = false;
    let mut full_build = false;
    let mut rest: Vec<String> = vec![];
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wait" | "-w" => match args.get(i + 1).and_then(|s| s.parse::<u64>().ok()) {
                Some(n @ 1..=600) => {
                    wait_secs = Some(n);
                    i += 2;
                }
                _ => {
                    err_prefix("--wait 需要跟 1~600 的秒数，如 --wait 60");
                    return;
                }
            },
            "--no-build" => {
                no_build = true;
                i += 1;
            }
            "--full-build" => {
                full_build = true;
                i += 1;
            }
            s => {
                rest.push(s.to_string());
                i += 1;
            }
        }
    }
    let args = rest;
    if no_build && full_build {
        err_prefix("--no-build 与 --full-build 互斥：一个跳过构建、一个强制全量构建");
        return;
    }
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
        err_prefix("用法: start <项目>/<服务> | <项目> | --all [--wait <秒>]");
        return;
    };
    // 项目级（含前缀匹配）→ 一键启动编排（本身就带端口就绪等待，--wait 无意义）；否则按单个服务启动
    match ctx.store.resolve_project(spec) {
        Ok(p) => {
            if no_build {
                err_prefix("--no-build 仅支持单服务（start <项目>/<服务>）；一键启动始终执行启动前构建");
                return;
            }
            if full_build {
                err_prefix("--full-build 仅支持单服务（start <项目>/<服务>）；一键启动走增量构建（无变更自动跳过）");
                return;
            }
            let pid = p.id.clone();
            let _ = orchestrate_start(ctx, &pid);
        }
        Err(_) => {
            if wait_secs.is_none() {
                run_action(ctx, spec, "start", no_build, full_build);
                return;
            }
            // --wait 路径：需要唯一定位到单服务并取到端口配置
            let keys = match resolve_keys(ctx, spec) {
                Ok(k) => k,
                Err(e) => {
                    err_prefix(&e);
                    return;
                }
            };
            if keys.len() != 1 {
                err_prefix(&format!(
                    "--wait 需要唯一定位服务，\"{}\" 匹配到 {} 个（用 项目/服务 全名）",
                    spec,
                    keys.len()
                ));
                return;
            }
            let key = keys[0].clone();
            let port = ctx
                .store
                .find_project(&key.proj)
                .and_then(|p| p.services.iter().find(|s| s.id == key.svc))
                .and_then(|s| s.port);
            // 优先 GUI 守护进程代启；GUI 不在位才本地直启
            let fwd_op = if no_build {
                "start-nobuild"
            } else if full_build {
                "start-full"
            } else {
                "start"
            };
            let r = match ipc::try_forward(&ctx.data_dir, fwd_op, &key.display()) {
                Some(Ok(msg)) => Ok(format!("[GUI 代执行] {msg}")),
                Some(Err(e)) => Err(e),
                None => {
                    if no_build {
                        ctx.manager.start_skip_build(&ctx.store, &ctx.data_dir, &key)
                    } else {
                        ctx.manager.start(&ctx.store, &ctx.data_dir, &key)
                    }
                }
            };
            match r {
                Ok(msg) => {
                    ok_prefix(&msg);
                    let Some(port) = port else {
                        err_prefix("服务未配置端口，无法等待就绪（用 svc edit 加 --port 后重试）");
                        return;
                    };
                    let secs = wait_secs.unwrap();
                    println!("{}等待端口 {port} 就绪（最多 {secs} 秒）…{}", GRAY, RESET);
                    if wait_port_ready(port, Duration::from_secs(secs)) {
                        ok_prefix(&format!("服务 {} 就绪（端口 {port} 可连接）", key.display()));
                    } else {
                        err_prefix(&format!(
                            "端口 {port} 在 {secs} 秒内未就绪；进程可能仍在启动中（查日志: logs {}）",
                            key.display()
                        ));
                    }
                }
                Err(e) => err_prefix(&format!("{}: {}", key.display(), e)),
            }
        }
    }
}

/// TCP 端口就绪探测：connect 成功即认为服务可接受请求（轮询间隔 300ms）。
/// 直连 127.0.0.1 的裸 TCP，不受 HTTP 代理环境变量影响。
pub fn wait_port_ready(port: u16, timeout: Duration) -> bool {
    use std::net::{SocketAddr, TcpStream};
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = Instant::now() + timeout;
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(300));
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
        Err(_) => run_action(ctx, spec, "stop", false, false),
    }
}

pub fn cmd_restart(ctx: &mut Ctx, args: &[String]) {
    // --no-build：跳过启动前构建（仅单服务；先 svc build 自行编译好再免构建重启）
    // --full-build：强制全量构建（忽略增量构建缓存，仅单服务）
    let mut no_build = false;
    let mut full_build = false;
    let mut rest: Vec<String> = vec![];
    for a in args {
        match a.as_str() {
            "--no-build" => no_build = true,
            "--full-build" => full_build = true,
            _ => rest.push(a.clone()),
        }
    }
    let args = rest;
    if no_build && full_build {
        err_prefix("--no-build 与 --full-build 互斥：一个跳过构建、一个强制全量构建");
        return;
    }
    let Some(spec) = args.first() else {
        err_prefix("用法: restart <项目>/<服务> | <项目> | --all [--no-build] [--full-build]");
        return;
    };
    if spec == "--all" {
        if no_build || full_build {
            err_prefix("--no-build / --full-build 仅支持单服务（restart <项目>/<服务>）");
            return;
        }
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
    // 项目级一键重启不存在（restart <项目> 走 resolve_keys 单服务定位）；
    run_action(ctx, spec, "restart", no_build, full_build);
}

// ---------------- redeploy：AI 推荐工作流一键化 ----------------

/// 解析 redeploy 参数：单个服务 spec + --no-build / --full-build + --wait <秒>（默认 60）
fn parse_redeploy_args(args: &[String]) -> Result<(Option<String>, bool, bool, u64), String> {
    let mut spec: Option<String> = None;
    let mut no_build = false;
    let mut full_build = false;
    let mut wait = 60u64;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--no-build" => no_build = true,
            "--full-build" => full_build = true,
            "--wait" | "-w" => {
                match args.get(i + 1).and_then(|s| s.parse::<u64>().ok()).filter(|n| (1..=600).contains(n)) {
                    Some(v) => {
                        wait = v;
                        i += 1;
                    }
                    None => return Err("--wait 需要跟 1~600 的秒数，如 --wait 60".into()),
                }
            }
            s if s.starts_with('-') => {
                return Err(format!("未知参数 \"{s}\"（支持 --no-build / --full-build / --wait <秒>）"))
            }
            s => {
                if spec.is_some() {
                    return Err(format!("多余的参数 \"{s}\"；redeploy 仅支持单个服务（用 项目/服务 全名）"));
                }
                spec = Some(s.to_string());
            }
        }
        i += 1;
    }
    if no_build && full_build {
        return Err("--no-build 与 --full-build 互斥：一个跳过构建、一个强制全量构建".into());
    }
    Ok((spec, no_build, full_build, wait))
}

/// redeploy <项目>/<服务> [--no-build] [--full-build] [--wait <秒>]：AI 推荐工作流一键化。
/// 停止（如在跑）→ 等旧进程真正退出 → 启动前构建（--no-build 跳过；增量检测无变更跳过，
/// --full-build 强制全量）→ 免构建启动 → 端口就绪等待；端口超时则从 svc.log 提取启动
/// 失败原因。任一步失败返回 false（一次性命令模式据此 exit(1)，AI/脚本拿确定性信号）。
pub fn cmd_redeploy(ctx: &mut Ctx, args: &[String]) -> bool {
    let (spec, no_build, full_build, wait_secs) = match parse_redeploy_args(args) {
        Ok(v) => v,
        Err(e) => {
            err_prefix(&e);
            return false;
        }
    };
    let Some(spec) = spec else {
        err_prefix("用法: redeploy <项目>/<服务> [--no-build] [--full-build] [--wait <秒>]");
        return false;
    };
    let keys = match resolve_keys(ctx, &spec) {
        Ok(k) => k,
        Err(e) => {
            err_prefix(&e);
            return false;
        }
    };
    if keys.len() != 1 {
        err_prefix(&format!("redeploy 需要唯一定位服务，\"{spec}\" 匹配到 {} 个（用 项目/服务 全名）", keys.len()));
        return false;
    }
    let key = keys[0].clone();
    let Some(cfg) = ctx
        .store
        .find_project(&key.proj)
        .and_then(|p| p.services.iter().find(|s| s.id == key.svc))
        .cloned()
    else {
        err_prefix(&format!("未找到服务 {}", key.display()));
        return false;
    };
    let log_file = Manager::log_path(&ctx.data_dir, &key);

    // 第 1 步：停止运行中的服务，并等旧进程真正退出
    if matches!(ctx.manager.state_of(&key), Some((RunState::Running, _, _))) {
        let old_pid = ctx.manager.state_of(&key).and_then(|(_, p, _)| p);
        println!("{}[1/4] 停止运行中的服务 {}…{}", GRAY, key.display(), RESET);
        let r = match ipc::try_forward(&ctx.data_dir, "stop", &key.display()) {
            Some(Ok(msg)) => {
                ok_prefix(&format!("[GUI 代执行] {msg}"));
                Ok(())
            }
            Some(Err(e)) => Err(e),
            None => ctx.manager.stop(&ctx.data_dir, &key).map(|msg| {
                ok_prefix(&msg);
            }),
        };
        if let Err(e) = r {
            err_prefix(&format!("{}: 停止失败: {}", key.display(), e));
            return false;
        }
        // stop 的进程终止是异步收尾：devtools 竞态窗口内绝不能开始 clean，
        // 必须等旧进程真正退出（PID 探测，不依赖本地子进程句柄）
        if let Some(pid) = old_pid {
            let deadline = Instant::now() + Duration::from_secs(30);
            while Manager::process_alive(pid) {
                if Instant::now() >= deadline {
                    err_prefix(&format!(
                        "旧进程 {pid} 在 30 秒内仍未退出，取消构建（devtools 竞态防护）；可用 ports kill-pid {pid} --yes 强杀后重试"
                    ));
                    return false;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            ok_prefix(&format!("旧进程 {pid} 已退出"));
        }
    } else {
        println!("{}[1/4] 服务未在运行，跳过停止{}", GRAY, RESET);
    }

    // 第 2 步：启动前构建（--no-build 跳过；构建锁 + Maven 探测由 run_build 内置）
    if no_build {
        println!("{}[2/4] --no-build：跳过构建（假定部署物已就位）{}", GRAY, RESET);
    } else if cfg.build_command.trim().is_empty() {
        println!("{}[2/4] 未配置构建命令，跳过构建{}", GRAY, RESET);
    } else {
        println!("{}[2/4] 构建 {}:{} {}{}", GRAY, key.display(), RESET, CYAN, RESET);
        println!("  {}", cfg.build_command);
        let wd = if !cfg.workdir.trim().is_empty() {
            let wd = PathBuf::from(cfg.workdir.trim());
            if !wd.is_dir() {
                err_prefix(&format!("{}: 工作目录不存在: {}", key.display(), wd.display()));
                return false;
            }
            Some(wd)
        } else {
            None
        };
        if let Some(parent) = log_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match servicepilot::manager::run_build_ex(&cfg, wd.as_deref(), &log_file, Some(&key), full_build) {
            Ok(o) => {
                if o.skipped {
                    ok_prefix(&format!("增量构建缓存命中: {}（强制重建加 --full-build）", o.note));
                } else {
                    ok_prefix(&format!("构建完成（耗时 {} 秒）", o.secs));
                }
            }
            Err(e) => {
                err_prefix(&format!("{}: 构建失败: {}", key.display(), e));
                return false;
            }
        }
    }

    // 第 3 步：免构建启动（优先转交 GUI 守护进程，服务才能脱离受限终端存活）
    println!("{}[3/4] 启动服务 {}…{}", GRAY, key.display(), RESET);
    let r = match ipc::try_forward(&ctx.data_dir, "start-nobuild", &key.display()) {
        Some(Ok(msg)) => Ok(format!("[GUI 代执行] {msg}")),
        Some(Err(e)) => Err(e),
        None => ctx.manager.start_skip_build(&ctx.store, &ctx.data_dir, &key),
    };
    let start_msg = match r {
        Ok(msg) => {
            ok_prefix(&msg);
            msg
        }
        Err(e) => {
            err_prefix(&format!("{}: 启动失败: {}", key.display(), e));
            return false;
        }
    };
    let _ = start_msg;

    // 第 4 步：端口就绪等待；超时提取启动失败原因
    match cfg.port {
        None => {
            ok_prefix(&format!("服务 {} 重新部署完成（未配置端口，跳过就绪等待）", key.display()));
            true
        }
        Some(port) => {
            println!("{}[4/4] 等待端口 {port} 就绪（最多 {wait_secs} 秒）…{}", GRAY, RESET);
            if wait_port_ready(port, Duration::from_secs(wait_secs)) {
                ok_prefix(&format!("服务 {} 重新部署完成（端口 {port} 就绪）", key.display()));
                true
            } else {
                // 给日志一点落盘时间再提取失败原因
                std::thread::sleep(Duration::from_secs(2));
                err_prefix(&format!("端口 {port} 在 {wait_secs} 秒内未就绪"));
                match servicepilot::manager::extract_fail_reason(&log_file) {
                    Some(reason) => err_prefix(&format!("└ 启动失败原因: {reason}")),
                    None => err_prefix(&format!(
                        "└ 日志中未提取到启动失败原因（进程可能仍在启动中；查日志: logs {}）",
                        key.display()
                    )),
                }
                false
            }
        }
    }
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

    // 崩溃感知：EXITED 行附带「上次为何起不来」单行摘要（从 svc.log 提取），
    // 配合 GUI 告警，服务静默退出不再只能翻日志发现（复盘 P1③）
    let mut printed = false;
    for p in &ctx.store.data.projects {
        for s in &p.services {
            let key = ServiceKey::new(&p.id, &s.id);
            if !matches!(ctx.manager.state_of(&key), Some((RunState::Exited(_), _, _))) {
                continue;
            }
            let crash = ctx.manager.latest_crash(&key);
            let log_file = Manager::log_path(&ctx.data_dir, &key);
            let reason = servicepilot::manager::extract_fail_reason(&log_file);
            if crash.is_none() && reason.is_none() {
                continue;
            }
            if !printed {
                println!();
                printed = true;
            }
            let head = match crash {
                Some(c) => format!(
                    "{} 上次异常退出（PID {}，退出码 {}，{}）",
                    key.display(),
                    c.pid,
                    c.exit_code.map(|x| x.to_string()).unwrap_or_else(|| "未知".into()),
                    c.at.format("%H:%M:%S")
                ),
                None => format!("{} 上次异常退出", key.display()),
            };
            println!("{}⚠ {}{}", YELLOW, head, RESET);
            if let Some(r) = reason {
                println!("{}  └ {}{}", YELLOW, r, RESET);
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn a(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn add_requires_cmd() {
        assert!(parse_svc_args(&a(&["--port", "8000"]), true).is_err());
    }

    #[test]
    fn add_parses_all_flags() {
        let o = parse_svc_args(
            &a(&[
                "--cmd", "java -jar x.jar",
                "--dir", "D:/w",
                "--env", "A=1", "--env", "B=2",
                "--port", "8000",
                "--order", "-3",
                "--deps", "db,cache",
                "--wait", "45",
                "--build", "mvn.cmd package",
                "--build-timeout", "900",
                "--classpath", "target/classes;lib/*",
            ]),
            true,
        )
        .unwrap();
        assert_eq!(o.command.as_deref(), Some("java -jar x.jar"));
        assert_eq!(o.workdir.as_deref(), Some("D:/w"));
        assert_eq!(o.env_upsert.get("A").map(String::as_str), Some("1"));
        assert_eq!(o.env_upsert.len(), 2);
        assert_eq!(o.port, Some(Some(8000)));
        assert_eq!(o.order, Some(-3));
        assert_eq!(o.depends_on, Some(vec!["db".to_string(), "cache".to_string()]));
        assert_eq!(o.wait_secs, Some(Some(45)));
        assert_eq!(o.build_command.as_deref(), Some("mvn.cmd package"));
        assert_eq!(o.build_timeout_secs, Some(Some(900)));
        assert_eq!(o.classpath, Some(vec!["target/classes".to_string(), "lib/*".to_string()]));
    }

    #[test]
    fn add_rejects_bad_values() {
        assert!(parse_svc_args(&a(&["--cmd", "x", "--port", "0"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--port", "99999"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--wait", "0"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--wait", "601"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--wait", "60"]), true).is_err(), "wait 配置而 port 未配置应报错");
        assert!(parse_svc_args(&a(&["--cmd", "x", "--build-timeout", "0"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--build", ""]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--deps", "  "]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--env", "=V"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--env", "A"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd", "x", "--oops"]), true).is_err());
        assert!(parse_svc_args(&a(&["--cmd"]), true).is_err(), "缺值报错");
    }

    #[test]
    fn edit_defaults_to_keep_and_zero_clears() {
        let o = parse_svc_args(
            &a(&["--port", "0", "--deps", "", "--build", "", "--wait", "0", "--build-timeout", "0", "--dir", ""]),
            false,
        )
        .unwrap();
        assert_eq!(o.port, Some(None));
        assert_eq!(o.depends_on, Some(vec![]));
        assert_eq!(o.build_command, Some(String::new()));
        assert_eq!(o.wait_secs, Some(None));
        assert_eq!(o.build_timeout_secs, Some(None));
        assert_eq!(o.workdir, Some(String::new()));
        // 全缺省 = 无修改（edit 应用层据此拒绝空操作）
        let o = parse_svc_args(&[], false).unwrap();
        assert!(o.command.is_none() && o.port.is_none() && o.order.is_none());
    }

    #[test]
    fn edit_classpath_merge_and_split() {
        let o = parse_svc_args(&a(&["--classpath", "a;b", "--classpath", ";c;"]), false).unwrap();
        assert_eq!(o.classpath, Some(vec!["a".to_string(), "b".to_string(), "c".to_string()]));
        let o = parse_svc_args(&a(&["--classpath", ""]), false).unwrap();
        assert_eq!(o.classpath, Some(vec![]));
    }

    #[test]
    fn add_classpath_split_and_trim() {
        let o = parse_svc_args(&a(&["--cmd", "x", "--classpath", "a; b ;c"]), true).unwrap();
        assert_eq!(o.classpath, Some(vec!["a".to_string(), "b".to_string(), "c".to_string()]));
    }

    #[test]
    fn edit_accepts_empty_name_and_env_del() {
        let o = parse_svc_args(&a(&["--name", "新名", "--env", "A=", "--env-del", "OLD"]), false).unwrap();
        assert_eq!(o.name.as_deref(), Some("新名"));
        assert_eq!(o.env_upsert.get("A").map(String::as_str), Some(""));
        assert_eq!(o.env_del, vec!["OLD".to_string()]);
    }
}

#[cfg(test)]
mod wait_tests {
    use super::*;

    #[test]
    fn port_ready_true_for_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(wait_port_ready(port, Duration::from_secs(2)));
    }

    #[test]
    fn port_ready_false_when_closed() {
        // 先绑定拿到空闲端口再释放，确保没有监听者
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        assert!(!wait_port_ready(port, Duration::from_millis(600)));
    }
}

#[cfg(test)]
mod redeploy_tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_spec_flags_and_default_wait() {
        let (spec, no_build, full_build, wait) = parse_redeploy_args(&a(&["TTV3/backend-dev"])).unwrap();
        assert_eq!(spec.as_deref(), Some("TTV3/backend-dev"));
        assert!(!no_build);
        assert!(!full_build);
        assert_eq!(wait, 60);
    }

    #[test]
    fn parses_no_build_and_wait() {
        let (spec, no_build, full_build, wait) = parse_redeploy_args(&a(&["p/s", "--no-build", "--wait", "90"])).unwrap();
        assert_eq!(spec.as_deref(), Some("p/s"));
        assert!(no_build);
        assert!(!full_build);
        assert_eq!(wait, 90);
    }

    #[test]
    fn parses_full_build_flag() {
        let (_, no_build, full_build, _) = parse_redeploy_args(&a(&["p/s", "--full-build"])).unwrap();
        assert!(full_build);
        assert!(!no_build);
        // 互斥
        assert!(parse_redeploy_args(&a(&["p/s", "--no-build", "--full-build"])).is_err());
    }

    #[test]
    fn rejects_out_of_range_wait() {
        assert!(parse_redeploy_args(&a(&["p/s", "--wait", "0"])).is_err());
        assert!(parse_redeploy_args(&a(&["p/s", "--wait", "601"])).is_err());
        assert!(parse_redeploy_args(&a(&["p/s", "--wait"])).is_err());
    }

    #[test]
    fn rejects_unknown_flag_and_extra_spec() {
        assert!(parse_redeploy_args(&a(&["p/s", "--frobnicate"])).is_err());
        assert!(parse_redeploy_args(&a(&["p/s", "p2/s2"])).is_err());
    }

    #[test]
    fn empty_args_ok_with_no_spec() {
        let (spec, no_build, full_build, wait) = parse_redeploy_args(&a(&[])).unwrap();
        assert!(spec.is_none());
        assert!(!no_build);
        assert!(!full_build);
        assert_eq!(wait, 60);
    }
}
