/* ServicePilot 管理台前端逻辑：Tauri IPC 调用 + 渲染 */
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

const ui = {
  tree: $("svc-tree"),
  toast: $("toast"),
  sideFoot: $("side-foot"), // 版本栏引用（检查更新入口已移至 btn-check-upd，onVersionClick 借此做置灰反馈）
};

const state = {
  projects: [],        // 项目列表（含暂无服务的）
  rows: [],            // 服务行
  selected: null,      // 活动标签页镜像：service 页 = "proj/svc"（侧栏高亮/快捷键消费）
  view: "service",     // 活动标签页镜像：service | project | term
  projectHome: null,   // 活动标签页镜像：project 页 = 项目 id
  treeSig: null,          // 侧栏树数据签名（未变化则跳过重建，防悬停闪烁）
  actionLock: false,
  busy: null,          // svc 动作进行中 {cmd,key,label}（顶栏按钮 loading 态由渲染消费）
  settings: null,      // 后端 settings.json（auto_start/notify/close_to_tray/theme）
};
const prevStateMap = new Map(); // key -> "running"|"exited"|"stopped"，用于状态变化通知
const LOG_MAX_NODES = 4000;     // 服务页主日志面板的最大节点数

// ---------------- 多标签页 ----------------
// 每个标签页持有独立 DOM（.page）与独立状态；切换仅显隐 page（不销毁、不重渲染、
// 不重新请求），因此滚动位置 / 勾选 / 输入 / 日志增量全部原样保留；
// 仅首次打开时做一次初始化加载（pollSvcFromTail / initProjectPage）。
const tabs = {
  bar: $("tabbar"),
  host: $("page-host"),
  list: [],          // {id, kind:"service"|"project"|"term", page, ...每类页私有状态}
  activeId: null,
};

function tabById(id) {
  return tabs.list.find((t) => t.id === id) || null;
}
function activeTab() {
  return tabById(tabs.activeId);
}

function tabTitle(tab) {
  if (tab.kind === "service") {
    const r = state.rows.find((x) => `${x.proj_id}/${x.id}` === tab.key);
    return r ? (r.name ? `${r.name} (${r.id})` : r.id) : tab.key;
  }
  if (tab.kind === "project") {
    const p = state.projects.find((x) => x.id === tab.pid);
    return p ? `${p.name} (${tab.pid})` : tab.pid;
  }
  if (tab.kind === "term") {
    // 终端标签标题即会话名（⌨ 一键创建时由后端自动命名「终端 N」）
    if (tab.sid != null && typeof termState !== "undefined") {
      const s = termState.sessions.find((x) => x.id === tab.sid);
      if (s) return s.name;
    }
    return "终端";
  }
  return "终端";
}

function renderTabbar() {
  // 签名守卫：标题/活动态没变就跳过重建（refresh 每 1.2s 调一次，防悬停闪烁）
  const sig = JSON.stringify(tabs.list.map((t) => [t.id, tabTitle(t), t.id === tabs.activeId]));
  if (sig === tabs.sig) return;
  tabs.sig = sig;
  tabs.bar.innerHTML = "";
  const icoOf = { service: "▤", project: "⌂", term: "⌨" };
  for (const t of tabs.list) {
    const el = document.createElement("div");
    el.className = "app-tab" + (t.id === tabs.activeId ? " active" : "");
    el.dataset.id = t.id;
    const title = tabTitle(t);
    el.innerHTML =
      `<span class="app-tab-ico">${icoOf[t.kind] || "▪"}</span>` +
      `<span class="app-tab-title"></span>` +
      `<span class="app-tab-x" title="关闭标签页">✕</span>`;
    el.querySelector(".app-tab-title").textContent = title;
    el.title = `${title}（中键或 ✕ 关闭）`;
    el.addEventListener("click", (e) => {
      if (e.target.closest(".app-tab-x")) {
        closeTab(t);
        return;
      }
      activateTab(t);
    });
    el.addEventListener("auxclick", (e) => {
      if (e.button === 1) closeTab(t);
    });
    tabs.bar.appendChild(el);
  }
  updateEmptyMain();
}

function updateEmptyMain() {
  const empty = $("main-empty");
  if (empty) empty.hidden = tabs.list.length > 0;
}

// 激活标签页：只切 hidden，不改任何页内数据
function activateTab(tab) {
  if (!tab || tab.id === tabs.activeId) return;
  restoreZoom(); // 放大中的首页卡片先还原，避免跨页残留
  const cur = activeTab();
  if (cur) cur.page.hidden = true;
  tabs.activeId = tab.id;
  tab.page.hidden = false;
  // 状态镜像：侧栏高亮 / 快捷键 / 树签名都消费这三个字段
  if (tab.kind === "service") {
    state.view = "service";
    state.selected = tab.key;
    state.projectHome = null;
  } else if (tab.kind === "project") {
    state.view = "project";
    state.selected = null;
    state.projectHome = tab.pid;
  } else {
    state.view = "term";
    state.selected = null;
    state.projectHome = null;
    // 终端标签绑定会话：激活对应会话视图（每会话一个标签，独立切换）
    if (tab.kind === "term" && window.selectTermSession) selectTermSession(tab.sid);
  }
  $("btn-term").classList.toggle("active", tab.kind === "term");
  renderTree();
  renderTabbar();
  if (tab.kind === "term" && window.onTermTabShown) onTermTabShown();
}

// 打开服务标签页：已打开则直接切换（零开销），否则实例化页面并做一次初始化加载
function openServiceTab(key) {
  const id = "svc:" + key;
  let t = tabById(id);
  if (!t) {
    t = {
      id,
      kind: "service",
      key,
      offset: 0,
      st: { count: 0, lastWasProgress: false },
      page: buildServicePage(key),
    };
    t.page.hidden = true;
    tabs.host.appendChild(t.page);
    tabs.list.push(t);
    renderTopbar(t);
    pollSvcFromTail(t); // 首次打开：初始化加载（从尾部预热，此后按 offset 增量续读）
  }
  activateTab(t);
}

// 打开项目标签页：同上；首页数据（提交历史/变更/端口/日志卡）只在首次打开时加载
function openProjectTab(pid) {
  const id = "proj:" + pid;
  let t = tabById(id);
  if (!t) {
    t = {
      id,
      kind: "project",
      pid,
      phSel: new Set(),        // 待提交变更勾选
      phChanges: [],           // 变更原始列表（视图切换重渲染用）
      phInfo: null,            // 绑定信息（workdir/vcs）
      chgView: "list",         // list=平铺 | tree=树形
      chgCollapse: new Map(),  // 树形视图目录折叠状态
      phLogSt: new Map(),      // 每服务日志卡状态：key -> {count,lastWasProgress,offset,autoscroll}
      phPorts: [],             // 展示中的端口占用（一键清理作用域）
      page: buildProjectPage(pid),
    };
    t.page.hidden = true;
    tabs.host.appendChild(t.page);
    tabs.list.push(t);
    initProjectPage(t); // 首次打开：初始化加载
  }
  activateTab(t);
}

// 打开终端标签页：一个会话一个标签（term:<sid>），可多开、独立切换；
// 不带 sid 时绑定「尚未开标签」的最新会话（全部已绑定则激活最新的），无会话时开未绑定终端页
function openTermTab(sid) {
  if (sid && typeof sid === "object") sid = null; // 兼容直接挂 click 事件收到 event 的情况
  if (sid == null) sid = pickTermSidForTab();
  const key = sid != null ? "term:" + sid : "term";
  // 首个会话标签打开后，未绑定的旧「终端」页失去存在意义（占位职责已由会话标签接管）
  const legacy = tabById("term");
  if (sid != null && legacy) closeTab(legacy);
  let t = tabById(key);
  if (!t) {
    t = { id: key, kind: "term", sid: sid ?? null, page: $("term-card") };
    tabs.list.push(t);
    // term.js 自带会话轮询与事件监听（全局常驻），无需额外初始化加载
  }
  activateTab(t);
}

// 挑选要绑定到新标签的会话：优先「还没有标签」的会话（取最新），否则最新会话
function pickTermSidForTab() {
  if (typeof termState === "undefined" || !termState.sessions.length) return null;
  const bound = new Set(tabs.list.filter((t) => t.kind === "term" && t.sid != null).map((t) => t.sid));
  const free = termState.sessions.filter((s) => !bound.has(s.id));
  const pool = free.length ? free : termState.sessions;
  return pool[pool.length - 1].id;
}

// 会话被关闭（term_remove）时，其绑定的终端标签页随之关闭
function closeTermTabFor(sid) {
  const t = tabById("term:" + sid);
  if (t) closeTab(t);
}
window.closeTermTabFor = closeTermTabFor;

// 关闭标签页：服务/项目页销毁 DOM 与状态；终端标签即会话——关闭时一并结束会话
function closeTab(tab) {
  const i = tabs.list.indexOf(tab);
  if (i < 0) return;
  const wasActive = tab.id === tabs.activeId;
  if (tab.kind === "project") restoreZoom(); // 放大中的卡片先归位再拆页
  if (tab.kind !== "term") tab.page.remove();
  if (tab.kind === "term" && tab.sid != null && window.closeTermSessionFor) {
    window.closeTermSessionFor(tab.sid); // 会话管理按钮已移除，✕ 关标签 = 结束会话
  }
  tabs.list.splice(i, 1);
  if (wasActive) {
    tabs.activeId = null;
    if (tab.kind === "term") tab.page.hidden = true;
    const next = tabs.list[Math.min(i, tabs.list.length - 1)];
    if (next) {
      activateTab(next);
    } else {
      state.view = "service";
      state.selected = null;
      state.projectHome = null;
      $("btn-term").classList.remove("active");
      renderTree();
    }
  }
  renderTabbar();
}

// 指向已删除项目/服务的标签页随数据刷新自动关闭
function closeStaleTabs() {
  for (const t of [...tabs.list]) {
    if (t.kind === "service" && !state.rows.some((r) => `${r.proj_id}/${r.id}` === t.key)) closeTab(t);
    else if (t.kind === "project" && !state.projects.some((p) => p.id === t.pid)) closeTab(t);
  }
}

// ---------------- 工具 ----------------
function fmtUptime(secs) {
  const s = Math.max(0, secs);
  if (s >= 86400) return `${Math.floor(s / 86400)}d ${String(Math.floor(s % 86400 / 3600)).padStart(2, "0")}:${String(Math.floor(s % 3600 / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
  if (s >= 3600) return `${String(Math.floor(s / 3600)).padStart(2, "0")}:${String(Math.floor(s % 3600 / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

let toastTimer = null;
function toast(text, isErr) {
  ui.toast.textContent = text;
  ui.toast.className = "toast " + (isErr ? "err" : "ok");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ui.toast.classList.add("hidden"), 3800);
}

// 进行中阶段：后端 activity 登记（构建中 / 启动中）。此时 state 仍是 stopped
//（进程尚未拉起），但任务必须能被终止 ⇒ 展示为「进行中」并给出可用的停止按钮
const PHASE_TEXT = { building: "构建中", starting: "启动中" };
function rowPhase(r) {
  return r && PHASE_TEXT[r.phase] ? r.phase : null;
}
function isStartCmd(cmd) {
  return cmd === "svc_start" || cmd === "svc_start_nobuild" || cmd === "svc_restart" || cmd === "svc_restart_nobuild" || cmd === "svc_build_full";
}
// 该服务当前是否处于「进行中」：后端登记的阶段优先，其次看本标签页刚发起的动作
//（后端登记有毫秒级延迟，靠本地 busy 消除点击瞬间的按钮空档）
function rowBusy(r) {
  if (!r) return false;
  if (rowPhase(r)) return true;
  return !!(state.busy && state.busy.key === `${r.proj_id}/${r.id}` && isStartCmd(state.busy.cmd));
}

function stateText(row) {
  const ph = rowPhase(row);
  if (ph) return PHASE_TEXT[ph];
  if (row.state === "running") return "运行中";
  if (row.state === "exited") return `已退出${row.exit_code != null ? `(${row.exit_code})` : ""}`;
  return "已停止";
}

// 状态徽标/状态灯的样式类：进行中覆盖三态
function stateClsOf(row) {
  return rowPhase(row) || (row.state === "running" ? "running" : row.state === "exited" ? "exited" : "stopped");
}

// 日志级别判定移至 log-level.js（spLineClass，纯函数可 node 单测）；
// 此处仅保留调用点别名
const lineClass = (line) => spLineClass(line);

// ---------------- 设置与主题 ----------------
function applyTheme(theme) {
  const t = theme === "light" ? "light" : "dark";
  document.documentElement.dataset.theme = t;
  try { localStorage.setItem("sp-theme", t); } catch (_) {}
}

function renderSettings() {
  const s = state.settings;
  if (!s) return;
  $("set-autostart").checked = !!s.auto_start;
  $("set-notify").checked = !!s.notify;
  $("set-killonexit").checked = !!s.kill_on_exit;
  $("set-tray").checked = !!s.close_to_tray;
  $("set-upd-source").value = s.update_source || "auto";
  $("set-term-kind").value = s.term_default_kind || "cmd";
  $("set-gitbash").value = s.git_bash_path || "";
  refreshGitBashState();
  document.querySelectorAll("#theme-seg button").forEach((b) => {
    b.classList.toggle("active", b.dataset.t === s.theme);
  });
}

async function saveSettings(patch) {
  const merged = { ...state.settings, ...patch };
  try {
    state.settings = await invoke("set_settings", { new: merged });
    applyTheme(state.settings.theme);
    renderSettings();
    return true;
  } catch (e) {
    toast("保存设置失败: " + e, true);
    renderSettings(); // 失败回显为后端当前值
    return false;
  }
}

$("btn-settings").addEventListener("click", () => {
  renderSettings();
  openModal("modal-settings");
});

// 设置弹窗左侧菜单：点击滚动定位 + 高亮；列表滚动时跟随高亮当前分区
function setNavActive(target) {
  document.querySelectorAll("#settings-nav button").forEach((b) =>
    b.classList.toggle("active", b.dataset.target === target),
  );
}
$("settings-nav").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-target]");
  if (!b) return;
  setNavActive(b.dataset.target);
  document.getElementById(b.dataset.target)?.scrollIntoView({ behavior: "smooth", block: "start" });
});
$("settings-list").addEventListener("scroll", () => {
  const list = $("settings-list");
  const cats = [...list.querySelectorAll(".set-cat")];
  const lr = list.getBoundingClientRect();
  let cur = cats[0]?.id;
  for (const c of cats) {
    if (c.getBoundingClientRect().top - lr.top <= 16) cur = c.id;
  }
  if (cur) setNavActive(cur);
});
$("btn-settings-size").addEventListener("click", () => $("settings-box").classList.toggle("enlarged"));
$("set-autostart").addEventListener("change", (e) => saveSettings({ auto_start: e.target.checked }));
$("set-notify").addEventListener("change", (e) => saveSettings({ notify: e.target.checked }));
$("set-killonexit").addEventListener("change", async (e) => {
  const ok = await saveSettings({ kill_on_exit: e.target.checked });
  if (ok) {
    toast(
      e.target.checked
        ? "已开启：退出应用时将自动停止全部运行中的服务（对当前已运行的服务立即生效）"
        : "已关闭：正常退出不再停止服务；完全解除退出保护需重启应用",
      false,
    );
  }
});
$("set-tray").addEventListener("change", (e) => saveSettings({ close_to_tray: e.target.checked }));
$("set-term-kind").addEventListener("change", async (e) => {
  const ok = await saveSettings({ term_default_kind: e.target.value });
  if (ok) toast(`默认终端类型已设为 ${e.target.options[e.target.selectedIndex].text.split("（")[0]}`, false);
});
document.querySelectorAll("#theme-seg button").forEach((b) => {
  b.addEventListener("click", () => saveSettings({ theme: b.dataset.t }));
});

// ---------------- Git Bash 路径 ----------------
// 手动配置优先于自动检测；输入框留空即回自动。校验与检测都走 IPC，不本地猜测路径
function renderGitBashState(info) {
  const el = $("gitbash-state");
  el.className = "gitbash-state";
  if (!info) {
    el.textContent = "无法读取状态";
    el.classList.add("err");
    return;
  }
  if (info.error) {
    el.textContent = `配置无效：${info.error}（修正或清除后生效）`;
    el.classList.add("err");
    return;
  }
  if (info.source === "manual" && info.path) {
    el.textContent = `手动配置生效：${info.path}`;
    el.classList.add("ok");
    return;
  }
  if (info.source === "auto" && info.path) {
    el.textContent = `自动检测：${info.path}`;
    el.classList.add("ok");
    return;
  }
  el.textContent = "未检测到 Git Bash：Bash 会话将使用 PATH 上的 bash（可能是 WSL）；可手动指定路径";
  el.classList.add("warn");
}

