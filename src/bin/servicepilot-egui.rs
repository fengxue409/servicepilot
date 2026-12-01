//! servicepilot-gui：图形化管理台（egui/eframe，wgpu 渲染，兼容 RDP 远程会话）。
//! 左侧服务树 + 状态灯，中间操作按钮 + 实时日志；添加/编辑/删除走弹窗。

#![windows_subsystem = "windows"]

use eframe::egui;
use servicepilot::manager::{Manager, RunState, ServiceKey};
use servicepilot::store::{Project, ServiceCfg, Store};
use servicepilot::{logsink, util};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const LOG_MAX_LINES: usize = 4000;

// ---------------- 日志视图状态 ----------------
struct LogView {
    offset: u64,
    lines: Vec<String>,
}

impl LogView {
    fn empty() -> LogView {
        LogView { offset: 0, lines: vec![] }
    }
    /// 选中服务时初始化：尾部 200 行 + 记录偏移
    fn prime(path: &PathBuf) -> LogView {
        let mut lv = LogView::empty();
        if let Ok(lines) = logsink::tail(path, 200) {
            lv.lines = lines;
        }
        lv.offset = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        lv
    }
    fn ingest(&mut self, path: &PathBuf) {
        if let Ok((off, mut lines)) = logsink::read_since(path, self.offset) {
            if off == 0 && !lines.is_empty() {
                self.lines.clear(); // 轮转重置
            }
            self.offset = off;
            self.lines.append(&mut lines);
            if self.lines.len() > LOG_MAX_LINES {
                let drop = self.lines.len() - LOG_MAX_LINES;
                self.lines.drain(..drop);
            }
        }
    }
}

// ---------------- 弹窗状态 ----------------
struct SvcDlg {
    proj: String,
    id: String,
    name: String,
    command: String,
    workdir: String,
    env_text: String,
    editing: bool,
    orig_id: String,
}

impl SvcDlg {
    fn new_add(proj: String) -> SvcDlg {
        SvcDlg { proj, id: String::new(), name: String::new(), command: String::new(), workdir: String::new(), env_text: String::new(), editing: false, orig_id: String::new() }
    }
    fn from_cfg(proj: String, cfg: &ServiceCfg) -> SvcDlg {
        SvcDlg {
            proj,
            id: cfg.id.clone(),
            name: cfg.name.clone(),
            command: cfg.command.clone(),
            workdir: cfg.workdir.clone(),
            env_text: cfg.env.iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join("\n"),
            editing: true,
            orig_id: cfg.id.clone(),
        }
    }
    fn parse_env(&self) -> Result<BTreeMap<String, String>, String> {
        let mut m = BTreeMap::new();
        for line in self.env_text.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            match t.split_once('=') {
                Some((k, v)) if !k.trim().is_empty() => {
                    m.insert(k.trim().to_string(), v.to_string());
                }
                _ => return Err(format!("环境变量格式应为 K=V，收到 \"{}\"", t)),
            }
        }
        Ok(m)
    }
}

struct ProjDlg {
    id: String,
    name: String,
    remark: String,
}

// ---------------- 主应用 ----------------
struct GuiApp {
    data_dir: PathBuf,
    store: Store,
    manager: Manager,
    selected: Option<ServiceKey>,
    log: LogView,
    last_poll: Instant,
    msg: Option<(String, bool)>, // (文本, 是否错误)
    dlg_proj: Option<ProjDlg>,
    dlg_svc: Option<SvcDlg>,
    confirm_del_svc: bool,
    confirm_del_proj: bool,
    autoscroll: bool,
}

impl GuiApp {
    fn new() -> GuiApp {
        let data_dir = util::data_dir();
        let mut store = Store::load(&data_dir);
        let mut manager = Manager::new();
        let mut msg = store.warning.clone().map(|w| (w, true));
        let attached = manager.reattach(&data_dir);
        if !attached.is_empty() {
            msg = Some((format!("重连 {} 个遗留进程", attached.len()), false));
        }
        // 默认选中第一个服务
        let selected = store
            .data
            .projects
            .first()
            .and_then(|p| p.services.first())
            .map(|s| ServiceKey::new(&store.data.projects[0].id, &s.id));
        let log = selected.as_ref().map(|k| LogView::prime(&Manager::log_path(&data_dir, k))).unwrap_or_else(LogView::empty);
        let _ = &mut store;
        GuiApp {
            data_dir,
            store,
            manager,
            selected,
            log,
            last_poll: Instant::now(),
            msg,
            dlg_proj: None,
            dlg_svc: None,
            confirm_del_svc: false,
            confirm_del_proj: false,
            autoscroll: true,
        }
    }

