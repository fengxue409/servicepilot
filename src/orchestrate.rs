//! 项目级一键启动/停止编排：
//! - 按 depends_on 拓扑排序（order 权重 + 声明顺序稳定），检测未知依赖与循环依赖
//! - 配置了 port 的服务：启动后等待端口就绪才算成功（可配 wait_secs，默认 30s）
//! - 任一服务启动失败：给出明确错误，并回滚停止本次已拉起的服务（不动先前已在运行的服务）
//! - 一键停止：按依赖逆序停止

use crate::activity::Phase;
use crate::manager::{Manager, RunState, ServiceKey};
use crate::store::Project;
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

pub const DEFAULT_WAIT_SECS: u64 = 30;
const POLL_INTERVAL_MS: u64 = 400;
/// 未配置端口时的进程存活观察期
const STABILITY_MS: u64 = 800;

/// 编排过程事件（CLI 实时打印 / GUI 收集展示）
#[derive(Debug, Clone)]
pub enum Step {
    SkipRunning(String),
    Spawned(String, u32),
    WaitingPort(String, u16, u64),
    /// 端口等待期心跳：服务、端口、已等待秒数、上限秒数（每 ~2s 一次）
    WaitingTick(String, u16, u64, u64),
    Ready(String, Option<u16>),
    Failed(String, String),
    Rollback(String),
    StopSkip(String),
    Stopped(String),
}

impl Step {
    /// 纯文本（无 ANSI 颜色），CLI/GUI 共用
    pub fn line(&self) -> String {
        match self {
            Step::SkipRunning(k) => format!("○ {k} 已在运行，跳过"),
            Step::Spawned(k, pid) => format!("✔ {k} 已启动 (PID {pid})"),
            Step::WaitingPort(k, port, secs) => format!("… {k} 等待端口 {port} 就绪（最多 {secs}s）"),
            Step::WaitingTick(k, port, el, secs) => format!("… {k} 等待端口 {port} 就绪（{el}s/{secs}s）"),
            Step::Ready(k, Some(port)) => format!("✔ {k} 就绪（端口 {port} 已监听）"),
            Step::Ready(k, None) => format!("✔ {k} 就绪（进程存活）"),
            Step::Failed(k, why) => format!("✘ {k} 启动失败：{why}"),
            Step::Rollback(k) => format!("↩ 回滚：已停止 {k}"),
            Step::StopSkip(k) => format!("○ {k} 未在运行，跳过"),
            Step::Stopped(k) => format!("✔ {k} 已停止"),
        }
    }

    /// ok | warn | err（CLI 用它着色）
    pub fn kind(&self) -> &'static str {
        match self {
            Step::Failed(..) => "err",
            Step::Rollback(_) | Step::SkipRunning(_) | Step::StopSkip(_) => "warn",
            _ => "ok",
        }
    }
}

/// 进度：已完成步骤 / 总步骤
#[derive(Debug, Clone, Copy)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

impl Progress {
    /// 统一格式前缀 [已完成/总步骤]
    pub fn tag(&self) -> String {
        format!("[{}/{}]", self.done, self.total)
    }
}

/// 事件 = 步骤 + 进度。tick=true 是等待期心跳（GUI 实时刷新，CLI 仅 TTY 原地刷新）。
/// frac ∈ [0,1)：当前步骤内部的子进度（如端口等待已耗时长度的比例），
/// 百分比 = (done + frac) / total —— 让长等待期间百分比也在走。
#[derive(Debug, Clone)]
pub struct StepEvent {
    pub step: Step,
    pub progress: Progress,
    pub tick: bool,
    pub frac: f32,
}

impl StepEvent {
    /// 里程碑步骤：done + 0
    pub fn milestone(step: Step, progress: Progress) -> StepEvent {
        StepEvent { step, progress, tick: false, frac: 0.0 }
    }

    fn pct(&self) -> u8 {
        let p = &self.progress;
        if p.total == 0 {
            return 100;
        }
        (((p.done as f32 + self.frac) / p.total as f32) * 100.0).round().clamp(0.0, 100.0) as u8
    }