async function refreshGitBashState() {
  try {
    renderGitBashState(await invoke("term_git_bash_info"));
  } catch (e) {
    renderGitBashState(null);
  }
}

$("btn-gitbash-detect").addEventListener("click", async () => {
  const btn = $("btn-gitbash-detect");
  btn.disabled = true;
  btn.textContent = "检测中";
  try {
    const found = await invoke("term_git_bash_detect");
    if (found) {
      $("set-gitbash").value = found;
      toast(`已检测到 Git Bash：${found}（点保存后生效）`, false);
    } else {
      toast("未检测到 Git Bash，请手动指定 bash.exe 路径", true);
    }
  } catch (e) {
    toast("检测失败: " + e, true);
  } finally {
    btn.disabled = false;
    btn.textContent = "检测";
    await refreshGitBashState();
  }
});

$("btn-gitbash-clear").addEventListener("click", async () => {
  $("set-gitbash").value = "";
  const ok = await saveSettings({ git_bash_path: "" });
  if (ok) toast("已清除手动配置，回到自动检测", false);
  await refreshGitBashState();
});

$("set-gitbash").addEventListener("change", async (e) => {
  const raw = e.target.value.trim();
  if (!raw) {
    const ok = await saveSettings({ git_bash_path: "" });
    if (ok) toast("已清除手动配置，回到自动检测", false);
    await refreshGitBashState();
    return;
  }
  // 先校验再落库：无效路径不入配置（避免下次启动 Bash 会话直接失败）
  try {
    const norm = await invoke("term_git_bash_validate", { path: raw });
    e.target.value = norm;
    const ok = await saveSettings({ git_bash_path: norm });
    if (ok) toast("Git Bash 路径已保存", false);
  } catch (err) {
    toast("路径无效: " + err, true);
    await refreshGitBashState();
    e.target.value = state.settings?.git_bash_path || "";
  }
});

// ---------------- 日志字号 ----------------
// 与后端 settings.rs 的 LOG_FONT_* 常量保持一致：10~24px，越界回 13
const LOG_FONT_MIN = 10, LOG_FONT_MAX = 24, LOG_FONT_DEFAULT = 13;

/// 应用字号到 CSS 变量（.log-body 与 .ph-log-body 共用），并刷新所有服务页的字号显示
function applyLogFont(size) {
  const v = clampLogFont(size);
  document.documentElement.style.setProperty("--log-font", v + "px");
  document.querySelectorAll(".font-val").forEach((n) => (n.textContent = v));
  return v;
}
function clampLogFont(v) {
  v = Number(v);
  if (!Number.isFinite(v) || v < LOG_FONT_MIN || v > LOG_FONT_MAX) return LOG_FONT_DEFAULT;
  return Math.round(v);
}
function adjustLogFont(delta) {
  const cur = clampLogFont(state.settings?.log_font_size);
  const next = Math.min(LOG_FONT_MAX, Math.max(LOG_FONT_MIN, cur + delta));
  if (next === cur) return; // 已到边界，不请求不提示
  const applied = applyLogFont(next);
  saveSettings({ log_font_size: applied }).then((ok) => {
    if (!ok) applyLogFont(state.settings?.log_font_size); // 保存失败回显后端值
  });
}

// ---------------- 检查更新 / 自更新（预下载暂存 → 重启替换两段式） ----------------
let latestUpdate = null; // check_update 结果缓存（升级窗口与版本号红点共用）
let upgradeBusy = false; // 预下载进行中：禁用按钮、允许随时重开升级窗口看进度
let stagedVer = null; // 已暂存待替换的版本号（非 null = 左下角提醒条可见）
let bgPoll = null; // 后台预下载的进度轮询定时器

function setUpdDot(on) {
  $("upd-dot").classList.toggle("hidden", !on);
  $("upd-dot-check").classList.toggle("hidden", !on); // 右下角检查按钮同步挂点
}

$("btn-check-upd").addEventListener("click", onVersionClick);

function setUpdateUI(text, showDoBtn) {
  $("upd-desc").textContent = text;
  $("btn-do-update").classList.toggle("hidden", !showDoBtn);
}

// 左下角就绪提醒条：新版本已暂存，点击重启替换
function showReadyBar(ver) {
  stagedVer = ver;
  $("upd-ready-text").textContent = `新版本 v${ver} 已就绪，点击重启替换`;
  $("btn-upgrade-now").textContent = "重启并替换";
  $("upd-ready").classList.remove("hidden");
}

function hideReadyBar() {
  stagedVer = null;
  $("btn-upgrade-now").textContent = "立即升级";
  $("upd-ready").classList.add("hidden");
}

// 重启替换：后端原地交换程序并拉起新实例退出；成功路径上本界面随即关闭
async function applyStaged() {
  $("upd-ready-text").textContent = "正在重启替换…";
  try {
    await invoke("apply_update");
    return true;
  } catch (e) {
    toast(`重启替换失败: ${e}`, true);
    showReadyBar(stagedVer);
    return false;
  }
}

$("upd-ready").addEventListener("click", () => {
  if (stagedVer) applyStaged();
});

// 后台预下载：启动发现新版本即自动进行（静默失败），就绪后左下角提醒重启替换
function startBgPrepare() {
  if (upgradeBusy || stagedVer) return;
  upgradeBusy = true;
  $("btn-upgrade-now").disabled = true;
  bgPoll = setInterval(async () => {
    const p = await invoke("update_progress").catch(() => null);
    if (p) renderUpgradeProgress(p);
  }, 600);
  invoke("prepare_update")
    .then((v) => {
      showReadyBar(v);
      toast(`新版本 v${v} 已下载完成，点击左下角「重启替换」生效`, false);
    })
    .catch(() => {}) // 后台预下载失败静默：红点保留，可经版本号手动重试
    .finally(() => {
      clearInterval(bgPoll);
      bgPoll = null;
      upgradeBusy = false;
      $("btn-upgrade-now").disabled = false;
    });
}

// 打开升级窗口：填充版本信息与说明；升级进行中则保持进度区可见
function openUpgradeModal(u) {
  $("upg-cur").textContent = "v" + u.current;
  $("upg-latest").textContent = "v" + u.latest;
  $("upg-size").textContent = u.size ? fmtSize(u.size) : "—";
  // 说明为 Markdown 原文，按预排版文本展示（只取前 60 行防止超长 Release 撑爆弹窗）
  const notes = String(u.notes || "");
  const lines = notes.split("\n");
  $("upg-notes").textContent = lines.length > 60 ? lines.slice(0, 60).join("\n") + "\n…" : notes || "（无更新说明）";
  $("btn-upgrade-now").disabled = upgradeBusy;
  $("btn-upgrade-later").disabled = upgradeBusy;
  $("btn-upgrade-now").classList.toggle("hidden", !u.has_update && !stagedVer);
  if (stagedVer) showReadyBar(stagedVer); // 按钮文案随暂存态同步
  $("upg-progress").classList.toggle("hidden", !upgradeBusy);
  $("upg-error").classList.toggle("hidden", upgradeBusy);
  openModal("modal-upgrade");
}

// 版本号仅展示；检查更新入口统一走右下角 ⟳（btn-check-upd）
async function onVersionClick() {
  if (upgradeBusy || latestUpdate?.has_update) {
    openUpgradeModal(latestUpdate);
    return;
  }
  const foot = $("side-foot");
  const btn = $("btn-check-upd");
  foot.style.opacity = ".5";
  btn.classList.add("loading");
  try {
    const u = await invoke("check_update");
    latestUpdate = u;
    setUpdDot(u.has_update);
    if (u.has_update) {
      openUpgradeModal(u);
    } else {
      toast(`当前已是最新版本 v${u.current}`, false);
    }
  } catch (err) {
    toast(`检查更新失败：${err}`, true);
  } finally {
    foot.style.opacity = "";
    btn.classList.remove("loading");
  }
}

$("btn-check-upd").addEventListener("click", onVersionClick);

$("btn-upgrade-later").addEventListener("click", () => closeModal("modal-upgrade"));

// 进度条渲染：total 已知按百分比，未知走不确定态滑动条
function renderUpgradeProgress(p) {
  const pct = p.total > 0 ? Math.min(100, Math.round((p.downloaded / p.total) * 100)) : null;
  const label = { download: "下载安装包", extract: "解压安装包", ready: "下载完成，等待替换", swap: "替换程序文件" }[p.phase] || p.phase;
  const src = p.source ? `（${p.source}）` : "";
  $("upg-phase").textContent =
    p.phase === "download" && pct !== null
      ? `下载安装包 ${pct}%（${fmtSize(p.downloaded)} / ${fmtSize(p.total)}）${src}`
      : `${label}${src}…`;
  $("upg-bar-fill").style.width = pct === null ? "100%" : pct + "%";
  $("upg-bar-fill").classList.toggle("upg-indeterminate", pct === null);
}

// 升级结束（失败）：恢复按钮 + 错误落到窗口内错误区
function upgradeFail(msg) {
  upgradeBusy = false;
  $("btn-upgrade-now").disabled = false;
  $("btn-upgrade-later").disabled = false;
  const errBox = $("upg-error");
  errBox.textContent = msg;
  errBox.classList.remove("hidden");
}

// 立即升级：已暂存 → 直接重启替换；未暂存 → 预下载（进度可见）→ 就绪后自动替换
$("btn-upgrade-now").addEventListener("click", async () => {
  if (upgradeBusy) return;
  if (stagedVer) {
    $("btn-upgrade-now").disabled = true;
    $("btn-upgrade-later").disabled = true;
    renderUpgradeProgress({ phase: "swap", downloaded: 0, total: 0, source: "" });
    $("upg-progress").classList.remove("hidden");
    $("upg-error").classList.add("hidden");
    await applyStaged();
    return;
  }
  if (!latestUpdate?.has_update) return;
  upgradeBusy = true;
  $("btn-upgrade-now").disabled = true;
  $("btn-upgrade-later").disabled = true;
  $("upg-error").classList.add("hidden");
  $("upg-progress").classList.remove("hidden");
  renderUpgradeProgress({ phase: "download", downloaded: 0, total: latestUpdate.size || 0, source: "" });
  toast("正在下载并更新，完成后应用将自动重启替换…", false);
  // 进度轮询：prepare_update 在后端阻塞线程里跑，用独立命令读全局进度状态；
  // ready（暂存完成）即自动替换——手动触发的升级用户预期一步到位
  const poll = setInterval(async () => {
    try {
      const p = await invoke("update_progress");
      renderUpgradeProgress(p);
      if (p.phase === "ready") {
        clearInterval(poll);
        showReadyBar(stagedVer || latestUpdate?.latest);
        await applyStaged();
      } else if (p.phase === "failed") {
        clearInterval(poll);
        upgradeFail(p.error || "更新失败");
      }
    } catch (_) { /* 替换重启瞬间 invoke 会失败，忽略等下一轮 */ }
  }, 400);
  try {
    await invoke("prepare_update");
  } catch (err) {
    clearInterval(poll);
    // 正常成功路径会走到 ready 分支自动替换并退进程，到不了这里；
    // 退出瞬间的中断报错要甄别：已暂存就不算失败
    if (!stagedVer) {
      upgradeFail(`更新失败：${err}`);
      toast(`更新失败: ${err}`, true);
    }
  }
});

$("set-upd-source").addEventListener("change", (e) => saveSettings({ update_source: e.target.value }));

$("btn-check-update").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  btn.textContent = "检查中…";
  try {
    latestUpdate = await invoke("check_update");
    setUpdDot(latestUpdate.has_update);
    if (latestUpdate.has_update) {
      setUpdateUI(`发现新版本 v${latestUpdate.latest}（当前 v${latestUpdate.current}，来自 ${latestUpdate.source}）`, true);
    } else {
      setUpdateUI(`当前版本 v${latestUpdate.current} 已是最新（来自 ${latestUpdate.source}）`, false);
    }
  } catch (err) {
    setUpdateUI(`检查失败：${err}`, false);
  } finally {
    btn.disabled = false;
    btn.textContent = "检查更新";
  }
});

// 设置面板「下载并更新」统一走升级窗口：进度展示与失败提示只维护一份
$("btn-do-update").addEventListener("click", () => {
  if (latestUpdate?.has_update) openUpgradeModal(latestUpdate);
});

// ---------------- 渲染：侧栏 ----------------
// 树签名：只有数据真正变化才重建 DOM。轮询每 1.2s 全量重建会让悬停中的
// 按钮反复触发 visibility/opacity 淡入过渡 ⇒ 图标闪烁（排除 uptime 等纯时钟字段）。
function treeSignature() {
  return JSON.stringify({
    sel: state.selected,
    view: state.view,
    ph: state.projectHome,
    projects: state.projects.map((p) => [p.id, p.name, p.workdir || ""]),
    rows: state.rows.map((r) => [r.proj_id, r.id, r.state, r.phase || "", r.exit_code == null ? "" : r.exit_code]),
    pbusy: [...projBusyAct.entries()], // 一键启停进行中（loading 态渲染消费）
  });
}

function renderTree() {
  const sig = treeSignature();
  if (sig === state.treeSig) return;
  state.treeSig = sig;
  ui.tree.innerHTML = "";
  if (state.projects.length === 0) {
    const d = document.createElement("div");
    d.className = "empty-hint";
    d.innerHTML = "还没有项目<br>点上方「＋ 项目」创建";
    ui.tree.appendChild(d);
    return;
  }
  for (const p of state.projects) {
    const items = state.rows.filter((r) => r.proj_id === p.id);
    const group = document.createElement("div");
    group.className = "proj-group";
    const head = document.createElement("div");
    head.className = "proj-head";
    head.innerHTML = `
      <span class="p-title">
        <span class="p-name"></span><span class="p-id"></span>
        <span class="p-ws" title="" ${p.workdir ? "" : "hidden"}></span>
      </span>
      <span class="p-actions">
        <button class="p-btn" data-act="start" title="一键启动全部服务（按依赖顺序）">▶</button>
        <button class="p-btn" data-act="stop" title="一键停止全部服务（按依赖逆序）">■</button>
        <button class="p-btn" data-act="clone" title="克隆项目（含全部服务）">⧉</button>
        <button class="p-btn" data-act="edit" title="编辑项目（ID/名称/备注/工作空间）">✎</button>
        <button class="p-btn" data-act="term" title="打开终端（以项目工作空间为起始目录，类型取设置中的默认终端）">⌨</button>
      </span>`;
    head.querySelector(".p-name").textContent = p.name;
    head.querySelector(".p-id").textContent = `(${p.id})`;
    if (p.workdir) {
      // 与表单一致的工作空间展示：⎇ + 目录名，悬停看完整路径
      const base = p.workdir.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
      const wsEl = head.querySelector(".p-ws");
      wsEl.textContent = `⎇ ${base}`;
      wsEl.title = `工作空间: ${p.workdir}`;
    }
    // 选中态：项目首页打开时高亮项目行
    head.classList.toggle("active", state.view === "project" && state.projectHome === p.id);
    // 拖动排序（HTML5 DnD，委托在 #svc-tree 上）
    head.draggable = true;
    head.dataset.proj = p.id;
    // 点击项目名（非按钮区）→ 打开项目首页标签页
    head.addEventListener("click", (e) => {
      if (e.target.closest(".p-btn")) return;
      openProjectTab(p.id);
    });
    // 右键菜单与悬停按钮共用同一组动作（projMenuAct 分发）
    head.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      openProjMenu(e, p.id);
    });
    for (const act of ["start", "stop", "clone", "edit", "term"]) {
      head.querySelector(`[data-act="${act}"]`).addEventListener("click", (e) => {
        e.stopPropagation();
        projMenuAct(act, p.id);
      });
    }
    // 一键启停进行中（含启动前构建，可能数分钟）：start/stop 禁用 + 触发者转 spinner，
    // 防重复点击；状态挂 projLock/projBusyAct（已入树签名），轮询重建不丢、finally 统一复位
    if (projLock.has(p.id)) {
      const sBtn = head.querySelector('[data-act="start"]');
      const tBtn = head.querySelector('[data-act="stop"]');
      sBtn.disabled = true;
      tBtn.disabled = true;
      (projBusyAct.get(p.id) === "stop" ? tBtn : sBtn).classList.add("loading");
    }
    group.appendChild(head);
    if (items.length === 0) {
      const hint = document.createElement("div");
      hint.className = "empty-hint";
      hint.style.padding = "4px 10px 8px";
      hint.style.textAlign = "left";
      hint.textContent = "（暂无服务，点上方「＋ 服务」添加）";
      group.appendChild(hint);
    }
    for (const r of items) {
      const key = `${r.proj_id}/${r.id}`;
      const row = document.createElement("div");
      row.className = "svc-row" + (state.selected === key ? " active" : "");
      const stTxt = stateText(r);
      const stateCls = stateClsOf(r);
      row.innerHTML = `
        <span class="dot ${stateCls}"></span>
        <span class="row-main">
          <span class="row-line"><span class="s-id"></span><span class="s-state ${stateCls}"></span></span>
        </span>
        <span class="s-name"></span>`;
      row.querySelector(".s-id").textContent = r.id;
      row.querySelector(".s-state").textContent = stTxt;
      row.querySelector(".s-name").textContent = r.name;
      row.title = `${key} · ${r.name}\n${r.command}`;
      // 拖动排序（HTML5 DnD，委托在 #svc-tree 上）
      row.draggable = true;
      row.dataset.key = key;
      row.addEventListener("click", () => openServiceTab(key));
      row.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        openSvcMenu(e, key);
      });
      group.appendChild(row);
    }
    ui.tree.appendChild(group);
  }
}