    fn select(&mut self, key: ServiceKey) {
        if self.selected.as_ref() != Some(&key) {
            self.log = LogView::prime(&Manager::log_path(&self.data_dir, &key));
            self.selected = Some(key);
        }
    }

    fn toast(&mut self, text: String, is_err: bool) {
        self.msg = Some((text, is_err));
    }

    /// 当前选中服务的配置克隆
    fn selected_cfg(&self) -> Option<(ServiceKey, ServiceCfg)> {
        let key = self.selected.as_ref()?;
        let proj = self.store.find_project(&key.proj)?;
        let cfg = proj.services.iter().find(|s| s.id == key.svc)?.clone();
        Some((key.clone(), cfg))
    }

    fn tick(&mut self, ctx: &egui::Context) {
        if self.last_poll.elapsed() >= Duration::from_millis(400) {
            self.last_poll = Instant::now();
            self.manager.poll();
            if let Some(key) = self.selected.clone() {
                self.log.ingest(&Manager::log_path(&self.data_dir, &key));
            }
        }
        ctx.request_repaint_after(Duration::from_millis(300));
    }

    fn run_action(&mut self, action: &str) {
        let Some(key) = self.selected.clone() else {
            self.toast("请先在左侧选择一个服务".into(), true);
            return;
        };
        let r = match action {
            "start" => self.manager.start(&self.store, &self.data_dir, &key),
            "stop" => self.manager.stop(&self.data_dir, &key),
            "restart" => self.manager.restart(&self.store, &self.data_dir, &key),
            _ => Ok(String::new()),
        };
        match r {
            Ok(m) => self.toast(m, false),
            Err(e) => self.toast(format!("{}: {}", key.display(), e), true),
        }
    }

    // ---------- 渲染片段 ----------