    /// 统一展示文本：里程碑 `[d/t] ✔ …`；心跳 `(pct%) …`
    pub fn text(&self) -> String {
        if self.tick {
            format!("({}%) {}", self.pct(), self.step.line())
        } else {
            format!("{} {}", self.progress.tag(), self.step.line())
        }
    }
}

/// 拓扑排序：返回 services 下标的启动顺序。
/// 错误：未知依赖 / 自依赖 / 循环依赖。
pub fn planned_order(proj: &Project) -> Result<Vec<usize>, String> {
    let n = proj.services.len();
    let idx: std::collections::HashMap<&str, usize> =
        proj.services.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();

    let mut indegree = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n]; // 依赖者：dep -> 依赖它的服务
    for (i, s) in proj.services.iter().enumerate() {
        for dep in &s.depends_on {
            let Some(&j) = idx.get(dep.as_str()) else {
                return Err(format!("服务 \"{}\" 依赖了不存在的服务 \"{}\"（本项目的服务: {}）", s.id, dep,
                    proj.services.iter().map(|x| x.id.as_str()).collect::<Vec<_>>().join(", ")));
            };
            if j == i {
                return Err(format!("服务 \"{}\" 依赖了自己", s.id));
            }
            indegree[i] += 1;
            dependents[j].push(i);
        }
    }

    // Kahn：可用节点里取 (order, 声明下标) 最小者，保证顺序稳定
    let mut avail: Vec<usize> = (0..n).filter(|&i| indegree[i] == 0).collect();
    let mut out = Vec::with_capacity(n);
    while !avail.is_empty() {
        avail.sort_by_key(|&i| (proj.services[i].order, i));
        let i = avail.remove(0);
        out.push(i);
        for &d in &dependents[i] {
            indegree[d] -= 1;
            if indegree[d] == 0 {
                avail.push(d);
            }
        }
    }
    if out.len() != n {
        let stuck: Vec<&str> = (0..n).filter(|i| !out.contains(i)).map(|i| proj.services[i].id.as_str()).collect();
        return Err(format!("服务依赖存在循环，无法排序: {}", stuck.join(" → ")));
    }
    Ok(out)
}

/// 项目内端口冲突/占用预检（启动前快速失败，避免等到端口超时才报错）
pub fn check_ports(proj: &Project) -> Result<(), String> {
    let mut seen: std::collections::HashMap<u16, &str> = std::collections::HashMap::new();
    for s in &proj.services {
        let Some(p) = s.port else { continue };
        if let Some(prev) = seen.insert(p, s.id.as_str()) {
            return Err(format!("端口冲突：服务 \"{}\" 与 \"{}\" 都配置了端口 {}", prev, s.id, p));
        }
    }
    Ok(())
}

/// 等待端口就绪：每 ~2s 经 ev 发一次心跳（进度百分比随已等待时长前进）
fn wait_ready(
    mgr: &mut Manager,
    key: &ServiceKey,
    port: u16,
    secs: u64,
    ev: &mut impl FnMut(StepEvent),
    base: Progress,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(secs.max(1));
    let start = Instant::now();
    let mut last_tick = 0u64;
    loop {
        // 用户点了「停止」：中止就绪等待，交由编排层回滚（真正终止已拉起的进程）
        if crate::activity::cancel_requested(&key.display()) {
            return Err("启动已取消（用户终止），已中止就绪等待".to_string());
        }
        mgr.poll();
        if let Some((RunState::Exited(code), _, _)) = mgr.state_of(key) {
            return Err(format!(
                "进程在端口 {} 就绪前退出{}",
                port,
                code.map(|c| format!("（退出码 {c}）")).unwrap_or_default()
            ));
        }
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(());
        }
        let elapsed = start.elapsed().as_secs();
        if elapsed >= last_tick + 2 && elapsed < secs.max(1) {
            last_tick = elapsed;
            ev(StepEvent {
                step: Step::WaitingTick(key.display(), port, elapsed, secs),
                progress: base,
                tick: true,
                frac: elapsed as f32 / secs.max(1) as f32,
            });
        }
        if Instant::now() >= deadline {
            return Err(format!("端口 {port} 在 {secs}s 内未就绪（服务可能启动慢、端口配置错或启动即失败，可查看服务日志）"));
        }
        std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
    }
}