// ---------------- 项目右键菜单（功能项 = 悬停按钮：start/stop/clone/edit） ----------------
let menuProjId = null;

function projMenuAct(act, pid) {
  closeProjMenu();
  if (act === "start") return projAction(pid, "proj_start");
  if (act === "stop") return projAction(pid, "proj_stop");
  if (act === "clone") {
    invoke("clone_project", { id: pid, newId: null })
      .then(async (newId) => {
        toast(`项目 ${pid} 已克隆为 ${newId}`, false);
        await refresh();
      })
      .catch((e) => toast(String(e), true));
    return;
  }
  if (act === "edit") {
    const proj = state.projects.find((p) => p.id === pid);
    if (proj) openProjectModal(proj);
    return;
  }
  if (act === "vcslog") return openVcsLogFlow(pid);
  if (act === "vcsstatus") return openVcsStatusFlow(pid);
  if (act === "term") return openProjectTerminal(pid); // term.js 提供（每次新建会话标签）
  if (act === "del") {
    confirmBox(`确定删除项目 "${pid}" ？项目下全部服务配置将一并删除（运行中服务会被拒绝，日志保留）。`, async () => {
      try {
        await invoke("delete_project", { id: pid });
        toast(`项目 ${pid} 已删除`, false);
        await refresh(); // 指向该项目的标签页由 closeStaleTabs 自动关闭
      } catch (e) {
        toast(String(e), true);
      }
    });
    return;
  }
}

function openProjMenu(e, pid) {
  menuProjId = pid;
  const menu = $("proj-menu");
  // VCS 与终端两项只在已绑定工作空间时可用（可用状态与数据同源）
  const proj = state.projects.find((p) => p.id === pid);
  const bound = !!(proj && proj.workdir);
  for (const act of ["vcslog", "vcsstatus", "term"]) {
    menu.querySelector(`[data-act="${act}"]`).classList.toggle("disabled", !bound);
  }
  menu.classList.remove("hidden");
  // 先渲染再测尺寸，视口边缘内收
  const r = menu.getBoundingClientRect();
  const x = Math.min(e.clientX, window.innerWidth - r.width - 6);
  const y = Math.min(e.clientY, window.innerHeight - r.height - 6);
  menu.style.left = Math.max(4, x) + "px";
  menu.style.top = Math.max(4, y) + "px";
}
function closeProjMenu() {
  $("proj-menu").classList.add("hidden");
  menuProjId = null;
}
// 菜单项点击（事件委托；禁用项不触发）
$("proj-menu").addEventListener("click", (e) => {
  const item = e.target.closest(".ctx-item");
  if (item && !item.classList.contains("disabled") && menuProjId) projMenuAct(item.dataset.act, menuProjId);
});
// 其他位置左键 / 右键 → 关闭两个菜单（右键落在菜单本体或可弹出来源上时保留）
document.addEventListener("click", (e) => {
  if (!e.target.closest("#proj-menu") && !e.target.closest("#svc-menu")) closeAllMenus();
  if (!e.target.closest("#ig-menu")) closeIgMenu();
});
document.addEventListener("contextmenu", (e) => {
  if (!e.target.closest(".proj-head") && !e.target.closest(".svc-row")) closeAllMenus();
  if (!e.target.closest(".commit-file")) closeIgMenu();
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") closeIgMenu();
});
window.addEventListener("blur", closeAllMenus);

function closeAllMenus() {
  closeProjMenu();
  closeSvcMenu();
}

// ---------------- 服务右键菜单（名称/顺序/快捷键/可用状态与顶栏完全一致） ----------------
let menuSvcKey = null;

function serviceRow(key) {
  return state.rows.find((r) => `${r.proj_id}/${r.id}` === key);
}

// 可用状态与顶栏一致：运行中禁「启动/删除」，非运行中禁「停止/重启」；
// 进行中（构建中/启动中）则反过来——启动/重启/删除禁用，「停止」保持可用以终止任务
function applySvcMenuState(row) {
  const menu = $("svc-menu");
  const set = (act, dis) => menu.querySelector(`[data-act="${act}"]`).classList.toggle("disabled", dis);
  const running = row?.state === "running";
  const busy = rowBusy(row);
  set("start", running || busy);
  set("stop", !running && !busy);
  set("restart", !running || busy);
  set("start-nobuild", running || busy);
  set("restart-nobuild", !running || busy);
  set("build-full", running || busy);
  set("del", running || busy);
  // 排序边界：同项目第一个禁「上移」、最后一个禁「下移」
  const key = menuSvcKey;
  const siblings = key ? state.rows.filter((r) => r.proj_id === key.split("/")[0]) : [];
  const i = siblings.findIndex((r) => `${r.proj_id}/${r.id}` === key);
  set("mvup", i <= 0);
  set("mvdown", i < 0 || i >= siblings.length - 1);
}

function openSvcMenu(e, key) {
  closeProjMenu();
  menuSvcKey = key;
  const row = serviceRow(key);
  applySvcMenuState(row);
  const menu = $("svc-menu");
  menu.classList.remove("hidden");
  const r = menu.getBoundingClientRect();
  const x = Math.min(e.clientX, window.innerWidth - r.width - 6);
  const y = Math.min(e.clientY, window.innerHeight - r.height - 6);
  menu.style.left = Math.max(4, x) + "px";
  menu.style.top = Math.max(4, y) + "px";
}
function closeSvcMenu() {
  $("svc-menu").classList.add("hidden");
  menuSvcKey = null;
}
function svcMenuAct(act, key) {
  closeSvcMenu();
  if (act === "start") return doAction("svc_start", "启动", key);
  if (act === "stop") return doAction("svc_stop", "停止", key);
  if (act === "restart") return doAction("svc_restart", "重启", key);
  // 免构建入口：编译产物已就位（AI/脚本先 svc build）时省去启动前构建
  if (act === "start-nobuild") return doAction("svc_start_nobuild", "仅启动", key);
  if (act === "restart-nobuild") return doAction("svc_restart_nobuild", "仅重启", key);
  // 强制全量构建：忽略增量构建缓存（怀疑缓存误判/产物被外部改动时用）
  if (act === "build-full") return doAction("svc_build_full", "全量构建", key);
  if (act === "mvup" || act === "mvdown") return moveServiceFlow(key, act === "mvup" ? "up" : "down");
  if (act === "edit") return editServiceFlow(key);
  if (act === "clone") return cloneServiceFlow(key);
  if (act === "del") return deleteServiceFlow(key);
}

// 上移/下移服务：交换声明位置并归一 order（侧栏顺序与启动顺序同步）
async function moveServiceFlow(key, dir) {
  try {
    await invoke("move_service", { key, dir });
    toast(`服务 ${key} 已${dir === "up" ? "上移" : "下移"}`, false);
    await refresh();
  } catch (e) {
    toast(`排序失败: ${e}`, true);
  }
}

// ---------------- 侧栏拖动排序（按住拖动：服务限同项目内，项目全局） ----------------
const treeDrag = { kind: null, key: null }; // kind: "svc" | "proj"

function clearDropMarkers() {
  ui.tree.querySelectorAll(".drop-above,.drop-below").forEach((el) => el.classList.remove("drop-above", "drop-below"));
}

ui.tree.addEventListener("dragstart", (e) => {
  const row = e.target.closest(".svc-row");
  const head = e.target.closest(".proj-head");
  if (row) {
    treeDrag.kind = "svc";
    treeDrag.key = row.dataset.key;
  } else if (head) {
    treeDrag.kind = "proj";
    treeDrag.key = head.dataset.proj;
  } else {
    return;
  }
  e.dataTransfer.effectAllowed = "move";
  e.dataTransfer.setData("text/plain", treeDrag.key);
  e.target.closest(".svc-row,.proj-head").classList.add("dragging");
});

ui.tree.addEventListener("dragend", () => {
  treeDrag.kind = null;
  treeDrag.key = null;
  clearDropMarkers();
  ui.tree.querySelectorAll(".dragging").forEach((el) => el.classList.remove("dragging"));
});

ui.tree.addEventListener("dragover", (e) => {
  if (!treeDrag.kind) return;
  clearDropMarkers();
  const t = e.target.closest(".svc-row,.proj-head");
  if (!t || t.classList.contains("dragging")) return;
  if (treeDrag.kind === "svc") {
    // 服务只能落回自己项目内的其他服务行
    if (!t.classList.contains("svc-row")) return;
    if (t.dataset.key.split("/")[0] !== treeDrag.key.split("/")[0]) return;
  } else if (!t.classList.contains("proj-head") || t.dataset.proj === treeDrag.key) {
    return; // 项目只能落在其他项目头上
  }
  e.preventDefault();
  e.dataTransfer.dropEffect = "move";
  const r = t.getBoundingClientRect();
  t.classList.add(e.clientY < r.top + r.height / 2 ? "drop-above" : "drop-below");
});

ui.tree.addEventListener("drop", (e) => {
  if (!treeDrag.kind) return;
  const t = e.target.closest(".svc-row,.proj-head");
  if (!t || t.classList.contains("dragging")) return;
  e.preventDefault();
  const above = t.classList.contains("drop-above");
  if (treeDrag.kind === "svc") {
    const pid = treeDrag.key.split("/")[0];
    const siblings = state.rows.filter((r) => r.proj_id === pid).map((r) => `${pid}/${r.id}`);
    const i = siblings.indexOf(treeDrag.key);
    const ti = siblings.indexOf(t.dataset.key);
    if (i < 0 || ti < 0) return;
    let ni = above ? ti : ti + 1; // 移除前语义
    if (i < ni) ni -= 1;          // 换算为「移除后语义」
    invoke("move_service_index", { key: treeDrag.key, index: ni })
      .then(refresh)
      .catch((err) => toast(`排序失败: ${err}`, true));
  } else {
    const ids = state.projects.map((p) => p.id);
    const i = ids.indexOf(treeDrag.key);
    const ti = ids.indexOf(t.dataset.proj);
    if (i < 0 || ti < 0) return;
    let ni = above ? ti : ti + 1;
    if (i < ni) ni -= 1;
    invoke("move_project_index", { id: treeDrag.key, index: ni })
      .then(refresh)
      .catch((err) => toast(`排序失败: ${err}`, true));
  }
  treeDrag.kind = null;
  clearDropMarkers();
});
$("svc-menu").addEventListener("click", (e) => {
  const item = e.target.closest(".ctx-item");
  if (item && !item.classList.contains("disabled") && menuSvcKey) {
    svcMenuAct(item.dataset.act, menuSvcKey);
  }
});

// 服务动作的统一入口：顶栏按钮 / 右键菜单 / 快捷键共用
async function doAction(cmd, label, key = state.selected) {
  if (!key) return;
  // 启动（含启动前构建）进行中时，允许「停止」打断：其余动作仍按 actionLock 串行。
  // 取消请求不能覆盖 state.busy——原启动请求还在等待返回，finally 由它负责复位
  const cancelling =
    cmd === "svc_stop" && !!state.busy && state.busy.key === key && isStartCmd(state.busy.cmd);
  if (state.actionLock && !cancelling) return;
  if (cancelling) {
    try {
      const msg = await invoke("svc_stop", { key });
      toast(msg || "已请求终止，任务正在中止…", false);
    } catch (e) {
      toast(`终止失败: ${e}`, true);
    }
    await refresh();
    return;
  }
  state.actionLock = true;
  // 按钮进行中态挂 state.busy（顶栏每 1.2s 重建 DOM，直接改 class 会被冲掉）；
  // 含启动前构建可能耗时数分钟——启动/重启置灰 + spinner，「停止」保持可用以便终止
  state.busy = { cmd, key, label };
  renderServiceTopbars();
  try {
    const msg = await invoke(cmd, { key });
    toast(msg || `${label}成功`, false);
    await refresh();
  } catch (e) {
    toast(`${label}失败: ${e}`, true);
  } finally {
    state.actionLock = false;
    state.busy = null;
    renderServiceTopbars(); // 成功/失败/异常三路统一恢复按钮可用态
    refresh(); // 任务结束后后端 phase 已清理，立刻拉一次权威状态
  }
}
function editServiceFlow(key) {
  const row = serviceRow(key);
  if (row) openServiceModal(row, true);
}
async function cloneServiceFlow(key) {
  try {
    const newKey = await invoke("clone_service", { key, newId: null });
    toast(`服务 ${key} 已克隆为 ${newKey}（默认停止）`, false);
    await refresh();
    openServiceTab(newKey);
  } catch (e) {
    toast(String(e), true);
  }
}
function deleteServiceFlow(key) {
  confirmBox(`确定删除服务 ${key} ？该操作只删配置，不影响项目本身。`, async () => {
    await invoke("delete_service", { key });
    const t = tabById("svc:" + key);
    if (t) closeTab(t); // 该服务的标签页随删除关闭（DOM 与日志状态一并清理）
    toast(`服务 ${key} 已删除`, false);
    await refresh();
  });
}

// 快捷键：与右键菜单/顶栏同一套（Ctrl+Alt+S/X/R/E/C/D）；弹窗打开或焦点在输入框时不触发
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    closeAllMenus();
    return;
  }
  if (!e.ctrlKey || !e.altKey || e.shiftKey || !state.selected) return;
  if (e.target.matches("input, textarea, select")) return;
  if (document.querySelector(".overlay:not(.hidden)")) return;
  const k = e.key.toLowerCase();
  const run = { s: ["svc_start", "启动"], x: ["svc_stop", "停止"], r: ["svc_restart", "重启"] };
  if (run[k]) {
    e.preventDefault();
    doAction(run[k][0], run[k][1]);
  } else if (k === "e") {
    e.preventDefault();
    editServiceFlow(state.selected);
  } else if (k === "c") {
    e.preventDefault();
    cloneServiceFlow(state.selected);
  } else if (k === "d") {
    e.preventDefault();
    deleteServiceFlow(state.selected);
  }
});

// ---------------- 项目一键启动/停止 ----------------
const projLock = new Set();
const projBusyAct = new Map(); // pid -> "start"|"stop"（进行中的那个按钮转 spinner）
async function projAction(pid, cmd) {
  if (projLock.has(pid)) return;
  projLock.add(pid);
  // 按钮 loading 态挂 projBusyAct（已入树签名）；hover 按钮隐藏在悬停层里，
  // 置位后立即重建侧栏保证状态可见；finally 统一复位（成功/失败/异常三路）
  projBusyAct.set(pid, cmd === "proj_start" ? "start" : "stop");
  renderTree();
  const label = cmd === "proj_start" ? "一键启动" : "一键停止";
  toast(`${label} ${pid}：执行中（有端口就绪检测/启动前构建时可能需要数分钟）…`, false);
  let unStep = null;
  try {
    // 后端编排每步推送 proj://step，等待期实时更新提示（listen 失败也不影响主流程）
    if (cmd === "proj_start")
      unStep = await listen("proj://step", (ev) => toast(`${label} ${pid}：${ev.payload}`, false));
    const out = await invoke(cmd, { proj: pid });
    toast(out.lines[out.lines.length - 1], !out.ok);
    await refresh();
  } catch (e) {
    toast(`${label}失败: ${e}`, true);
  } finally {
    if (unStep) unStep();
    projLock.delete(pid);
    projBusyAct.delete(pid);
    renderTree(); // 恢复按钮可用态（成功路径 refresh 已重建，此处兜底失败/异常路径）
  }
}