    fn top_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("ServicePilot 管理台");
                ui.separator();
                if ui.button("添加项目").clicked() {
                    self.dlg_proj = Some(ProjDlg { id: String::new(), name: String::new(), remark: String::new() });
                }
                if ui.button("添加服务").clicked() {
                    let proj = self
                        .selected
                        .as_ref()
                        .map(|k| k.proj.clone())
                        .or_else(|| self.store.data.projects.first().map(|p| p.id.clone()))
                        .unwrap_or_default();
                    if self.store.data.projects.is_empty() {
                        self.toast("请先添加项目".into(), true);
                    } else {
                        self.dlg_svc = Some(SvcDlg::new_add(proj));
                    }
                }
                if ui.add_enabled(self.selected.is_some(), egui::Button::new("编辑服务")).clicked() {
                    if let Some((key, cfg)) = self.selected_cfg() {
                        self.dlg_svc = Some(SvcDlg::from_cfg(key.proj.clone(), &cfg));
                    }
                }
                if ui.add_enabled(self.selected.is_some(), egui::Button::new("删除服务")).clicked() {
                    self.confirm_del_svc = true;
                }
                ui.separator();
                if let Some((text, is_err)) = &self.msg {
                    let (color, icon) = if *is_err { (egui::Color32::from_rgb(220, 80, 80), "✘") } else { (egui::Color32::from_rgb(60, 170, 120), "✔") };
                    ui.colored_label(color, format!("{} {}", icon, text));
                }
            });
            ui.add_space(4.0);
        });
    }

    fn left_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("svc_list").resizable(true).default_width(300.0).show(ctx, |ui| {
            ui.heading("服务");
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                let projects = self.store.data.projects.clone();
                if projects.is_empty() {
                    ui.label(egui::RichText::new("（还没有项目，点上方「添加项目」）").weak());
                }
                for p in &projects {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.strong(&p.name);
                        ui.label(egui::RichText::new(format!("({})", p.id)).weak().small());
                    });
                    if p.services.is_empty() {
                        ui.label(egui::RichText::new("  （无服务）").weak().small());
                    }
                    for s in &p.services {
                        let key = ServiceKey::new(&p.id, &s.id);
                        let (state, pid, since) = self.manager.state_of(&key).unwrap_or((RunState::Exited(None), None, None));
                        let (dot, state_text) = match &state {
                            RunState::Running => (egui::Color32::from_rgb(60, 190, 120), "运行中".to_string()),
                            RunState::Exited(c) => (egui::Color32::from_rgb(230, 170, 60), format!("已退出{}", c.map(|x| format!("({})", x)).unwrap_or_default())),
                        };
                        let is_sel = self.selected.as_ref() == Some(&key);
                        let label = format!("{} {} · {}", state_text, s.id, s.name);
                        let resp = ui.selectable_label(is_sel, egui::RichText::new(&label).color(if is_sel { egui::Color32::WHITE } else { egui::Color32::LIGHT_GRAY }));
                        // 状态点
                        let dot_rect = egui::Rect::from_min_size(resp.rect.left_top() + egui::vec2(4.0, 8.0), egui::vec2(7.0, 7.0));
                        ui.painter().circle_filled(dot_rect.center(), 3.5, dot);
                        if resp.clicked() {
                            self.select(key.clone());
                        }
                        if let (RunState::Running, Some(pid), Some(t)) = (&state, pid, since) {
                            if is_sel {
                                let secs = (chrono::Local::now() - t).num_seconds();
                                ui.label(egui::RichText::new(format!("    PID {} · 已运行 {}", pid, util::fmt_duration(secs))).weak().small());
                            }
                        }
                    }
                }
            });
        });
    }

    fn central_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            let Some(key) = self.selected.clone() else {
                ui.centered_and_justified(|ui| {
                    ui.label("左侧选择一个服务，或先「添加项目 / 添加服务」");
                });
                return;
            };
            // 信息与操作栏
            ui.horizontal(|ui| {
                ui.strong(key.display());
                let st = self.manager.state_of(&key);
                match &st {
                    Some((RunState::Running, Some(pid), Some(t))) => {
                        ui.colored_label(egui::Color32::from_rgb(60, 190, 120), "● 运行中");
                        ui.label(format!("PID {} · {}", pid, util::fmt_duration((chrono::Local::now() - t).num_seconds())));
                    }
                    Some((RunState::Exited(c), _, _)) => {
                        ui.colored_label(egui::Color32::from_rgb(230, 170, 60), format!("● 已退出{}", c.map(|x| format!("({})", x)).unwrap_or_default()));
                    }
                    _ => {
                        ui.colored_label(egui::Color32::GRAY, "● 已停止");
                    }
                }
                ui.separator();
                if ui.button("▶ 启动").clicked() {
                    self.run_action("start");
                }
                if ui.button("■ 停止").clicked() {
                    self.run_action("stop");
                }
                if ui.button("⟳ 重启").clicked() {
                    self.run_action("restart");
                }
            });
            ui.separator();
            // 日志工具栏
            ui.horizontal(|ui| {
                ui.label("运行日志");
                ui.checkbox(&mut self.autoscroll, "自动滚动到底部");
                if ui.button("清屏").clicked() {
                    self.log.lines.clear();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(Manager::log_path(&self.data_dir, &key).display().to_string()).weak().small());
                });
            });
            ui.separator();
            // 日志区（show_rows 虚拟化，只渲染可见行）
            let line_count = self.log.lines.len();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(self.autoscroll)
                .show_rows(ui, egui::TextStyle::Monospace.resolve(ui.style()).size, line_count.max(1), |ui, range| {
                    if line_count == 0 {
                        ui.label(egui::RichText::new("（暂无日志）").weak());
                        return;
                    }
                    for i in range {
                        let line = &self.log.lines[i];
                        let color = if line.contains("ERROR") || line.contains("Exception") || line.contains("失败") {
                            egui::Color32::from_rgb(240, 110, 110)
                        } else if line.contains("WARN") || line.contains("警告") {
                            egui::Color32::from_rgb(235, 180, 80)
                        } else {
                            egui::Color32::from_rgb(210, 214, 220)
                        };
                        ui.label(egui::RichText::new(line).monospace().color(color).size(12.5));
                    }
                });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        // 项目弹窗
        if self.dlg_proj.is_some() {
            let mut open = true;
            let mut saved = false;
            let mut dlg = self.dlg_proj.take().unwrap();
            egui::Window::new("添加项目").collapsible(false).resizable(false).show(ctx, |ui| {
                egui::Grid::new("proj_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("项目 ID：");
                    ui.text_edit_singleline(&mut dlg.id);
                    ui.end_row();
                    ui.label("名称：");
                    ui.text_edit_singleline(&mut dlg.name);
                    ui.end_row();
                    ui.label("备注：");
                    ui.text_edit_singleline(&mut dlg.remark);
                    ui.end_row();
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("保存").clicked() {
                        saved = true;
                    }
                    if ui.button("取消").clicked() {
                        open = false;
                    }
                });
            });
            if open && saved {
                self.finish_proj_dialog(dlg);
            } else if open {
                self.dlg_proj = Some(dlg); // 未保存未关闭，还回状态供下一帧继续编辑
            }
        }

        // 服务弹窗
        if self.dlg_svc.is_some() {
            let mut open = true;
            let mut save_clicked = false;
            let editing = self.dlg_svc.as_ref().map(|d| d.editing).unwrap_or(false);
            let mut dlg = self.dlg_svc.take().unwrap();
            let proj_ids: Vec<String> = self.store.data.projects.iter().map(|p| p.id.clone()).collect();
            egui::Window::new(if editing { "编辑服务" } else { "添加服务" })
                .collapsible(false)
                .resizable(true)
                .default_width(560.0)
                .show(ctx, |ui| {
                    egui::Grid::new("svc_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                        ui.label("所属项目：");
                        egui::ComboBox::from_id_salt("proj_combo").selected_text(dlg.proj.clone()).show_ui(ui, |ui| {
                            for pid in &proj_ids {
                                ui.selectable_value(&mut dlg.proj, pid.clone(), pid);
                            }
                        });
                        ui.end_row();
                        ui.label("服务 ID：");
                        ui.add_enabled(!editing, egui::TextEdit::singleline(&mut dlg.id));
                        ui.end_row();
                        ui.label("名称：");
                        ui.text_edit_singleline(&mut dlg.name);
                        ui.end_row();
                        ui.label("启动命令：");
                        ui.add(egui::TextEdit::singleline(&mut dlg.command).desired_width(420.0));
                        ui.end_row();
                        ui.label("工作目录：");
                        ui.add(egui::TextEdit::singleline(&mut dlg.workdir).desired_width(420.0));
                        ui.end_row();
                        ui.label("环境变量：");
                        ui.add(egui::TextEdit::multiline(&mut dlg.env_text).desired_width(420.0).desired_rows(3).hint_text("每行一个：K=V"));
                        ui.end_row();
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("保存").clicked() {
                            save_clicked = true;
                        }
                        if ui.button("取消").clicked() {
                            open = false;
                        }
                    });
                });
            if open && save_clicked {
                self.save_svc(dlg);
            } else if open {
                self.dlg_svc = Some(dlg); // 未保存未关闭，还回状态
            }
        }

        // 删除服务确认
        if self.confirm_del_svc {
            let Some(key) = self.selected.clone() else {
                self.confirm_del_svc = false;
                return;
            };
            let mut open = true;
            egui::Window::new("删除服务").collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label(format!("确定删除服务 {} ？该操作只删配置，不删除项目。", key.display()));
                ui.add_space(4.0);
                ui.checkbox(&mut self.confirm_del_proj, "我确认删除");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(self.confirm_del_proj, egui::Button::new("删除")).clicked() {
                        self.confirm_del_proj = false;
                        self.confirm_del_svc = false;
                        let (proj, id) = (key.proj.clone(), key.svc.clone());
                        match self.manager.state_of(&key) {
                            Some((RunState::Running, _, _)) => self.toast("服务正在运行，请先停止".into(), true),
                            _ => {
                                if let Some(p) = self.store.find_project_mut(&proj) {
                                    if let Some(pos) = p.services.iter().position(|s| s.id == id) {
                                        p.services.remove(pos);
                                        let _ = self.store.save();
                                        self.selected = None;
                                        self.log = LogView::empty();
                                        self.toast(format!("服务 {}/{} 已删除", proj, id), false);
                                    }
                                }
                            }
                        }
                    }
                    if ui.button("取消").clicked() {
                        open = false;
                    }
                });
            });
            if !open {
                self.confirm_del_proj = false;
                self.confirm_del_svc = false;
            }
        } else {
            self.confirm_del_proj = false;
        }
    }

    /// 项目弹窗保存（dlg 为持有值；校验失败还回弹窗状态）
    fn finish_proj_dialog(&mut self, dlg: ProjDlg) {
        let id = dlg.id.trim().to_string();
        if !util::valid_id(&id) {
            self.toast("项目 ID 只能含字母/数字/下划线/连字符".into(), true);
            self.dlg_proj = Some(dlg);
            return;
        }
        if self.store.find_project(&id).is_some() {
            self.toast(format!("项目 \"{}\" 已存在", id), true);
            self.dlg_proj = Some(dlg);
            return;
        }
        self.store.data.projects.push(Project {
            id: id.clone(),
            name: if dlg.name.trim().is_empty() { id.clone() } else { dlg.name.trim().to_string() },
            remark: dlg.remark.trim().to_string(),
            services: vec![],
            workdir: None,
        });
        if let Err(e) = self.store.save() {
            self.store.data.projects.pop(); // 回滚内存，保持与磁盘一致
            self.toast(e, true);
            self.dlg_proj = Some(dlg);
            return;
        }
        self.toast(format!("项目 \"{}\" 已添加", id), false);
        self.dlg_proj = None;
    }

    /// 服务弹窗保存（dlg 为持有值；校验失败还回弹窗状态）
    fn save_svc(&mut self, dlg: SvcDlg) {
        let id = dlg.id.trim().to_string();
        let command = dlg.command.trim().to_string();
        if !util::valid_id(&id) {
            self.toast("服务 ID 只能含字母/数字/下划线/连字符".into(), true);
            self.dlg_svc = Some(dlg);
            return;
        }
        if command.is_empty() {
            self.toast("启动命令不能为空".into(), true);
            self.dlg_svc = Some(dlg);
            return;
        }
        let env = match dlg.parse_env() {
            Ok(m) => m,
            Err(e) => {
                self.toast(e, true);
                self.dlg_svc = Some(dlg);
                return;
            }
        };
        if !dlg.workdir.trim().is_empty() && !std::path::Path::new(dlg.workdir.trim()).is_dir() {
            self.toast(format!("工作目录不存在: {}", dlg.workdir.trim()), true);
            self.dlg_svc = Some(dlg);
            return;
        }
        let proj_id = dlg.proj.clone();
        let editing = dlg.editing;
        let orig_id = dlg.orig_id.clone();
        // 以现有配置为基底：编辑时保留 GUI 暂未编辑的字段（port/depends_on/build_command 等），新增时用默认值
        let mut cfg = if editing {
            self.store
                .find_project(&proj_id)
                .and_then(|p| p.services.iter().find(|s| s.id == orig_id).cloned())
                .unwrap_or_default()
        } else {
            ServiceCfg::default()
        };
        cfg.id = id.clone();
        cfg.name = if dlg.name.trim().is_empty() { id.clone() } else { dlg.name.trim().to_string() };
        cfg.command = command;
        cfg.workdir = dlg.workdir.trim().to_string();
        cfg.env = env;
        let Some(proj) = self.store.find_project_mut(&proj_id) else {
            self.toast(format!("未找到项目 \"{}\"", proj_id), true);
            self.dlg_svc = Some(dlg);
            return;
        };
        let mut replaced = false;
        let mut dup = false;
        if editing {
            match proj.services.iter_mut().find(|s| s.id == orig_id) {
                Some(slot) => {
                    *slot = cfg;
                    replaced = true;
                }
                None => {
                    self.toast("原服务已被删除".into(), true);
                    self.dlg_svc = Some(dlg);
                    return;
                }
            }
        } else {
            if proj.services.iter().any(|s| s.id == id) {
                dup = true;
            } else {
                proj.services.push(cfg);
                replaced = true;
            }
        }
        if dup {
            self.toast(format!("服务 \"{}\" 已存在", id), true);
            self.dlg_svc = Some(dlg);
            return;
        }
        if !replaced {
            return;
        }
        if let Err(e) = self.store.save() {
            self.toast(e, true);
            self.dlg_svc = Some(dlg);
            return;
        }
        self.selected = Some(ServiceKey::new(&proj_id, &id));
        self.log = LogView::prime(&Manager::log_path(&self.data_dir, &self.selected.as_ref().unwrap()));
        self.toast(format!("服务 {}/{} 已保存", proj_id, id), false);
        self.dlg_svc = None;
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
        self.top_panel(ctx);
        self.left_panel(ctx);
        self.central_panel(ctx);
        self.dialogs(ctx);
    }
}