fn wait_stable(mgr: &mut Manager, key: &ServiceKey) -> Result<(), String> {
    std::thread::sleep(Duration::from_millis(STABILITY_MS));
    if crate::activity::cancel_requested(&key.display()) {
        return Err("启动已取消（用户终止）".to_string());
    }
    mgr.poll();
    if let Some((RunState::Exited(code), _, _)) = mgr.state_of(key) {
        return Err(format!(
            "进程启动后立即退出{}",
            code.map(|c| format!("（退出码 {c}）")).unwrap_or_default()
        ));
    }
    Ok(())
}

/// 一键启动项目全部服务。
/// 事件经 `ev` 实时回调（含 [d/t] 进度与等待期心跳）；返回 Ok(总结) = 全部就绪，
/// Err(总结) = 失败且已回滚。先前已在运行的服务只跳过、不重复启动，回滚时也不会误停它们。
/// 接收已克隆的 proj（调用方不应在编排期间持有 store 锁）。
pub fn start_project(
    mgr: &mut Manager,
    data_dir: &Path,
    proj: &Project,
    mut ev: impl FnMut(StepEvent),
) -> Result<String, String> {
    if proj.services.is_empty() {
        return Err(format!("项目 \"{}\" 没有服务", proj.id));
    }
    let proj_id = &proj.id;
    let order = planned_order(proj)?;
    check_ports(proj)?;

    // 端口被外部程序占用的预检：目标服务没在跑、端口却已被监听。
    // 复用单服务预检（ensure_free）保证警告文案一致（含占用进程名与 PID）
    for s in &proj.services {
        let Some(p) = s.port else { continue };
        let key = ServiceKey::new(proj_id, &s.id);
        let running = matches!(mgr.state_of(&key), Some((RunState::Running, _, _)));
        if !running {
            crate::ports::ensure_free(p, &key.display())?;
        }
    }

    let total = order.len();
    let mut done = 0usize;
    let mut started: Vec<ServiceKey> = Vec::new(); // 本次拉起的（回滚用，按启动序）
    for i in order {
        let s = &proj.services[i];
        let key = ServiceKey::new(proj_id, &s.id);
        mgr.poll();
        if matches!(mgr.state_of(&key), Some((RunState::Running, _, _))) {
            done += 1;
            ev(StepEvent::milestone(Step::SkipRunning(key.display()), Progress { done, total }));
            continue;
        }

        match mgr.start_cfg(s, data_dir, &key) {
            Ok(msg) => {
                let pid = mgr.state_of(&key).and_then(|(_, pid, _)| pid).unwrap_or(0);
                ev(StepEvent::milestone(Step::Spawned(key.display(), pid), Progress { done, total }));
                let _ = msg;
                started.push(key.clone());
            }
            Err(e) => {
                ev(StepEvent::milestone(Step::Failed(key.display(), e), Progress { done, total }));
                return Err(finish_fail(mgr, data_dir, &mut started, &mut ev, &key, Progress { done, total }));
            }
        }

        // 就绪判定：期间登记为「启动中」——一键编排会长期持有 Manager 锁，
        // 界面靠这份登记才能显示「启动中」并提供可用的停止按钮
        let r = {
            let _g = crate::activity::guard(&key.display(), Phase::Starting);
            if let Some(port) = s.port {
                let secs = s.wait_secs.unwrap_or(DEFAULT_WAIT_SECS);
                ev(StepEvent::milestone(Step::WaitingPort(key.display(), port, secs), Progress { done, total }));
                wait_ready(mgr, &key, port, secs, &mut ev, Progress { done, total })
            } else {
                wait_stable(mgr, &key)
            }
        };
        if let Err(e) = r {
            ev(StepEvent::milestone(Step::Failed(key.display(), e), Progress { done, total }));
            return Err(finish_fail(mgr, data_dir, &mut started, &mut ev, &key, Progress { done, total }));
        }
        done += 1;
        ev(StepEvent::milestone(Step::Ready(key.display(), s.port), Progress { done, total }));
    }

    let n = started.len();
    Ok(format!("项目 {proj_id} 一键启动完成：本次启动 {n} 个服务，全部就绪"))
}