// ---------------- 渲染：顶栏（按服务标签页渲染） ----------------
// 所有打开的服务标签页随 refresh 全量刷新（后台页状态徽标也保持最新，
// 切回时无陈旧内容）；动作进行中的 loading 态同样按 tab 归属渲染。
function renderServiceTopbars() {
  for (const t of tabs.list) {
    if (t.kind === "service") renderTopbar(t);
  }
}

function renderTopbar(t) {
  const topbar = t.page.querySelector(".topbar");
  const row = state.rows.find((r) => `${r.proj_id}/${r.id}` === t.key);
  if (!row) {
    topbar.innerHTML = `<div class="topbar-empty">服务不存在或已被删除</div>`;
    return;
  }
  const key = t.key;
  const stCls = stateClsOf(row);
  const busy = rowBusy(row);
  const meta = [];
  if (row.state === "running" && row.pid) meta.push(`PID ${row.pid}`);
  if (row.state === "running" && row.uptime != null) meta.push(`已运行 ${fmtUptime(row.uptime)}`);
  if (busy) meta.push(`${stateText(row)}，可点「停止」终止`);
  topbar.innerHTML = "";
  const head = document.createElement("div");
  head.className = "sel-head";
  head.innerHTML = `
    <span class="sel-title"></span>
    <span class="pill ${stCls}"></span>
    <span class="sel-meta"></span>
    <span class="sel-spacer"></span>
    <button class="btn btn-green tb-start">▶ 启动</button>
    <button class="btn btn-danger tb-stop">■ 停止</button>
    <button class="btn btn-warn tb-restart">⟳ 重启</button>
    <button class="btn tb-edit">编辑</button>
    <button class="btn tb-clone" title="克隆为副本（命令/目录/环境/端口/依赖全保留）">克隆</button>
    <button class="btn btn-ghost tb-del">删除</button>`;
  head.querySelector(".sel-title").textContent = key;
  head.querySelector(".pill").textContent = stateText(row);
  head.querySelector(".sel-meta").textContent = meta.join(" · ");
  topbar.appendChild(head);

  const cmd = document.createElement("div");
  cmd.className = "sel-cmd";
  cmd.textContent = row.command;
  cmd.title = row.command;
  topbar.appendChild(cmd);

  // 可用状态与右键菜单一致：运行中禁用「启动/删除」，非运行中禁用「停止/重启」；
  // 进行中（构建中/启动中）时启动/重启/删除禁用，但「停止」必须可用——它触发终止
  const running = row.state === "running";
  const tb = (cls) => head.querySelector("." + cls);
  tb("tb-start").disabled = running || busy;
  tb("tb-stop").disabled = !running && !busy;
  tb("tb-restart").disabled = !running || busy;
  tb("tb-del").disabled = running || busy;
  // 快捷键提示（与右键菜单同一套）
  tb("tb-start").title = "启动 (Ctrl+Alt+S)";
  tb("tb-stop").title = "停止 (Ctrl+Alt+X)";
  tb("tb-restart").title = "重启 (Ctrl+Alt+R)";
  tb("tb-edit").title = "编辑 (Ctrl+Alt+E)";
  tb("tb-clone").title = "克隆为副本（命令/目录/环境/端口/依赖全保留）(Ctrl+Alt+C)";
  tb("tb-del").title = "删除 (Ctrl+Alt+D)";
  // 动作进行中（含启动前构建）：触发键转 spinner + 「xx中…」；「停止」保持可用，
  // 让用户随时终止构建/启动。状态挂 state.busy（渲染每 1.2s 重建 DOM，改 class 会被冲掉）
  if (state.busy && state.busy.key === key) {
    const b = {
      svc_start: "tb-start", svc_start_nobuild: "tb-start",
      svc_restart: "tb-restart", svc_restart_nobuild: "tb-restart",
      svc_build_full: "tb-restart",
      svc_stop: "tb-stop",
    }[state.busy.cmd];
    const btn = b && tb(b);
    if (btn) {
      btn.classList.add("loading");
      btn.textContent = `${state.busy.label}中…`;
      btn.title = "执行中（含启动前构建，可能需要数分钟；可点「停止」终止）…";
    }
    if (isStartCmd(state.busy.cmd)) {
      tb("tb-stop").disabled = false;
      tb("tb-stop").title = "停止 (Ctrl+Alt+X)：终止正在进行的构建/启动";
    }
  }

  tb("tb-start").addEventListener("click", () => doAction("svc_start", "启动", key));
  tb("tb-stop").addEventListener("click", () => doAction("svc_stop", "停止", key));
  tb("tb-restart").addEventListener("click", () => doAction("svc_restart", "重启", key));
  tb("tb-edit").addEventListener("click", () => editServiceFlow(key));
  tb("tb-clone").addEventListener("click", () => cloneServiceFlow(key));
  tb("tb-del").addEventListener("click", () => deleteServiceFlow(key));
}

// ---------------- 渲染：日志 ----------------
// 通用折叠渲染：连续 [webpack.Progress] 行原位更新同一节点（spCollapseLines 见 log-collapse.js）。
// st = {count, lastWasProgress}；主日志面板与首页每服务日志卡共用。
function appendLinesToEl(body, lines, st, maxNodes) {
  if (st.count === 0) body.innerHTML = "";
  const { items, inProgress } = spCollapseLines(lines, st.lastWasProgress);
  for (const it of items) {
    if (it.kind === "progress") {
      const last = body.lastElementChild;
      if (st.lastWasProgress && last && last.dataset.progress === "1") {
        last.textContent = "⏳ " + it.text; // 原位刷新：覆盖上一条进度摘要
      } else {
        const d = document.createElement("div");
        d.className = "log-line progress";
        d.dataset.progress = "1";
        d.textContent = "⏳ " + it.text;
        body.appendChild(d);
        st.count++;
      }
    } else {
      const d = document.createElement("div");
      d.className = lineClass(it.text);
      d.textContent = it.text;
      body.appendChild(d);
      st.count++;
    }
  }
  st.lastWasProgress = inProgress;
  while (st.count > maxNodes) {
    body.removeChild(body.firstChild);
    st.count--;
  }
}

// ---------------- 数据轮询 ----------------
async function refresh() {
  try {
    const ov = await invoke("overview");
    state.projects = ov.projects;
    state.rows = ov.services;
    // 崩溃告警：manager 检测到托管中进程异常退出即上报（人为 stop 不产生事件）。
    // 按 key@时间去重——轮询每 1.2s 一次，同一事件只提示一次
    if (ov.crashes?.length) {
      if (!state.seenCrashes) state.seenCrashes = new Set();
      for (const c of ov.crashes) {
        const id = `${c.key}@${c.at}`;
        if (!state.seenCrashes.has(id)) {
          state.seenCrashes.add(id);
          toast(`服务 ${c.key} 异常退出（PID ${c.pid}）${c.reason ? "：" + c.reason : ""}`, true);
        }
      }
    }
    closeStaleTabs(); // 指向已删除项目/服务的标签页自动关闭
    detectStateTransitions();
    renderTree();
    renderTabbar(); // 服务/项目改名后标签标题即时同步（签名未变则跳过重建）
    // 所有打开的标签页随数据刷新保持最新（后台页仅更新徽标/按钮，不重新拉日志，
    // 切回时不重新加载）；日志增量为按活动页拉取，后台页切回后按 offset 无缝续读
    for (const t of tabs.list) {
      if (t.kind === "service") renderTopbar(t);
      else if (t.kind === "project") {
        renderProjectHomeHead(t);
        renderPhLogs(t);
      }
    }
  } catch (e) {
    toast("刷新失败: " + e, true);
  }
}

// 服务状态变化检测：运行中 → 已退出 视为异常退出，按通知开关提醒
function detectStateTransitions() {
  for (const r of state.rows) {
    const key = `${r.proj_id}/${r.id}`;
    const prev = prevStateMap.get(key);
    if (prev && prev !== r.state) {
      if (prev === "running" && r.state === "exited" && state.settings?.notify) {
        toast(`⚠ 服务 ${key} 已退出（可能异常终止）${r.exit_code != null ? `，退出码 ${r.exit_code}` : ""}`, true);
      } else if (prev !== "running" && r.state === "running") {
        // 正常启动不提醒
      }
    }
    prevStateMap.set(key, r.state);
  }
}

// 日志轮询：只跟活动标签页（服务页增量跟随；项目页逐服务卡跟随；
// 终端页由 term.js 自己的轮询与事件驱动）。后台页切回时按 offset 续读，不丢行。
function pollLog() {
  const t = activeTab();
  if (!t) return;
  if (t.kind === "service") return pollSvcLog(t);
  if (t.kind === "project") return pollProjectLogs(t);
}

async function pollSvcLog(t) {
  try {
    const chunk = await invoke("read_log", { key: t.key, offset: t.offset });
    const body = t.page.querySelector(".log-body");
    if (chunk.offset === 0 && chunk.lines.length > 0) {
      body.innerHTML = ""; // 轮转重置
      t.st.count = 0;
      t.st.lastWasProgress = false;
    }
    if (chunk.lines.length > 0) {
      appendLinesToEl(body, chunk.lines, t.st, LOG_MAX_NODES);
      t.offset = chunk.offset;
      if (t.page.querySelector(".autoscroll").checked) body.scrollTop = body.scrollHeight;
    } else if (chunk.offset > t.offset) {
      t.offset = chunk.offset;
    }
  } catch (_) { /* 服务被删除等情况静默 */ }
}

// 选中服务时从尾部预热（read_since offset=0 会读整个文件，可能很大；
// 先整读再由前端只展示最后 200 行，后续增量从返回的 offset 继续）
async function pollSvcFromTail(t) {
  try {
    const chunk = await invoke("read_log", { key: t.key, offset: 0 });
    const body = t.page.querySelector(".log-body");
    appendLinesToEl(body, chunk.lines.slice(-200), t.st, LOG_MAX_NODES);
    t.offset = chunk.offset;
    const row = state.rows.find((r) => `${r.proj_id}/${r.id}` === t.key);
    t.page.querySelector(".log-path").textContent = row ? `data/logs/${row.proj_id}/${row.id}/svc.log` : "";
    if (t.page.querySelector(".autoscroll").checked) body.scrollTop = body.scrollHeight;
  } catch (_) { }
}

// ---------------- 服务标签页（顶栏 + 运行日志） ----------------
function buildServicePage(key) {
  const page = $("tpl-svc-page").content.firstElementChild.cloneNode(true);
  page.dataset.tab = "svc:" + key;
  // 清屏：仅清显示，文件与 offset 不动，后续增量照常追加
  page.querySelector(".btn-clear-log").addEventListener("click", () => {
    page.querySelector(".log-body").innerHTML = `<div class="log-placeholder">（已清屏，仅影响当前显示）</div>`;
    const t = tabById("svc:" + key);
    if (t) t.st.count = 0;
  });
  // 日志字号（全局生效：CSS 变量 + settings.json，本页显示值随全局刷新）
  page.querySelector(".font-minus").addEventListener("click", () => adjustLogFont(-1));
  page.querySelector(".font-plus").addEventListener("click", () => adjustLogFont(1));
  page.querySelector(".font-val").textContent = clampLogFont(state.settings?.log_font_size);
  return page;
}

// ---------------- 项目标签页（提交历史 / 待提交变更 / 端口检测 / 服务日志卡） ----------------
function buildProjectPage(pid) {
  const page = $("tpl-proj-page").content.firstElementChild.cloneNode(true);
  page.dataset.tab = "proj:" + pid;
  const tabOf = () => tabById("proj:" + pid);
  // 提交历史 / 待提交变更 / 端口检测的刷新按钮
  page.querySelector(".ph-log-refresh").addEventListener("click", () => {
    const t = tabOf();
    if (t) loadPhCommits(t);
  });
  page.querySelector(".ph-status-refresh").addEventListener("click", () => {
    const t = tabOf();
    if (t) loadPhChanges(t);
  });
  page.querySelector(".ph-port-refresh").addEventListener("click", () => {
    const t = tabOf();
    if (t) loadPhPorts(t);
  });
  // 列表 / 树形视图切换（勾选状态保留：复选框从 phSel 回显）
  page.querySelector(".btn-chg-view").addEventListener("click", (e) => {
    const t = tabOf();
    if (!t) return;
    t.chgView = t.chgView === "tree" ? "list" : "tree";
    e.currentTarget.textContent = t.chgView === "tree" ? "列表" : "树形";
    e.currentTarget.title = `当前：${t.chgView === "tree" ? "树形目录" : "平铺列表"}视图，点击切换（勾选状态保留）`;
    renderPhChanges(t);
  });
  // 忽略规则：在线编辑（弹窗保存后由 btn-ig-save 回调刷新当前页）
  page.querySelector(".btn-ig-edit").addEventListener("click", async () => {
    const t = tabOf();
    if (!t) return;
    try {
      const dto = await invoke("vcs_ignore_read", { proj: t.pid });
      igProj = t.pid;
      $("ig-file").textContent = dto.file;
      $("ig-text").value = dto.content;
      openModal("modal-ignore");
    } catch (e) {
      toast(String(e), true);
    }
  });
  // 端口清理：一键 / 手动（输入端口号或 PID，回车等同点击）
  page.querySelector(".btn-port-kill-all").addEventListener("click", () => {
    const t = tabOf();
    if (!t) return;
    const owners = t.phPorts || [];
    if (!owners.length) {
      toast("本项目没有占用中的端口", true);
      return;
    }
    confirmPortKill(owners, t);
  });
  page.querySelector(".btn-port-kill-manual").addEventListener("click", () => {
    const t = tabOf();
    if (t) manualPortKill(t);
  });
  page.querySelector(".ph-port-input").addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      const t = tabOf();
      if (t) manualPortKill(t);
    }
  });
  // 项目终端：以项目工作空间为起始目录打开（term.js 提供，幂等复用项目会话）
  page.querySelector(".btn-ph-term").addEventListener("click", () => {
    const t = tabOf();
    if (t) openProjectTerminal(t.pid);
  });
  // 反向代理管理（proxy.js 提供：监听器列表/编辑 + 近期请求 + 输入补全）
  page.querySelector(".btn-ph-proxy").addEventListener("click", () => {
    const t = tabOf();
    if (t) openProxyModal(t.pid);
  });
  // 选择性提交（可勾选文件，Git 支持推送）
  page.querySelector(".btn-ph-commit").addEventListener("click", () => {
    const t = tabOf();
    if (t) phCommit(t, false);
  });
  page.querySelector(".btn-ph-commit-push").addEventListener("click", () => {
    const t = tabOf();
    if (t) phCommit(t, true);
  });
  // 变更行右键 → 排除菜单（精确 / 同名 / 同类型 / 所在目录）
  page.querySelector(".ph-changes").addEventListener("contextmenu", (e) => {
    const row = e.target.closest(".commit-file");
    if (!row || !row.dataset.path) return;
    e.preventDefault();
    showIgMenu(e, row.dataset.path);
  });
  return page;
}

// 首次打开项目页时的初始化加载（切换回来不重复执行）
function initProjectPage(t) {
  renderProjectHomeHead(t);
  loadPhCommits(t);
  loadPhChanges(t);
  // 错峰：netstat+tasklist 与两次 git 子进程错开拉起，避免冷启动瞬时并发突刺
  setTimeout(() => loadPhPorts(t), 400);
  renderPhLogs(t);
}

// 页头（项目名 / 工作空间）随数据刷新同步（改名/绑定变更即时反映，无需重开页）
function renderProjectHomeHead(t) {
  const p = state.projects.find((x) => x.id === t.pid);
  t.page.querySelector(".ph-title").textContent = p ? `${p.name} (${t.pid})` : t.pid;
  const ws = t.page.querySelector(".ph-ws");
  if (p && p.workdir) {
    ws.textContent = `工作空间: ${p.workdir}`;
    ws.title = p.workdir;
  } else {
    ws.textContent = "未绑定工作空间";
    ws.title = "";
  }
}