fn load_cjk_fonts(ctx: &egui::Context) {
    let candidates = ["C:/Windows/Fonts/msyh.ttc", "C:/Windows/Fonts/msyhbd.ttc", "C:/Windows/Fonts/simhei.ttf", "C:/Windows/Fonts/simsun.ttc"];
    for c in candidates {
        if let Ok(bytes) = std::fs::read(c) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("cjk".to_owned(), egui::FontData::from_owned(bytes).into());
            if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                fam.insert(0, "cjk".to_owned());
            }
            if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                fam.push("cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

// ---------------- 单实例限制 ----------------
// 命名互斥体（Global 命名空间，机器级唯一）：进程退出内核自动释放，无残留锁问题。
// 第二个实例：弹提示框 → 尝试把已有窗口还原并置前 → 退出。
#[cfg(windows)]
mod single_instance {
    use std::iter::once;
    use std::ptr;

    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_RESTORE: i32 = 9;
    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONINFORMATION: u32 = 0x0000_0040;

    extern "system" {
        fn CreateMutexW(lpMutexAttributes: *mut core::ffi::c_void, bInitialOwner: i32, lpName: *const u16) -> isize;
        fn GetLastError() -> u32;
        fn FindWindowW(lpClassName: *const u16, lpWindowName: *const u16) -> isize;
        fn ShowWindow(hWnd: isize, nCmdShow: i32) -> i32;
        fn SetForegroundWindow(hWnd: isize) -> i32;
        fn MessageBoxW(hWnd: isize, lpText: *const u16, lpCaption: *const u16, uType: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(once(0)).collect()
    }

    /// 返回 false 表示已有实例在运行（调用方应直接退出）
    pub fn acquire() -> bool {
        let name = wide("Global\\ServicePilot.ManagementConsole");
        let handle = unsafe { CreateMutexW(ptr::null_mut(), 1, name.as_ptr()) };
        // handle 为 0 表示创建失败（权限等异常），放行启动比误拦更安全
        if handle == 0 {
            return true;
        }
        // 故意不 CloseHandle：句柄存活期即互斥期，进程退出时由内核回收
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            notify_and_activate();
            return false;
        }
        true
    }

    fn notify_and_activate() {
        let title = wide("ServicePilot 管理台");
        // 先尝试把已有窗口还原/置前，再弹提示（无窗口时仅提示）
        let hwnd = unsafe { FindWindowW(ptr::null(), title.as_ptr()) };
        if hwnd != 0 {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
        }
        let text = wide("ServicePilot 管理台已在运行，不能同时打开多个实例。");
        let caption = wide("ServicePilot");
        unsafe { MessageBoxW(0, text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONINFORMATION) };
    }
}

#[cfg(not(windows))]
mod single_instance {
    pub fn acquire() -> bool {
        true
    }
}

fn main() -> eframe::Result {
    if !single_instance::acquire() {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1160.0, 760.0]).with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ServicePilot 管理台",
        options,
        Box::new(|cc| {
            load_cjk_fonts(&cc.egui_ctx);
            Ok(Box::new(GuiApp::new()))
        }),
    )
}