/// 失败收尾：逆序回滚本次拉起的服务（含刚失败的），返回总结错误
fn finish_fail(
    mgr: &mut Manager,
    data_dir: &Path,
    started: &mut Vec<ServiceKey>,
    ev: &mut impl FnMut(StepEvent),
    failed_key: &ServiceKey,
    prog: Progress,
) -> String {
    let mut rolled = 0;
    while let Some(k) = started.pop() {
        mgr.poll();
        if !matches!(mgr.state_of(&k), Some((RunState::Running, _, _))) {
            continue; // 已死的不用停
        }
        match mgr.stop(data_dir, &k) {
            Ok(_) => {
                rolled += 1;
                ev(StepEvent::milestone(Step::Rollback(k.display()), prog));
            }
            Err(e) => ev(StepEvent::milestone(
                Step::Rollback(format!("{}（停止失败: {}）", k.display(), e)),
                prog,
            )),
        }
    }
    format!(
        "一键启动中止：服务 {} 启动失败，已回滚停止 {} 个本次启动的服务（先前已在运行的服务未受影响）",
        failed_key.display(),
        rolled
    )
}

/// 一键停止：按依赖逆序（先停依赖别人最少的）。返回总结（不视为错误流程）。
pub fn stop_project(mgr: &mut Manager, data_dir: &Path, proj: &Project, mut ev: impl FnMut(StepEvent)) -> String {
    let order = match planned_order(proj) {
        Ok(o) => o,
        Err(_) => (0..proj.services.len()).collect(), // 排序失败（如配置了坏依赖）也要能停
    };
    let total = order.len();
    let mut done = 0usize;
    let mut stopped = 0usize;
    for i in order.into_iter().rev() {
        let key = ServiceKey::new(&proj.id, &proj.services[i].id);
        mgr.poll();
        if !matches!(mgr.state_of(&key), Some((RunState::Running, _, _))) {
            done += 1;
            ev(StepEvent::milestone(Step::StopSkip(key.display()), Progress { done, total }));
            continue;
        }
        match mgr.stop(data_dir, &key) {
            Ok(_) => {
                stopped += 1;
                done += 1;
                ev(StepEvent::milestone(Step::Stopped(key.display()), Progress { done, total }));
            }
            Err(e) => ev(StepEvent::milestone(
                Step::Failed(key.display(), format!("停止失败: {e}")),
                Progress { done, total },
            )),
        }
    }
    format!("项目 {} 一键停止完成：停止 {} 个服务", proj.id, stopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ServiceCfg;
    use std::collections::BTreeMap;

    fn svc(id: &str, order: i32, deps: &[&str], port: Option<u16>) -> ServiceCfg {
        ServiceCfg {
            id: id.into(),
            name: id.into(),
            command: "node x.js".into(),
            workdir: String::new(),
            env: BTreeMap::new(),
            port,
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            order,
            wait_secs: None,
            build_command: String::new(),
            build_timeout_secs: None,
            classpath: vec![],
        }
    }

    fn proj(services: Vec<ServiceCfg>) -> Project {
        Project { id: "t".into(), name: "T".into(), remark: String::new(), services, workdir: None, proxy_listeners: Vec::new() }
    }

    fn ids(proj: &Project, order: &[usize]) -> Vec<String> {
        order.iter().map(|&i| proj.services[i].id.clone()).collect()
    }

    #[test]
    fn topo_respects_deps_and_order() {
        // 声明顺序 db, cache, app, gw；cache.order=-1 让它先于 db（同层）
        let p = proj(vec![
            svc("db", 0, &[], Some(3306)),
            svc("cache", -1, &[], None),
            svc("app", 0, &["db", "cache"], Some(8080)),
            svc("gw", 0, &["app"], None),
        ]);
        let o = planned_order(&p).unwrap();
        assert_eq!(ids(&p, &o), vec!["cache", "db", "app", "gw"]);
    }

    #[test]
    fn unknown_dependency_rejected() {
        let p = proj(vec![svc("app", 0, &["nope"], None)]);
        let e = planned_order(&p).unwrap_err();
        assert!(e.contains("不存在的服务"), "{e}");
    }

    #[test]
    fn cycle_detected() {
        let p = proj(vec![svc("a", 0, &["b"], None), svc("b", 0, &["a"], None)]);
        let e = planned_order(&p).unwrap_err();
        assert!(e.contains("循环"), "{e}");
    }

    #[test]
    fn self_dependency_rejected() {
        let p = proj(vec![svc("a", 0, &["a"], None)]);
        assert!(planned_order(&p).unwrap_err().contains("依赖了自己"));
    }

    #[test]
    fn duplicate_port_rejected() {
        let p = proj(vec![svc("a", 0, &[], Some(8080)), svc("b", 0, &[], Some(8080))]);
        let e = check_ports(&p).unwrap_err();
        assert!(e.contains("端口冲突"), "{e}");
    }

    #[test]
    fn no_deps_keeps_declaration_order() {
        let p = proj(vec![svc("s2", 0, &[], None), svc("s1", 5, &[], None), svc("s0", 0, &[], None)]);
        let o = planned_order(&p).unwrap();
        // order 相同按声明顺序；s1.order=5 靠后
        assert_eq!(ids(&p, &o), vec!["s2", "s0", "s1"]);
    }

    #[test]
    fn progress_event_text_format() {
        // 里程碑：[已完成/总步骤] + 步骤行
        let m = StepEvent::milestone(Step::Ready("a/b".into(), None), Progress { done: 2, total: 5 });
        assert_eq!(m.text(), "[2/5] ✔ a/b 就绪（进程存活）");
        // 心跳：百分比含步骤内等待比例 (1 + 4/30) / 5 = 22.67% → 23%
        let t = StepEvent {
            step: Step::WaitingTick("a/b".into(), 8080, 4, 30),
            progress: Progress { done: 1, total: 5 },
            tick: true,
            frac: 4.0 / 30.0,
        };
        assert_eq!(t.text(), "(23%) … a/b 等待端口 8080 就绪（4s/30s）");
        // 全部完成 100%
        let f = StepEvent::milestone(Step::Stopped("a/b".into()), Progress { done: 5, total: 5 });
        assert!(f.text().starts_with("[5/5]"));
    }

    /// 端口等待期必须发出携带百分比的心跳事件，且随时间推进
    #[test]
    #[cfg(windows)]
    fn wait_ready_emits_progress_ticks() {
        use crate::manager::Manager;
        // 3 秒后测试线程打开端口（模拟慢启动的服务）
        let listener = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(3000));
            std::net::TcpListener::bind("127.0.0.1:18190").unwrap()
        });
        let mut mgr = Manager::new();
        let key = ServiceKey::new("t", "db");
        let mut events: Vec<StepEvent> = Vec::new();
        let r = wait_ready(
            &mut mgr,
            &key,
            18190,
            30,
            &mut |e| events.push(e),
            Progress { done: 0, total: 2 },
        );
        assert!(r.is_ok(), "端口最终应就绪");
        let _ = listener.join().unwrap();
        let ticks: Vec<&StepEvent> = events.iter().filter(|e| e.tick).collect();
        assert!(ticks.len() >= 1, "3s 等待至少应发出 1 次心跳，实得 {}", events.len());
        let first = &ticks[0].text();
        assert!(first.starts_with('('), "心跳文本应带百分比前缀: {first}");
        assert!(first.contains("等待端口 18190"), "心跳文本应说明等待对象: {first}");
        // 百分比随等待推进：最后一次心跳 > 第一次
        if ticks.len() >= 2 {
            let a = ticks[0].text();
            let b = ticks[ticks.len() - 1].text();
            let pa: u8 = a.trim_start_matches('(').split('%').next().unwrap().parse().unwrap();
            let pb: u8 = b.trim_start_matches('(').split('%').next().unwrap().parse().unwrap();
            assert!(pb > pa, "心跳百分比应递增: {a} → {b}");
        }
    }
}