function phEmpty(text) {
  const d = document.createElement("div");
  d.className = "ph-empty";
  d.textContent = text;
  return d;
}

// ---------------- 首页端口检测（TCP 监听占用 + 清理） ----------------
// 局部 DOM 构建辅助：el(标签, 文本, 类名)
function el(tag, text, cls) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
}

async function loadPhPorts(t) {
  const body = t.page.querySelector(".ph-ports");
  body.innerHTML = "";
  body.appendChild(phEmpty("检测中…"));
  // 注意：不清结果区（ph-port-result）——renderPortResult 填完反馈后马上会调本函数刷新列表，
  // 在这里隐藏会瞬间抹掉刚生成的清理结果
  try {
    const owners = await invoke("list_ports");
    renderPhPorts(t, owners);
  } catch (e) {
    body.innerHTML = "";
    body.appendChild(phEmpty("检测失败：" + e));
  }
}

// 本项目配置的端口 → 配置它的服务 id 列表（卡片过滤与行内标注共用）
function projectPortMap(pid) {
  const map = new Map();
  for (const r of state.rows) {
    if (r.proj_id === pid && r.port) {
      const p = Number(r.port);
      if (!map.has(p)) map.set(p, []);
      map.get(p).push(r.id);
    }
  }
  return map;
}

function renderPhPorts(t, owners) {
  const mine = projectPortMap(t.pid);
  // 项目视图：只展示本项目各服务配置的端口——list_ports 仍是全量枚举
  // （netstat 一次拿全，供手动清理兜底），但渲染层按配置端口过滤，
  // 系统与无关端口不进列表；已配置但当前空闲的端口显示「空闲」行
  const owned = owners.filter((o) => mine.has(o.port));
  t.phPorts = owned; // 一键清理只作用于展示中的占用项
  const body = t.page.querySelector(".ph-ports");
  body.innerHTML = "";
  const count = t.page.querySelector(".ph-port-count");
  count.hidden = mine.size === 0;
  count.textContent = `占用 ${owned.length} 项 / 配置 ${mine.size} 端口`;
  if (!mine.size) {
    body.appendChild(phEmpty("本项目没有服务配置监听端口（编辑服务配置端口后，这里只检测这些端口）"));
    return;
  }
  const head = document.createElement("div");
  head.className = "port-row port-head";
  head.append(el("span", "端口号"), el("span", "PID"), el("span", "进程"), el("span", ""));
  body.appendChild(head);
  for (const o of owned) {
    const row = document.createElement("div");
    row.className = "port-row";
    // 端口号与服务名徽标分属两个内层 span：端口号禁止收缩保证完整显示，
    // 空间不足时压缩量全部转嫁给徽标（省略号截断，不溢出压到相邻 PID 列，全名在 title 里悬停可看）
    const num = el("span", "", "port-num mono");
    num.appendChild(el("span", String(o.port), "port-plain"));
    for (const sid of mine.get(o.port)) {
      const badge = el("em", sid, "port-badge");
      badge.title = `本项目服务 ${sid} 配置的端口`;
      num.appendChild(badge);
    }
    const name = el("span", o.name, "port-name");
    name.title = o.name;
    row.append(num, el("span", String(o.pid), "mono"), name);
    const kill = document.createElement("button");
    kill.className = "btn btn-ghost btn-sm";
    kill.textContent = "清理";
    kill.title = `强制结束 ${o.name} (PID ${o.pid})，释放端口 ${o.port}`;
    kill.onclick = () => confirmPortKill([o], t);
    row.appendChild(kill);
    body.appendChild(row);
  }
  // 已配置但当前空闲的端口：显示「空闲」行，让每个配置端口都有交代
  const busy = new Set(owned.map((o) => o.port));
  for (const [p, sids] of [...mine].sort((a, b) => a[0] - b[0])) {
    if (busy.has(p)) continue;
    const row = document.createElement("div");
    row.className = "port-row port-free";
    const num = el("span", "", "port-num mono");
    const badge = el("em", sids.join("/"), "port-badge");
    badge.title = `本项目服务 ${sids.join("/")} 配置的端口`;
    num.append(el("span", String(p), "port-plain"), badge);
    row.append(num, el("span", "—"), el("span", "空闲"));
    body.appendChild(row);
  }
}

// 确认 → 执行清理 → 结果反馈（行内清理与一键清理共用；后端会拒绝系统保留 PID）
function confirmPortKill(targets, t) {
  const desc = [...new Map(targets.map((x) => [x.pid, x])).values()]
    .map((x) => `${x.name}（PID ${x.pid}${x.port ? "，端口 " + x.port : ""}）`)
    .join("、");
  confirmBox(`确定强制结束以下进程？\n${desc}\n\n进程内未保存的数据将丢失，被清理的服务需重新启动。`, async () => {
    await runPortKill([...new Set(targets.map((x) => x.pid))], t);
  });
}

async function runPortKill(pids, t) {
  try {
    const outcomes = await invoke("kill_pids", { pids });
    renderPortResult(t, outcomes);
    const okN = outcomes.filter((o) => o.ok).length;
    const failN = outcomes.length - okN;
    if (failN === 0) toast(`已结束 ${okN} 个进程`);
    else toast(`清理完成：${okN} 成功 / ${failN} 失败`, okN === 0);
  } catch (e) {
    toast(String(e), true);
  }
}

function renderPortResult(t, outcomes) {
  const box = t.page.querySelector(".ph-port-result");
  box.hidden = false;
  box.innerHTML = "";
  for (const o of outcomes) {
    const line = el("div", `${o.ok ? "✓" : "✗"} ${o.name}（PID ${o.pid}）：${o.msg}`,
      "port-result-line " + (o.ok ? "ok" : "fail"));
    box.appendChild(line);
  }
  loadPhPorts(t); // 清理后立即刷新占用列表
}

// 手动清理：输入端口号或 PID——能对上当前监听端口就按端口清（可能多进程），否则按 PID 清
async function manualPortKill(t) {
  const raw = t.page.querySelector(".ph-port-input").value.trim();
  if (!/^\d+$/.test(raw)) {
    toast("请输入数字端口号或 PID", true);
    return;
  }
  const n = Number(raw);
  let owners = [];
  try {
    owners = await invoke("list_ports");
  } catch (e) {
    toast(String(e), true);
    return;
  }
  const byPort = owners.filter((o) => o.port === n);
  if (byPort.length) {
    confirmPortKill(byPort, t);
    return;
  }
  const byPid = owners.find((o) => o.pid === n);
  confirmPortKill([{ pid: n, name: byPid ? byPid.name : "未知进程", port: null }], t);
}

// 提交卡片构建（项目首页与「提交历史」弹窗共用）
function buildCommitItem(c) {
  const item = document.createElement("div");
  item.className = "commit";
  const head = document.createElement("div");
  head.className = "commit-head";
  head.innerHTML = `<span class="commit-rev"></span><span class="commit-author"></span><span class="commit-date"></span>`;
  head.querySelector(".commit-rev").textContent = c.revision.slice(0, 8);
  head.querySelector(".commit-author").textContent = c.author;
  head.querySelector(".commit-date").textContent = fmtDate(c.date);
  const msg = document.createElement("div");
  msg.className = "commit-msg";
  msg.textContent = c.message;
  item.appendChild(head);
  item.appendChild(msg);
  if (c.files.length) {
    const det = document.createElement("details");
    const sum = document.createElement("summary");
    sum.textContent = `变更文件（${c.files.length}）`;
    det.appendChild(sum);
    for (const f of c.files) {
      const fl = document.createElement("div");
      fl.className = "commit-file";
      fl.innerHTML = `<span class="chg-act ${chgActCls(f.action)}"></span><span class="chg-path"></span>`;
      fl.querySelector(".chg-act").textContent = f.action;
      fl.querySelector(".chg-path").textContent = f.path;
      det.appendChild(fl);
    }
    item.appendChild(det);
  }
  return item;
}

async function loadPhCommits(t) {
  const body = t.page.querySelector(".ph-commits");
  body.innerHTML = "";
  body.appendChild(phEmpty("加载中…"));
  try {
    const info = await invoke("vcs_info", { proj: t.pid });
    vcsBadgeRender(t.page.querySelector(".ph-vcs"), info.vcs);
    if (!info.workdir) {
      body.innerHTML = "";
      body.appendChild(phEmpty("项目未绑定工作空间，可在「编辑项目」中绑定后查看"));
      return;
    }
    if (!info.vcs) {
      body.innerHTML = "";
      body.appendChild(phEmpty("工作目录未检测到 Git/SVN 仓库（.git 或 .svn）"));
      return;
    }
    const commits = await invoke("vcs_log", { proj: t.pid, limit: 10 });
    body.innerHTML = "";
    if (!commits.length) {
      body.appendChild(phEmpty("仓库还没有提交记录"));
      return;
    }
    for (const c of commits) body.appendChild(buildCommitItem(c));
  } catch (e) {
    body.innerHTML = "";
    body.appendChild(phEmpty(String(e)));
  }
}

async function loadPhChanges(t) {
  const body = t.page.querySelector(".ph-changes");
  body.innerHTML = "";
  body.appendChild(phEmpty("加载中…"));
  try {
    const info = await invoke("vcs_info", { proj: t.pid });
    t.phInfo = info;
    t.phSel = new Set(); // 重载后勾选清空
    if (!info.workdir) {
      body.innerHTML = "";
      body.appendChild(phEmpty("项目未绑定工作空间，可在「编辑项目」中绑定后查看"));
      updatePhCommitBar(t);
      return;
    }
    if (!info.vcs) {
      body.innerHTML = "";
      body.appendChild(phEmpty("工作目录未检测到 Git/SVN 仓库（.git 或 .svn）"));
      updatePhCommitBar(t);
      return;
    }
    const changes = await invoke("vcs_status", { proj: t.pid });
    t.phChanges = changes; // 缓存供视图切换重渲染
    renderPhChanges(t);
    updatePhCommitBar(t);
  } catch (e) {
    const body2 = t.page.querySelector(".ph-changes");
    body2.innerHTML = "";
    body2.appendChild(phEmpty(String(e)));
    updatePhCommitBar(t);
  }
}

// ---------------- 待提交变更渲染（列表 / 树形双视图，按项目标签页隔离） ----------------

/// 构建单行（文件或目录）：复选框勾选状态与该页 phSel 联动
function chgRow(t, path, label, action, vcs, isDir) {
  const row = document.createElement("div");
  row.className = "commit-file" + (isDir ? " chg-dir" : "");
  row.dataset.path = path; // 右键排除用
  const act = action || " ";
  // ★ 先拼行内容再前插复选框：innerHTML += 会重建子节点，把复选框上已绑的
  //   change 监听器一并冲掉（v1.0.9 存量缺陷：文件行勾选不更新 phSel，仅目录
  //   批量勾选因在行外补绑而幸存）
  row.innerHTML = `<span class="chg-act ${chgActCls(act)}"></span><span class="chg-path"></span>`;
  if (isDir) row.querySelector(".chg-act").className = "chg-act"; // 目录行是折叠箭头，用中性色
  row.querySelector(".chg-act").textContent = isDir ? "▸" : act;
  row.querySelector(".chg-path").textContent = label;
  const cb = document.createElement("input");
  cb.type = "checkbox";
  cb.className = "ph-chk";
  cb.dataset.path = path;
  cb.checked = t.phSel.has(path);
  // SVN 未纳管/外部/丢失文件无法直接提交，禁勾选并说明
  const svnUncommittable = vcs === "svn" && ["?", "!", "X", "~"].includes(action);
  cb.disabled = svnUncommittable;
  if (svnUncommittable) cb.title = "该条目 SVN 无法直接提交（未纳管等），需先 svn add 或处理";
  // 文件行绑定单行勾选；目录行由 renderChgTree 补绑「批量勾选子树」处理器（单一职责，
  // 双绑会让目录 path 本身混入 phSel 形成脏条目）
  if (!isDir) cb.addEventListener("change", () => onPhCheckChange(t, cb));
  row.insertBefore(cb, row.firstChild);
  return row;
}

function renderPhChanges(t) {
  const body = t.page.querySelector(".ph-changes");
  const vcs = t.phInfo?.vcs;
  body.innerHTML = "";
  if (!t.phChanges.length) {
    body.appendChild(phEmpty("工作区干净，没有待提交的变更"));
    updatePhCommitBar(t);
    return;
  }
  if (t.chgView === "tree") {
    renderChgTree(t, body, buildChgTree(t.phChanges), "", vcs);
  } else {
    for (const f of t.phChanges) body.appendChild(chgRow(t, f.path, f.path, f.action, vcs, false));
  }
  updatePhCommitBar(t);
}

/// 变更路径 → 目录树：{dirs: Map(name, node), files: [{name, path, action}]}
function buildChgTree(changes) {
  const root = { dirs: new Map(), files: [] };
  for (const f of changes) {
    const parts = f.path.replace(/\\/g, "/").split("/");
    let node = root;
    for (let i = 0; i < parts.length - 1; i++) {
      const seg = parts[i];
      if (!node.dirs.has(seg)) node.dirs.set(seg, { dirs: new Map(), files: [] });
      node = node.dirs.get(seg);
    }
    node.files.push({ name: parts[parts.length - 1], path: f.path, action: f.action });
  }
  return root;
}

/// 收集子树内全部文件路径（目录勾选批量选中/取消用）
function collectChgPaths(node, out) {
  for (const f of node.files) out.push(f.path);
  for (const d of node.dirs.values()) collectChgPaths(d, out);
  return out;
}

function renderChgTree(t, container, node, prefix, vcs) {
  for (const [name, sub] of [...node.dirs.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
    const dirPath = prefix ? `${prefix}/${name}` : name;
    const all = collectChgPaths(sub, []);
    const selected = all.filter((p) => t.phSel.has(p)).length;
    const row = chgRow(t, dirPath, name + "/", "", vcs, true);
    const cb = row.querySelector(".ph-chk");
    cb.checked = selected === all.length;
    cb.indeterminate = selected > 0 && selected < all.length;
    // 目录勾选 = 批量选中/取消其下全部文件（含子目录）
    cb.addEventListener("change", () => {
      for (const p of all) {
        if (cb.checked) t.phSel.add(p);
        else t.phSel.delete(p);
      }
      renderPhChanges(t); // 子项复选框状态同步（折叠态也一致）
    });
    // 状态徽标列显示折叠箭头；整行点击折叠/展开（勾选框除外）
    row.querySelector(".chg-act").textContent = t.chgCollapse.get(dirPath) ? "▸" : "▾";
    row.addEventListener("click", (e) => {
      if (e.target.closest(".ph-chk")) return;
      t.chgCollapse.set(dirPath, !t.chgCollapse.get(dirPath));
      renderPhChanges(t);
    });
    container.appendChild(row);
    const kids = document.createElement("div");
    kids.style.paddingLeft = "16px";
    if (t.chgCollapse.get(dirPath)) kids.hidden = true;
    renderChgTree(t, kids, sub, dirPath, vcs);
    container.appendChild(kids);
  }
  for (const f of [...node.files].sort((a, b) => a.name.localeCompare(b.name))) {
    container.appendChild(chgRow(t, f.path, f.name, f.action, vcs, false));
  }
}

// ---------------- 忽略规则：在线编辑 + 右键快速排除 ----------------
// 「忽略规则」按钮的打开入口在各项目页内（buildProjectPage），
// 此处仅保留保存回调与右键排除菜单（全局弹窗层）
let igProj = null; // 编辑器当前针对的项目

$("btn-ig-save").addEventListener("click", async () => {
  if (!igProj) return;
  try {
    await invoke("vcs_ignore_save", { proj: igProj, content: $("ig-text").value });
    closeModal("modal-ignore");
    toast("忽略规则已保存并生效", false);
    const t = tabById("proj:" + igProj);
    if (t) loadPhChanges(t); // 立即按新规则刷新对应项目页
  } catch (e) {
    toast(`保存失败: ${e}`, true);
  }
});

// 右键变更行 → 排除菜单（按需生成：精确 / 同名 / 同扩展名 / 所在目录）
let igMenuPath = null;
function closeIgMenu() {
  $("ig-menu").classList.add("hidden");
  igMenuPath = null;
}
function showIgMenu(e, path) {
  igMenuPath = path;
  const norm = path.replace(/\\/g, "/");
  const segs = norm.split("/");
  const base = segs[segs.length - 1];
  const items = [["✕", `排除此文件（精确）`, "/" + norm]];
  if (segs.length > 1) {
    items.push(["≡", `排除同名「${base}」（任意层级）`, base]);
  }
  const dot = base.lastIndexOf(".");
  if (dot > 0) {
    items.push(["*", `排除 *.${base.slice(dot + 1)}（全部同类型）`, "*." + base.slice(dot + 1)]);
  }
  if (segs.length > 1) {
    const parent = segs.slice(0, -1).join("/");
    items.push(["▸", `排除所在目录 ${parent}/（其下全部）`, "/" + parent + "/"]);
  }
  const menu = $("ig-menu");
  menu.innerHTML = "";
  for (const [ico, label, pattern] of items) {
    const it = document.createElement("div");
    it.className = "ctx-item";
    it.innerHTML = `<span class="ico">${ico}</span><span class="ig-label"></span>`;
    it.querySelector(".ig-label").textContent = label;
    it.addEventListener("click", () => {
      closeIgMenu();
      excludeByPattern(pattern);
    });
    menu.appendChild(it);
  }
  menu.classList.remove("hidden");
  // 贴光标并收在视口内
  const mw = menu.offsetWidth, mh = menu.offsetHeight;
  menu.style.left = Math.min(e.clientX, innerWidth - mw - 8) + "px";
  menu.style.top = Math.min(e.clientY, innerHeight - mh - 8) + "px";
}
async function excludeByPattern(pattern) {
  const t = activeTab();
  if (!t || t.kind !== "project") return;
  try {
    toast(await invoke("vcs_ignore_exclude", { proj: t.pid, pattern }), false);
    loadPhChanges(t); // 立即生效：命中条目从列表消失
  } catch (e) {
    toast(String(e), true);
  }
}

// ---------------- 项目页：每服务一张日志卡（含启动/停止/重启） ----------------
function phLogCard(t, key) {
  // 放大中的卡片在 #ph-zoom 遮罩层里（不在本页 .ph-logs）：一并查找，
  // 否则放大期间 renderPhLogs 会误判「无卡」而重建，还原后出现重复卡片
  const sel = `[data-key="${CSS.escape(key)}"]`;
  return document.querySelector(`#ph-zoom ${sel}`) || t.page.querySelector(sel);
}

const PH_LOG_MAX = 400; // 项目页每服务日志卡片的最大节点数

function updatePhLogCard(card, r) {
  const pill = card.querySelector(".pill");
  const running = r.state === "running";
  const busy = rowBusy(r);
  pill.className = `pill ${stateClsOf(r)}`;
  pill.textContent = stateText(r);
  // 与顶栏同一套守卫：运行中禁「启动」，非运行中禁「停止/重启」；
  // 进行中（构建中/启动中）把「停止」放出来用于终止任务
  card.querySelector('[data-act="start"]').disabled = running || busy;
  card.querySelector('[data-act="stop"]').disabled = !running && !busy;
  card.querySelector('[data-act="restart"]').disabled = !running || busy;
}

function buildPhLogCard(t, r) {
  const key = `${r.proj_id}/${r.id}`;
  const card = document.createElement("div");
  card.className = "ph-log-card";
  card.dataset.key = key;
  const head = document.createElement("div");
  head.className = "ph-log-head";
  head.innerHTML = `
    <span class="ph-log-name"></span><span class="pill stopped"></span><span class="ph-log-spacer"></span>
    <button class="btn btn-green btn-sm" data-act="start" title="启动该服务">▶ 启动</button>
    <button class="btn btn-danger btn-sm" data-act="stop" title="停止该服务">■ 停止</button>
    <button class="btn btn-warn btn-sm" data-act="restart" title="重启该服务">⟳ 重启</button>
    <button class="btn btn-ghost btn-sm ph-btn-scroll" title="暂停自动滚动（当前开启）">⏸ 滚动</button>
    <button class="btn btn-ghost btn-sm ph-btn-clear" title="清空当前显示（不影响日志文件）">清屏</button>
    <button class="btn btn-ghost btn-sm" data-zoom title="放大 / 还原（Esc 也可还原）">⛶</button>`;
  head.querySelector(".ph-log-name").textContent = r.name ? `${r.name} (${r.id})` : r.id;
  head.querySelector('[data-act="start"]').addEventListener("click", () => doAction("svc_start", "启动", key));
  head.querySelector('[data-act="stop"]').addEventListener("click", () => doAction("svc_stop", "停止", key));
  head.querySelector('[data-act="restart"]').addEventListener("click", () => doAction("svc_restart", "重启", key));
  const body = document.createElement("div");
  body.className = "ph-log-body";
  body.innerHTML = `<div class="log-placeholder">（暂无日志）</div>`;
  card.appendChild(head);
  card.appendChild(body);
  // 自动滚动暂停/恢复
  const scrollBtn = head.querySelector(".ph-btn-scroll");
  scrollBtn.addEventListener("click", () => {
    const st = t.phLogSt.get(key);
    if (!st) return;
    st.autoscroll = !st.autoscroll;
    scrollBtn.textContent = st.autoscroll ? "⏸ 滚动" : "▶ 滚动";
    scrollBtn.title = st.autoscroll ? "暂停自动滚动（当前开启）" : "恢复自动滚动（当前暂停）";
    if (st.autoscroll) body.scrollTop = body.scrollHeight;
  });
  // 清屏（仅清显示，文件与 offset 不动，后续增量照常追加）
  head.querySelector(".ph-btn-clear").addEventListener("click", () => {
    const st = t.phLogSt.get(key);
    body.innerHTML = `<div class="log-placeholder">（已清屏，仅影响当前显示）</div>`;
    if (st) {
      st.count = 0;
      st.lastWasProgress = false;
    }
  });
  return card;
}

// 同步项目页日志卡与最新服务列表（只增删/更新，不重建既有卡，避免悬停闪烁）
function renderPhLogs(t) {
  const wrap = t.page.querySelector(".ph-logs");
  const svcs = state.rows.filter((r) => r.proj_id === t.pid);
  if (!svcs.length) {
    wrap.innerHTML = "";
    t.phLogSt.clear();
    wrap.appendChild(phEmpty("该项目还没有服务，可在左侧「＋ 服务」添加"));
    return;
  }
  const seen = new Set();
  for (const r of svcs) {
    const key = `${r.proj_id}/${r.id}`;
    seen.add(key);
    let card = phLogCard(t, key);
    if (!card) {
      // 首次打开过占位（空态提示）则清掉
      if (!wrap.querySelector(".ph-log-card")) wrap.innerHTML = "";
      card = buildPhLogCard(t, r);
      wrap.appendChild(card);
      t.phLogSt.set(key, { count: 0, lastWasProgress: false, offset: 0, autoscroll: true });
      loadPhSvcTail(t, key);
    }
    updatePhLogCard(card, r);
  }
  // 放大中的卡片不在 .ph-logs 内：其服务被删时先还原，让下面的清理循环接管
  const zoomedCard = document.querySelector("#ph-zoom .zoomed");
  if (zoomedCard && zoomedCard.classList.contains("ph-log-card") && !seen.has(zoomedCard.dataset.key)) {
    restoreZoom();
  }
  for (const card of [...wrap.children]) {
    if (card.classList.contains("ph-log-card") && !seen.has(card.dataset.key)) {
      t.phLogSt.delete(card.dataset.key);
      card.remove();
    }
  }
}
// 卡片放大/还原逻辑在 zoom-card.js（独立文件，restoreZoom 为全局函数）

async function loadPhSvcTail(t, key) {
  const st = t.phLogSt.get(key);
  if (!st) return;
  try {
    const chunk = await invoke("read_log", { key, offset: 0 });
    const card = phLogCard(t, key);
    if (!card) return;
    const body = card.querySelector(".ph-log-body");
    // 后端返回整个文件；为避免大文件，前端只展示最后 200 行
    appendLinesToEl(body, chunk.lines.slice(-200), st, PH_LOG_MAX);
    st.offset = chunk.offset;
    if (st.autoscroll) body.scrollTop = body.scrollHeight;
  } catch (_) { /* 服务刚删/日志不存在时静默 */ }
}

// 项目页打开期间：逐服务增量跟随日志（页在后台时暂停，切回按 offset 无缝续读）
async function pollProjectLogs(t) {
  if (!t.page.isConnected) return;
  for (const [key, st] of t.phLogSt) {
    try {
      const chunk = await invoke("read_log", { key, offset: st.offset });
      const card = phLogCard(t, key);
      if (!card) continue;
      const body = card.querySelector(".ph-log-body");
      if (chunk.offset === 0 && chunk.lines.length > 0) {
        st.count = 0;
        st.lastWasProgress = false; // 轮转重置
      }
      if (chunk.lines.length > 0) {
        appendLinesToEl(body, chunk.lines, st, PH_LOG_MAX);
        st.offset = chunk.offset;
        if (st.autoscroll) body.scrollTop = body.scrollHeight;
      } else if (chunk.offset > st.offset) {
        st.offset = chunk.offset;
      }
    } catch (_) { /* 静默 */ }
  }
}

// ---------------- 项目页：待提交变更勾选与选择性提交 ----------------
function updatePhCommitBar(t) {
  const info = t.phInfo;
  const bar = t.page.querySelector(".ph-commit-bar");
  const show = !!(info && info.workdir && info.vcs);
  bar.hidden = !show;
  const count = t.page.querySelector(".ph-sel-count");
  count.hidden = !show || t.phSel.size === 0;
  count.textContent = `已选 ${t.phSel.size}`;
  const has = t.phSel.size > 0;
  t.page.querySelector(".btn-ph-commit").disabled = !has;
  t.page.querySelector(".btn-ph-commit-push").disabled = !has;
  // SVN 无推送概念：禁用并说明
  const svn = info && info.vcs === "svn";
  t.page.querySelector(".btn-ph-commit-push").title = svn ? "SVN 没有推送概念，点击等同「提交」" : "提交选中文件后推送到远程";
}

function onPhCheckChange(t, cb) {
  if (cb.checked) t.phSel.add(cb.dataset.path);
  else t.phSel.delete(cb.dataset.path);
  updatePhCommitBar(t);
}

async function phCommit(t, push) {
  const pid = t.pid;
  if (!pid) return;
  const msgInput = t.page.querySelector(".ph-commit-msg");
  const msg = msgInput.value.trim();
  if (!msg) { toast("请先填写提交信息", true); return; }
  if (t.phSel.size === 0) { toast("请先勾选要提交的文件", true); return; }
  const files = [...t.phSel];
  t.page.querySelector(".btn-ph-commit").disabled = true;
  t.page.querySelector(".btn-ph-commit-push").disabled = true;
  try {
    const summary = await invoke("vcs_commit", { proj: pid, files, message: msg, push });
    toast(`提交完成：${summary}`, false);
    msgInput.value = "";
    t.phSel = new Set();
    await Promise.all([loadPhChanges(t), loadPhCommits(t)]);
  } catch (e) {
    toast(`提交失败: ${e}`, true);
    updatePhCommitBar(t); // 恢复按钮可用性
  }
}

// ---------------- 弹窗通用 ----------------
function openModal(id) { $(id).classList.remove("hidden"); }
function closeModal(id) { $(id).classList.add("hidden"); }
document.querySelectorAll("[data-close]").forEach((b) => {
  b.addEventListener("click", () => b.closest(".overlay").classList.add("hidden"));
});
// 点击遮罩关闭
document.querySelectorAll(".overlay").forEach((ov) => {
  ov.addEventListener("mousedown", (e) => { if (e.target === ov) ov.classList.add("hidden"); });
});

let confirmCb = null;
function confirmBox(text, cb) {
  $("confirm-text").textContent = text;
  confirmCb = cb;
  openModal("modal-confirm");
}
$("btn-confirm-ok").addEventListener("click", async () => {
  closeModal("modal-confirm");
  if (confirmCb) {
    const cb = confirmCb;
    confirmCb = null;
    try { await cb(); } catch (e) { toast(String(e), true); }
  }
});

// ---------------- 项目弹窗（添加 / 编辑共用） ----------------
let projEditId = null; // 非 null = 编辑模式

function openProjectModal(proj) {
  projEditId = proj ? proj.id : null;
  $("proj-modal-title").textContent = proj ? "编辑项目" : "添加项目";
  $("f-proj-id").value = proj ? proj.id : "";
  // ID 可改：后端校验重名/格式，项目内有运行中服务时拒绝
  $("f-proj-id").disabled = false;
  $("f-proj-name").value = proj ? proj.name : "";
  $("f-proj-remark").value = proj ? proj.remark : "";
  // 工作空间：新建/编辑都支持。编辑=回显 + 绑定/解除按钮；新建=填写路径，保存时绑定
  $("proj-ws-section").hidden = false;
  $("btn-ws-bind").hidden = !proj;
  $("btn-ws-unbind").hidden = !proj;
  $("f-proj-workdir").value = proj ? proj.workdir || "" : "";
  if (proj) {
    refreshWsStatusLine(proj.id);
  } else {
    const el = $("f-proj-ws-status");
    el.textContent = "未绑定（填写目录路径，保存项目时绑定）";
    el.className = "ws-status off";
  }
  openModal("modal-project");
  (proj ? $("f-proj-name") : $("f-proj-id")).focus();
}

// 新建模式：目录路径输入后即时预览版本控制类型（blur 触发，编辑模式走 refreshWsStatusLine）
$("f-proj-workdir").addEventListener("change", async () => {
  if (projEditId) return; // 编辑模式的状态行由绑定/解除/打开弹窗时刷新
  const dir = $("f-proj-workdir").value.trim();
  const el = $("f-proj-ws-status");
  if (!dir) {
    el.textContent = "未绑定（填写目录路径，保存项目时绑定）";
    el.className = "ws-status off";
    return;
  }
  try {
    const vcs = await invoke("vcs_detect", { path: dir });
    el.textContent = `${dir}（${vcs ? "检测到 " + vcs.toUpperCase() : "未检测到 Git/SVN"}）`;
    el.className = "ws-status " + (vcs ? "on" : "warn");
  } catch (_) { /* 检测失败保持原样 */ }
});

// ---------------- 工作空间绑定（可查看 / 切换 / 解除） ----------------
async function refreshWsStatusLine(pid) {
  const el = $("f-proj-ws-status");
  try {
    const info = await invoke("vcs_info", { proj: pid });
    wsStatusRender(el, info);
  } catch (e) {
    el.textContent = `状态获取失败: ${e}`;
  }
}

function wsStatusRender(el, info) {
  if (!info.workdir) {
    el.textContent = "未绑定（绑定后可用「提交历史 / 待提交变更」）";
    el.className = "ws-status off";
    return;
  }
  const vcs = info.vcs ? `检测到 ${info.vcs.toUpperCase()}` : "未检测到 Git/SVN 仓库";
  el.textContent = `已绑定: ${info.workdir}（${vcs}）`;
  el.className = "ws-status " + (info.vcs ? "on" : "warn");
}

$("btn-ws-bind").addEventListener("click", async () => {
  if (!projEditId) return;
  const dir = $("f-proj-workdir").value.trim();
  if (!dir) { toast("请先填写工作目录路径", true); return; }
  try {
    const info = await invoke("bind_workspace", { proj: projEditId, path: dir });
    wsStatusRender($("f-proj-ws-status"), info);
    toast(
      info.vcs
        ? `工作空间已绑定（${info.vcs.toUpperCase()}）`
        : "工作空间已绑定，但目录未检测到 Git/SVN 仓库",
      !info.vcs,
    );
    await refresh();
  } catch (e) {
    toast(String(e), true);
  }
});

$("btn-ws-unbind").addEventListener("click", () => {
  if (!projEditId) return;
  confirmBox(`解除项目 "${projEditId}" 的工作空间绑定？`, async () => {
    const info = await invoke("unbind_workspace", { proj: projEditId });
    $("f-proj-workdir").value = "";
    wsStatusRender($("f-proj-ws-status"), info);
    toast("已解除工作空间绑定", false);
    await refresh();
  });
});

// ---------------- 提交历史 / 待提交变更（Git/SVN 行为一致） ----------------
function fmtDate(iso) {
  // git: 2026-10-19T14:50:00+08:00 / svn: 2026-10-18T03:15:22.000000Z → 2026-10-19 14:50
  return (iso || "").replace("T", " ").slice(0, 16);
}

function vcsBadgeRender(el, vcs) {
  el.hidden = !vcs;
  el.textContent = vcs ? vcs.toUpperCase() : "";
}

function chgActCls(action) {
  const map = { M: "m", A: "a", D: "d", R: "r", C: "c", "!": "x", "~": "x", X: "x" };
  return "act-" + (map[action] || "u"); // ? 及未知 → u（未纳管/其他）
}

let vcsLogPid = null;
async function loadVcsLog(pid) {
  const body = $("vcslog-body");
  body.innerHTML = '<div class="empty-hint">加载中…</div>';
  try {
    const info = await invoke("vcs_info", { proj: pid });
    vcsBadgeRender($("vcslog-vcs"), info.vcs);
    const commits = await invoke("vcs_log", { proj: pid, limit: 30 });
    if (!commits.length) {
      body.innerHTML = '<div class="empty-hint">仓库还没有提交记录</div>';
      return;
    }
    body.innerHTML = "";
    for (const c of commits) body.appendChild(buildCommitItem(c));
  } catch (e) {
    body.innerHTML = "";
    const err = document.createElement("div");
    err.className = "empty-hint vcs-err";
    err.textContent = String(e);
    body.appendChild(err);
  }
}

function openVcsLogFlow(pid) {
  vcsLogPid = pid;
  $("vcslog-title").textContent = `提交历史 — ${pid}`;
  openModal("modal-vcslog");
  loadVcsLog(pid);
}
$("btn-vcslog-refresh").addEventListener("click", () => vcsLogPid && loadVcsLog(vcsLogPid));

let vcsStatusPid = null;
async function loadVcsStatus(pid) {
  const body = $("vcsstatus-body");
  body.innerHTML = '<div class="empty-hint">加载中…</div>';
  try {
    const info = await invoke("vcs_info", { proj: pid });
    vcsBadgeRender($("vcsstatus-vcs"), info.vcs);
    const changes = await invoke("vcs_status", { proj: pid });
    body.innerHTML = "";
    if (!changes.length) {
      const ok = document.createElement("div");
      ok.className = "empty-hint";
      ok.textContent = "没有待提交的变更（工作区干净）";
      body.appendChild(ok);
      return;
    }
    for (const f of changes) {
      const row = document.createElement("div");
      row.className = "commit-file";
      row.innerHTML = `<span class="chg-act ${chgActCls(f.action)}"></span><span class="chg-path"></span>`;
      row.querySelector(".chg-act").textContent = f.action;
      row.querySelector(".chg-path").textContent = f.path;
      body.appendChild(row);
    }
  } catch (e) {
    body.innerHTML = "";
    const err = document.createElement("div");
    err.className = "empty-hint vcs-err";
    err.textContent = String(e);
    body.appendChild(err);
  }
}

function openVcsStatusFlow(pid) {
  vcsStatusPid = pid;
  $("vcsstatus-title").textContent = `待提交变更 — ${pid}`;
  openModal("modal-vcsstatus");
  loadVcsStatus(pid);
}
$("btn-vcsstatus-refresh").addEventListener("click", () => vcsStatusPid && loadVcsStatus(vcsStatusPid));

$("btn-add-project").addEventListener("click", () => openProjectModal(null));
$("btn-proj-save").addEventListener("click", async () => {
  const name = $("f-proj-name").value;
  const remark = $("f-proj-remark").value;
  const wd = $("f-proj-workdir").value.trim();
  try {
    if (projEditId) {
      const newId = $("f-proj-id").value.trim();
      const renamed = !!newId && newId !== projEditId;
      await invoke("edit_project", { id: projEditId, newId: renamed ? newId : null, name, remark });
      toast(renamed ? `项目 "${projEditId}" 已改名为 "${newId}"` : `项目 "${projEditId}" 已更新`, false);
    } else {
      const id = $("f-proj-id").value;
      const info = await invoke("add_project", { id, name, remark, workdir: wd || null });
      toast(
        wd
          ? `项目 "${id.trim()}" 已添加，工作空间已绑定${info.vcs ? `（${info.vcs.toUpperCase()}）` : "（未检测到 Git/SVN）"}`
          : `项目 "${id.trim()}" 已添加`,
        false,
      );
    }
    closeModal("modal-project");
    await refresh();
  } catch (e) {
    toast(String(e), true); // 失败弹窗保持打开，便于修正（如目录不存在）
  }
});

// ---------------- 服务弹窗 ----------------
// ---------- 行式编辑器（环境变量 / classpath 通用骨架） ----------
function kvRow(removeTip) {
  const row = document.createElement("div");
  row.className = "kv-row"; // 样式网格与保存逻辑都按 .kv-row 选择器查找
  const x = document.createElement("button");
  x.type = "button";
  x.className = "kv-x";
  x.textContent = "×";
  x.title = removeTip;
  x.onclick = () => {
    // ★ 先从父容器派发再 remove：从已 detached 的 row 上派发不会气泡，
    // onchange（折叠刷新 / env 行重新接线）根本收不到；必须 remove 之后再
    // 让订阅方刷新，否则拿到的还是删除前的计数
    const box = row.parentElement;
    row.remove();
    if (box) box.dispatchEvent(new Event("change", { bubbles: true }));
  };
  return [row, x];
}

function addEnvRow(box, k = "", v = "") {
  const [row, x] = kvRow("删除此变量");
  const ik = document.createElement("input");
  ik.placeholder = "变量名，如 JAVA_HOME";
  ik.value = k;
  const iv = document.createElement("input");
  iv.placeholder = "值（可为空）";
  iv.value = v;
  row.append(ik, iv, x);
  box.appendChild(row);
  if (!k) ik.focus();
}

function addCpRow(box, p = "") {
  const [row, x] = kvRow("删除此条目");
  row.classList.add("cp");
  const ip = document.createElement("input");
  ip.placeholder = "jar 包或 classes 目录路径，如 D:/x/target/app.jar";
  ip.value = p;
  ip.oninput = applyCp2Filter; // 筛选态下编辑值 ⇒ 可见性即时更新
  row.append(ip, x);
  box.appendChild(row);
  if (!p) ip.focus();
  return ip;
}

// classpath 行数多时折叠展示：> CP_FOLD_AT 条只显示前 CP_FOLD_KEEP 条，尾部一栏切换
const CP_FOLD_AT = 6;
const CP_FOLD_KEEP = 4;
function refreshCpCollapse(cpBox, expand = false) {
  // ★ 必须显式写 "1"/""：只设不清会让展开态点「收起」时标记残留，
  // 行不折叠、按钮文本不回落——收起永远不生效（死结）
  cpBox.dataset.expanded = expand ? "1" : "";
  const rows = [...cpBox.querySelectorAll(".kv-row")];
  const more = cpBox.querySelector(".kv-more");
  if (rows.length <= CP_FOLD_AT) {
    if (more) more.remove();
    for (const r of rows) r.classList.remove("kv-folded");
    return;
  }
  const expanded = cpBox.dataset.expanded === "1";
  rows.forEach((r, i) => r.classList.toggle("kv-folded", !expanded && i >= CP_FOLD_KEEP));
  let moreBtn = cpBox.querySelector(".kv-more");
  if (!moreBtn) {
    moreBtn = document.createElement("button");
    moreBtn.type = "button";
    moreBtn.className = "kv-more";
    cpBox.appendChild(moreBtn);
    moreBtn.onclick = () => refreshCpCollapse(cpBox, cpBox.dataset.expanded !== "1");
  }
  const hidden = rows.filter((r) => r.classList.contains("kv-folded")).length;
  moreBtn.textContent = expanded ? "收起" : `… 还有 ${hidden} 条，点击展开`;
}

// 模糊匹配：关键字的每个字符按顺序出现在目标串中（子序列），
// 如 "cl3" 命中 commons-lang3.jar、"l4j" 命中 log4j.jar——输错/省略也能定位
function fuzzyHit(text, kw) {
  if (!kw) return true;
  let i = 0;
  for (const ch of text) {
    if (ch === kw[i]) i++;
    if (i >= kw.length) return true;
  }
  return false;
}

// 二级窗口条目快速筛选：关键字实时过滤（模糊匹配整条路径，大小写不敏感）。
// 筛选期间无视折叠——匹配行全部可见、.kv-more 计数条临时隐藏；清空关键字后
// 折叠态自然恢复（只切 class，不破坏 DOM 上的折叠状态）
function applyCp2Filter() {
  const ed = $("cp2-editor");
  const kw = ($("cp2-filter").value || "").trim().toLowerCase();
  ed.classList.toggle("filtering", !!kw);
  let shown = 0;
  for (const r of ed.querySelectorAll(".kv-row")) {
    const v = (r.querySelector("input").value || "").toLowerCase();
    const hit = !kw || fuzzyHit(v, kw);
    r.classList.toggle("cp2-filtered", !hit);
    if (hit) shown++;
  }
  $("cp2-filter-empty").classList.toggle("hidden", !(kw && shown === 0));
}

// ---------- classpath 二级窗口（由 CLASSPATH 环境变量值单元格点击唤起） ----------
// 单一来源：环境变量 CLASSPATH 的值即条目列表（分号分隔）。点击该值单元格
// 弹出二级窗口，窗口内是行式条目列表，可手动添加、自动扫描（选择面板），
// 确定后写回环境变量值。旧版独立 Classpath 区块/摘要框已移除。
function wireCpTrigger(envBox) {
  // CLASSPATH 行的值单元格设为只读+可点击（点击唤起二级窗口）
  for (const r of envBox.querySelectorAll(".kv-row")) {
    const [ik, iv] = r.querySelectorAll("input");
    if (ik && ik.value.trim().toUpperCase() === "CLASSPATH" && iv && !iv.readOnly) {
      iv.readOnly = true;
      iv.classList.add("cp-env-value");
      iv.title = "点击管理 Classpath 条目";
      iv.onclick = openCpModal;
    }
  }
}
function openCpModal() {
  const ed = $("cp2-editor");
  ed.innerHTML = "";
  ed.dataset.expanded = ""; // 每次打开默认折叠（残留展开标记先清掉）
  // 初始列表 = 环境变量 CLASSPATH 现值（打开服务弹窗时已把旧 classpath 条目迁移进来）
  for (const v of envCpVals()) addCpRow(ed, v);
  // × 删除行后派发 change ⇒ 折叠计数/「还有 N 条」按钮即时刷新；筛选框同步重放
  ed.onchange = () => { refreshCpCollapse(ed); applyCp2Filter(); };
  // 快速筛选：每次打开清空关键字，输入即时过滤
  const f = $("cp2-filter");
  f.value = "";
  f.oninput = applyCp2Filter;
  applyCp2Filter();
  refreshCpCollapse(ed);
  const pick = $("cp2-pick");
  pick.innerHTML = "";
  pick.classList.add("hidden");
  openModal("modal-cp");
}

// ---------- classpath 扫描选择面板 ----------
// 与条目列表双向同步的勾选视图：打开时解析编辑器内现有条目（归一化：反斜杠→
// 正斜杠、相对按工作目录补全、忽略大小写），匹配上的自动勾选；勾选可自由增删，
// 应用时勾选结果写回条目列表，扫描范围外的既有条目原样保留。三列网格
// （文件名/大小/修改时间）对齐；顶部关键字实时筛选。
// 环境变量 CLASSPATH 行读写（单一来源的存取口：二级窗口开/关都经它）
function envCpInput() {
  for (const r of $("env-editor").querySelectorAll(".kv-row")) {
    const [ik, iv] = r.querySelectorAll("input");
    if (ik && ik.value.trim().toUpperCase() === "CLASSPATH") return iv;
  }
  return null;
}
function envCpVals() {
  return (envCpInput()?.value || "").split(";").map((s) => s.trim()).filter(Boolean);
}
function fmtSize(n) {
  if (n == null) return "—";
  if (n < 1024) return `${n} B`;
  if (n < 1048576) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1048576).toFixed(1)} MB`;
}
function fmtMtime(sec) {
  if (sec == null) return "—";
  const d = new Date(sec * 1000);
  const p2 = (x) => String(x).padStart(2, "0");
  const md = `${p2(d.getMonth() + 1)}-${p2(d.getDate())}`;
  const hm = `${p2(d.getHours())}:${p2(d.getMinutes())}`;
  return d.getFullYear() === new Date().getFullYear() ? `${md} ${hm}` : `${d.getFullYear()}-${md}`;
}
function showCpPicker(list, editorEl, pickEl) {
  const panel = pickEl;
  const wd = $("f-svc-workdir").value.trim().replace(/\\/g, "/").replace(/\/+$/, "");
  // 路径归一化：反斜杠→正斜杠、去首尾引号、去尾斜杠、去空格。
  // ★ 必须先归一化再判盘符：原始写法 "D:\x\a.jar" 过不了 /^[A-Za-z]:\// 正则
  // （正则只认正斜杠），会被误判成相对路径拼出垃圾键——匹配全落空的根因。
  const norm = (s) => s.trim().replace(/\\/g, "/").replace(/^["']+|["']+$/g, "").replace(/\/+$/, "");
  const abs = (p) => {
    const q = norm(p);
    return !wd || /^[a-zA-Z]:\//.test(q) || q.startsWith("/") ? q : `${wd}/${q}`;
  };
  const key = (p) => abs(p).toLowerCase(); // Windows 路径不区分大小写
  // 解析当前 CLASSPATH：匹配上的条目自动勾选（可取消=移除），未匹配的（手写通配、
  // 工作目录外路径等）不进列表，应用时原样保留。
  // 唯一实况来源 = 传入的条目编辑器（二级窗口 cp2-editor，其初值即 env CLASSPATH）；
  // 不能再叠加 envCpVals()：用户在窗口里删掉的行会被扫描自动勾选复活
  const cpList = [...editorEl.querySelectorAll("input")].map((i) => i.value).filter((v) => norm(v)).map(key);
  const cpKeys = new Set(cpList);
  panel.innerHTML = "";
  panel.classList.remove("hidden");

  // 顶部关键字筛选：实时过滤条目（匹配完整路径+相对路径，大小写不敏感），组内全隐藏则整组隐藏
  const bar = document.createElement("div");
  bar.className = "cp-pick-bar";
  const filter = document.createElement("input");
  filter.placeholder = "关键字筛选，如 boot、lib、classes；留空显示全部";
  bar.append(filter);
  panel.append(bar);

  // 按目录分组（保持扫描顺序 = 后端字典序）
  const groups = new Map();
  for (const e of list) {
    const p = e.path;
    const i = p.lastIndexOf("/");
    const dir = i > 0 ? p.slice(0, i) : p;
    if (!groups.has(dir)) groups.set(dir, []);
    groups.get(dir).push(e);
  }

  const rel = (p) => (wd && p.startsWith(wd + "/") ? p.slice(wd.length + 1) : p);
  // 多候选键 + 段边界后缀兜底：一个条目可能以绝对/相对/尾斜杠等形态存在于
  // CLASSPATH，也可能因工作目录本身是相对路径导致扫描返回相对路径——
  // 精确键命中任一候选，或任一候选互为路径后缀（段边界）都算已配置
  const cand = (p) => [...new Set([key(p), norm(p).toLowerCase(), (rel(p) || "").toLowerCase()])];
  const hit = (a, b) => a.endsWith("/" + b) || b.endsWith("/" + a);
  const inCp = (e) => {
    const ks = cand(e.path);
    return ks.some((k) => cpKeys.has(k)) || cpList.some((k) => ks.some((x) => hit(k, x)));
  };
  const th = (t) => Object.assign(document.createElement("span"), { textContent: t });
  const frag = document.createDocumentFragment(); // 分组先入片段，便于 meta 行插到组之前
  for (const [dir, entries] of groups) {
    const box = document.createElement("div");
    box.className = "cp-group";
    // 组头：目录名 + 条数徽标（无勾选框，首列占位与条目勾选框对齐）
    const head = document.createElement("div");
    head.className = "cp-item cp-group-head";
    const dirCode = document.createElement("code");
    dirCode.className = "cp-name";
    dirCode.textContent = rel(dir);
    dirCode.title = dir;
    const badge = document.createElement("span");
    badge.className = "cp-badge";
    badge.textContent = `${entries.length} 条`;
    head.append(th(""), dirCode, badge);
    box.append(head);

    const items = document.createElement("div");
    items.className = "cp-items";
    // 列头行（与条目行同一网格模板，保证三列严格对齐）
    const thead = document.createElement("div");
    thead.className = "cp-item cp-item-head";
    thead.append(th(""), th("文件名"), Object.assign(th("大小"), { className: "cp-num" }), Object.assign(th("修改时间"), { className: "cp-num" }));
    items.append(thead);
    for (const e of entries) {
      const lab = document.createElement("label");
      lab.className = "cp-item";
      lab.dataset.key = `${e.path} ${rel(e.path)}`.toLowerCase(); // 筛选匹配全文
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.value = e.path;
      // 同步语义：已在 CLASSPATH 中（归一化比对）⇒ 自动勾选，可手动取消=移除；
      // 不在 ⇒ 不勾选，勾上=加入。全程可交互，无禁用项。
      cb.checked = inCp(e);
      const code = document.createElement("code");
      code.className = "cp-name";
      code.textContent = rel(e.path);
      code.title = e.path;
      const size = Object.assign(document.createElement("span"), { textContent: fmtSize(e.size) });
      size.className = "cp-num";
      const mtime = Object.assign(document.createElement("span"), { textContent: fmtMtime(e.mtime) });
      mtime.className = "cp-num";
      lab.append(cb, code, size, mtime);
      items.append(lab);
    }
    box.append(items);
    frag.append(box);
  }

  // 诊断行：CLASSPATH 现有多少条、其中多少条匹配到本次扫描结果
  // （匹配数为 0 而列表非空时，大概率是工作目录或路径写法问题，一眼可查）
  const meta = document.createElement("div");
  meta.className = "cp-meta";
  const matchedN = list.filter(inCp).length;
  meta.textContent = `CLASSPATH 现有 ${cpList.length} 条 · 匹配扫描结果 ${matchedN} 条`;
  panel.append(meta, frag);

  // 关键字筛选
  const applyFilter = () => {
    const kw = filter.value.trim().toLowerCase();
    for (const box of panel.querySelectorAll(".cp-group")) {
      let shown = 0;
      // ★ 必须排除 .cp-group-head：组头无 dataset.key，混进来会
      // undefined.includes(kw) 抛异常，整个筛选静默失效
      for (const lab of box.querySelectorAll(".cp-item:not(.cp-item-head):not(.cp-group-head)")) {
        // 面板筛选保持精确子串：模糊过宽会让「全选 classes/jar（先筛后选）」误勾
        const hit = !kw || lab.dataset.key.includes(kw);
        lab.classList.toggle("cp-filtered", !hit);
        if (hit) shown++;
      }
      box.classList.toggle("hidden", shown === 0); // 组内无匹配整组隐藏
    }
  };
  filter.addEventListener("input", applyFilter);

  const foot = document.createElement("div");
  foot.className = "cp-pick-foot";
  const count = document.createElement("span");
  count.className = "cp-count";
  const recount = () => {
    count.textContent = `已选 ${panel.querySelectorAll(".cp-items input:checked").length} 条`;
  };
  panel.addEventListener("change", recount);
  recount();
  // 当前筛选可见的条目（先筛后选：关键字过滤后只操作可见项）
  const visibleItems = () => [...panel.querySelectorAll(".cp-item:not(.cp-item-head):not(.cp-group-head)")]
    .filter((lab) => !lab.classList.contains("cp-filtered"));
  const selAll = document.createElement("button");
  selAll.type = "button";
  selAll.className = "btn btn-ghost btn-sm";
  selAll.textContent = "全选";
  selAll.onclick = () => {
    for (const lab of visibleItems()) lab.querySelector("input").checked = true;
    recount();
  };
  // 分类全选：只勾 classes 输出目录 / 只勾 *.jar（可见项内，互不影响另一类）
  const selBy = (text, re) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "btn btn-ghost btn-sm";
    b.textContent = text;
    b.onclick = () => {
      for (const lab of visibleItems()) {
        if (re.test(lab.querySelector("input").value)) lab.querySelector("input").checked = true;
      }
      recount();
    };
    return b;
  };
  const selClasses = selBy("全选 classes", /(^|\/)classes(\/|$)/i);
  const selJar = selBy("全选 jar", /\.jar$/i);
  const clearAll = document.createElement("button");
  clearAll.type = "button";
  clearAll.className = "btn btn-ghost btn-sm";
  clearAll.textContent = "清空";
  clearAll.onclick = () => {
    for (const cb of panel.querySelectorAll(".cp-items input")) cb.checked = false;
    recount();
  };
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.className = "btn btn-ghost btn-sm";
  cancel.textContent = "取消";
  cancel.onclick = () => { panel.innerHTML = ""; panel.classList.add("hidden"); };
  const apply = document.createElement("button");
  apply.type = "button";
  apply.className = "btn btn-primary btn-sm";
  apply.textContent = "应用到列表";
  apply.onclick = () => {
    // 只收集用户勾选的条目
    const vals = [...panel.querySelectorAll(".cp-items input:checked")].map((cb) => norm(cb.value));
    // 与勾选判定同口径（含后缀兜底）：被扫描列表覆盖的条目由勾选结果说话，
    // 未被覆盖的（手写通配、工作目录外路径）原样保留，不丢配置
    const covered = (p) => list.some((e) => cand(e.path).some((x) => x === key(p) || hit(key(p), x)));
    const curRows = [...editorEl.querySelectorAll("input")].map((i) => norm(i.value)).filter(Boolean);
    // 只信编辑器实况：二级窗口初始列表本就由 env CLASSPATH 填充，若再合并
    // 一份 env 现值，用户刚在窗口里删掉的行会被又加回来（撤销删除）
    const keptRows = curRows.filter((p) => !covered(p)); // 扫描范围外的既有条目原样保留
    // 合并去重（按归一化键保序）
    const seen = new Set();
    const final = [];
    for (const v of [...keptRows, ...vals]) {
      const k = key(v);
      if (seen.has(k)) continue;
      seen.add(k);
      final.push(v);
    }
    const cpBox = editorEl;
    cpBox.innerHTML = "";
    for (const v of final) addCpRow(cpBox, v);
    refreshCpCollapse(cpBox);
    applyCp2Filter(); // 应用后按当前关键字重放（新行可能不匹配）
    const valKeys = new Set(vals.map(key));
    const added = vals.filter((v) => !cpKeys.has(key(v))).length;
    const removed = [...cpKeys].filter((k) => !valKeys.has(k)).length;
    // 只写二级窗口内的条目列表；环境变量 CLASSPATH 的回写统一由「确定」按钮完成
    //（单一来源，避免双写翻倍）
    toast(`已应用到列表：共 ${final.length} 条（新增 ${added}、移除 ${removed}）`, false);
    cancel.onclick(); // 复用取消逻辑收起面板
  };
  foot.append(count, selAll, selClasses, selJar, clearAll, cancel, apply);
  panel.append(foot);
}

function fillProjSelect(selectedProj) {
  const sel = $("f-svc-proj");
  sel.innerHTML = "";
  const ids = state.projects.map((p) => p.id);
  if (ids.length === 0) ids.push(selectedProj || "");
  for (const pid of ids) {
    const opt = document.createElement("option");
    opt.value = pid;
    opt.textContent = pid;
    sel.appendChild(opt);
  }
  sel.value = ids.includes(selectedProj) ? selectedProj : ids[0];
}

function openServiceModal(row, editing) {
  const orig = editing ? row.id : null;
  $("svc-modal-title").textContent = editing ? "编辑服务" : "添加服务";
  fillProjSelect(editing ? row.proj_id : state.selected?.split("/")[0]);
  $("f-svc-id").value = editing ? row.id : "";
  $("f-svc-id").disabled = editing;
  $("f-svc-name").value = editing ? row.name : "";
  $("f-svc-command").value = editing ? row.command : "";
  $("f-svc-build").value = editing && row.build_command ? row.build_command : "";
  $("f-svc-build-to").value = editing && row.build_timeout_secs != null ? row.build_timeout_secs : "";
  $("f-svc-workdir").value = editing ? row.workdir : "";
  const envBox = $("env-editor");
  envBox.innerHTML = "";
  if (editing) for (const [k, v] of Object.entries(row.env || {})) addEnvRow(envBox, k, v);
  // 存量迁移：独立 classpath 字段已废弃，单一来源 = 环境变量 CLASSPATH。
  // 旧数据（env 无 CLASSPATH 行但 classpath 非空）打开时合并成一条变量，
  // 保存即完成迁移（store 侧 classpath 置空，java 经 env 读取）
  const hasCpEnv = Object.keys(row.env || {}).some((k) => k.trim().toUpperCase() === "CLASSPATH");
  if (editing && !hasCpEnv && (row.classpath || []).length > 0) {
    addEnvRow(envBox, "CLASSPATH", row.classpath.join(";"));
  }
  // CLASSPATH 值单元格只读化，点击唤起二级窗口；增删环境变量行后重新接线
  envBox.onchange = () => wireCpTrigger(envBox);
  wireCpTrigger(envBox);
  $("f-svc-port").value = editing && row.port != null ? row.port : "";
  $("f-svc-deps").value = editing && row.depends_on ? row.depends_on.join(",") : "";
  $("f-svc-order").value = editing && row.order ? row.order : "";
  $("f-svc-wait").value = editing && row.wait_secs != null ? row.wait_secs : "";
  $("btn-svc-save").onclick = async () => {
    const env = {};
    for (const r of $("env-editor").querySelectorAll(".kv-row")) {
      const [ik, iv] = r.querySelectorAll("input");
      const k = ik.value.trim();
      if (!k) { toast("环境变量名不能为空", true); return; }
      if (k in env) { toast(`环境变量 "${k}" 重复，请合并或删除`, true); return; }
      env[k] = iv.value;
    }
    // classpath 单一来源 = 环境变量 CLASSPATH（Rust 侧 env 已全量注入子进程），
    // 旧独立字段恒传空数组：保存即清空，完成向 env 单一来源的迁移
    const classpath = [];
    const num = (el, what) => {
      const v = $(el).value.trim();
      if (!v) return { ok: true, val: null };
      const n = Number(v);
      const min = what === "port" || what === "wait" || what === "bto" ? 1 : -2147483648;
      const max = what === "port" ? 65535 : what === "wait" ? 600 : what === "bto" ? 86400 : 2147483647;
      if (!Number.isInteger(n) || n < min || n > max) {
        return { ok: false, msg: `${what === "bto" ? "构建超时" : what} 应为有效整数（端口 1~65535，等待 1~600，构建超时 1~86400），收到 "${v}"` };
      }
      return { ok: true, val: n };
    };
    const p = num("f-svc-port", "port");
    if (!p.ok) { toast(p.msg, true); return; }
    const o = num("f-svc-order", "order");
    if (!o.ok) { toast(o.msg, true); return; }
    const w = num("f-svc-wait", "wait");
    if (!w.ok) { toast(w.msg, true); return; }
    if (w.val != null && p.val == null) { toast("「就绪等待」仅在配置了「就绪端口」时生效", true); return; }
    const bt = num("f-svc-build-to", "bto");
    if (!bt.ok) { toast(bt.msg, true); return; }
    if (bt.val != null && !$("f-svc-build").value.trim()) { toast("「构建超时」仅在配置了「启动前构建」时生效", true); return; }
    try {
      await invoke("save_service", {
        proj: $("f-svc-proj").value,
        id: $("f-svc-id").value,
        name: $("f-svc-name").value,
        command: $("f-svc-command").value,
        buildCommand: $("f-svc-build").value,
        buildTo: bt.val,
        workdir: $("f-svc-workdir").value,
        env,
        classpath,
        orig: orig,
        port: p.val,
        deps: $("f-svc-deps").value.trim(),
        order: o.val,
        wait: w.val,
      });
      closeModal("modal-service");
      toast("服务已保存", false);
      await refresh();
    } catch (e) {
      toast(String(e), true);
    }
  };
  $("btn-env-add").onclick = () => addEnvRow($("env-editor"));
  // 二级窗口（modal-cp）：条目列表的手动添加 / 自动扫描 / 确定写回
  $("btn-cp2-add").onclick = () => {
    addCpRow($("cp2-editor"));
    refreshCpCollapse($("cp2-editor"), true); // 手动添加时展开，避免新行被折叠藏住
    applyCp2Filter(); // 新行若不匹配当前关键字，即时隐藏
  };
  $("btn-cp2-scan").onclick = async () => {
    const wd = $("f-svc-workdir").value.trim();
    if (!wd) { toast("请先填写工作目录，再执行自动扫描", true); return; }
    try {
      const list = await invoke("scan_classpath", { workdir: wd });
      if (list.length === 0) { toast("未扫描到 jar 或 classes 目录（检查工作目录是否正确）", true); return; }
      showCpPicker(list, $("cp2-editor"), $("cp2-pick"));
    } catch (e) {
      toast(String(e), true);
    }
  };
  $("btn-cp2-ok").onclick = () => {
    // 二级窗口实况 → 写回环境变量 CLASSPATH（单一来源；窗口由值单元格唤起，
    // 必有该行，addEnvRow 兜底仅防异常路径）
    const vals = [...$("cp2-editor").querySelectorAll("input")].map((i) => i.value.trim()).filter(Boolean);
    const iv = envCpInput();
    if (iv) {
      iv.value = vals.join(";");
    } else {
      addEnvRow($("env-editor"), "CLASSPATH", vals.join(";"));
      wireCpTrigger($("env-editor"));
    }
    closeModal("modal-cp");
  };
  openModal("modal-service");
  if (!editing) $("f-svc-id").focus();
}

$("btn-add-service").addEventListener("click", () => {
  if (state.projects.length === 0) {
    toast("请先添加项目", true);
    return;
  }
  openServiceModal(null, false);
});

// ---------------- 启动 ----------------
async function init() {
  try {
    state.settings = await invoke("get_settings");
  } catch (_) {
    state.settings = { auto_start: false, notify: true, close_to_tray: true, theme: "dark" };
  }
  applyTheme(state.settings.theme);
  applyLogFont(state.settings.log_font_size); // 日志字号（settings.json，缺省 13px）
  await refresh();
  // 侧栏左下角版本号（后端返回，与 Cargo.toml 同源）
  invoke("app_version")
    .then((v) => {
      $("ver-text").textContent = `ServicePilot v${v}`;
      $("upd-cur").textContent = `v${v}`;
    })
    .catch(() => {});
  // 默认打开首页标签页：有项目则打开第一个项目的首页，否则回退到第一个服务页
  if (state.projects.length > 0) {
    openProjectTab(state.projects[0].id);
  } else if (state.rows.length > 0) {
    openServiceTab(`${state.rows[0].proj_id}/${state.rows[0].id}`);
  }
  setInterval(refresh, 1200);
  setInterval(pollLog, 500);
  setupWebViewWatchdog();
  // 启动静默检查更新：已暂存 → 恢复左下角提醒条；发现新版本 → 挂红点并自动后台预下载，
  // 就绪后左下角提示重启替换（失败静默，红点保留可经版本号手动重试）
  invoke("update_staged")
    .then((v) => { if (v) showReadyBar(v); })
    .catch(() => {});
  invoke("check_update")
    .then((u) => {
      latestUpdate = u;
      setUpdDot(u.has_update);
      if (u.has_update) {
        toast(`发现新版本 v${u.latest}，正在自动下载…`, false);
        startBgPrepare();
      }
    })
    .catch(() => {});
}

// ---------------- WebView2 挂死自愈 ----------------
// 页面可见时定时向 Rust 侧发心跳；窗口可见但心跳长时间缺失 ⇒ 后端判定渲染进程挂死
// 并自动重载主视图（详见 src-tauri/src/webview_watchdog.rs）。隐藏/最小化时渲染器
// 被 WebView2 挂起、心跳停止是预期行为，因此仅以 document.visibilityState 为准发送。
function setupWebViewWatchdog() {
  setInterval(() => {
    if (document.visibilityState === "visible") {
      invoke("ui_heartbeat").catch(() => {});
    }
  }, 3000);
  // 从托盘/最小化回到前台时立即刷一轮数据：既消除恢复瞬间的陈旧内容，
  // 也让心跳第一时间恢复（缩短看门狗观察窗口）
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") {
      refresh();
      pollLog();
    }
  });
}
init();
