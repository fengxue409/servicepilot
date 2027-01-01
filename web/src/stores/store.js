/* 全局状态层：项目/服务数据、标签页注册、动作、设置、更新、日志轮询。
   页面组件持有各自详细状态，本文件只管「数据流 + 标签页生命周期」。 */
import { reactive, shallowRef, triggerRef, markRaw } from "vue";
import { Message } from "@arco-design/web-vue";
import { invoke } from "../lib/ipc.js";
import { createLogBuffer, appendLogLines, clearLogView } from "../lib/logbuffer.js";
import { isStartCmd } from "../lib/format.js";
// 展示辅助统一从 store 转出口（组件侧单一 import 来源）
export { stateText, stateClsOf, rowPhase, isStartCmd } from "../lib/format.js";

// ---------------- 可响应日志缓冲 ----------------
// markRaw：缓冲存进 reactive 标签页（tab.log / tab.svcLogs）时保持裸对象，
// 否则 reactive 代理会把 buf.ref（shallowRef）自动解包成裸数组，LogView 读 ref.value 直接崩
export function makeLogBuf(maxNodes = 4000) {
  const buf = markRaw(createLogBuffer(maxNodes));
  buf.ref = shallowRef(buf.lines); // mutation 后 triggerRef(buf.ref) 触发渲染
  return buf;
}
export function commitLog(buf) {
  triggerRef(buf.ref);
}

// ---------------- 主状态 ----------------
export const store = reactive({
  projects: [],
  rows: [],
  settings: null,
  version: "",

  // 标签页注册：{id, kind:"service"|"project"|"term"|"proxy", key?, pid?, sid?}
  tabs: [],
  activeTabId: null,
  // 活动标签镜像（侧栏高亮 / 快捷键消费）
  view: "service",
  selected: null,
  projectHome: null,

  actionLock: false,
  busy: null, // {cmd,key,label}
  projLock: new Set(),
  projBusyAct: new Map(), // pid -> "start"|"stop"

  // 升级
  latestUpdate: null,
  upgradeBusy: false,
  upgradeError: null,
  upgradeProgress: null, // update_progress 快照（下载/解压中左下角展示）
  stagedVer: null,
  upgradeDeferred: false, // 用户取消立即重启，暂存版本改为下次启动生效
  bgPoll: null,

  // 崩溃/状态迁移去重
  seenCrashes: null,
  prevStates: new Map(),
});

// ---------------- 弹窗注册（全局单例 Modal 的状态） ----------------
export const modals = reactive({
  project: { visible: false, editing: null }, // editing: proj 对象 | null
  service: { visible: false, editing: null },
  cp: { visible: false }, // classpath 二级窗口（由 ServiceModal 内部管理数据，仅控制显隐）
  confirm: { visible: false, text: "", cb: null },
  upgrade: { visible: false },
  vcslog: { visible: false, pid: null },
  vcsstatus: { visible: false, pid: null },
  vcsdiff: { visible: false, pid: null, rev: null, path: "", action: "" },
  patchimport: { visible: false, pid: null },
  settings: { visible: false, enlarged: false },
  ignore: { visible: false, proj: null, file: "", content: "" },
});

export function toast(text, isErr) {
  if (text == null || text === "") return;
  const t = String(text);
  isErr ? Message.error({ content: t, duration: 3800 }) : Message.info({ content: t, duration: 3800 });
}

export function confirmBox(text, cb) {
  modals.confirm.text = text;
  modals.confirm.cb = cb;
  modals.confirm.visible = true;
}

// ---------------- 主题 / 日志字号 ----------------
export function applyTheme(theme) {
  const t = theme === "light" ? "light" : "dark";
  document.documentElement.dataset.theme = t;
  document.body.setAttribute("arco-theme", t === "light" ? "light" : "dark");
  try { localStorage.setItem("sp-theme", t); } catch (_) {}
}

// ---------------- 视觉效果（环境光背景 + 毛玻璃） ----------------
// 纯前端渲染偏好，不落后端 settings：auto = 跟随系统"减少透明度"偏好与内核支持情况
export function effectsMode() {
  try { return localStorage.getItem("sp-effects") || "auto"; } catch (_) { return "auto"; }
}
export function resolveEffects() {
  const pref = effectsMode();
  let on = pref === "on";
  if (pref === "auto") {
    const reduce = window.matchMedia?.("(prefers-reduced-transparency: reduce)").matches;
    const ok = CSS.supports?.("backdrop-filter", "blur(1px)") || CSS.supports?.("-webkit-backdrop-filter", "blur(1px)");
    on = !reduce && !!ok;
  }
  document.documentElement.dataset.effects = on ? "on" : "off";
  return on;
}
export function applyEffects(mode) {
  try {
    if (mode === "on" || mode === "off") localStorage.setItem("sp-effects", mode);
    else localStorage.removeItem("sp-effects");
  } catch (_) {}
  resolveEffects();
}

const LOG_FONT_MIN = 10, LOG_FONT_MAX = 24, LOG_FONT_DEFAULT = 13;
export function clampLogFont(v) {
  v = Number(v);
  if (!Number.isFinite(v) || v < LOG_FONT_MIN || v > LOG_FONT_MAX) return LOG_FONT_DEFAULT;
  return Math.round(v);
}
export function applyLogFont(size) {
  const v = clampLogFont(size);
  document.documentElement.style.setProperty("--log-font", v + "px");
  return v;
}
export function adjustLogFont(delta) {
  const cur = clampLogFont(store.settings?.log_font_size);
  const next = Math.min(LOG_FONT_MAX, Math.max(LOG_FONT_MIN, cur + delta));
  if (next === cur) return;
  const applied = applyLogFont(next);
  saveSettings({ log_font_size: applied }).then((ok) => {
    if (!ok) applyLogFont(store.settings?.log_font_size);
  });
}

// ---------------- 设置 ----------------
export async function saveSettings(patch) {
  const merged = { ...store.settings, ...patch };
  try {
    store.settings = await invoke("set_settings", { new: merged });
    applyTheme(store.settings.theme);
    return true;
  } catch (e) {
    toast("保存设置失败: " + e, true);
    return false;
  }
}

// ---------------- 标签页 ----------------
export function tabById(id) {
  return store.tabs.find((t) => t.id === id) || null;
}
export function activeTab() {
  return tabById(store.activeTabId);
}

export function tabTitle(tab) {
  if (tab.kind === "service") {
    const r = store.rows.find((x) => `${x.proj_id}/${x.id}` === tab.key);
    return r ? (r.name ? `${r.name} (${r.id})` : r.id) : tab.key;
  }
  if (tab.kind === "project") {
    const p = store.projects.find((x) => x.id === tab.pid);
    return p ? `${p.name} (${tab.pid})` : tab.pid;
  }
  if (tab.kind === "term") return tab.title || "终端";
  if (tab.kind === "proxy") {
    const p = store.projects.find((x) => x.id === tab.pid);
    return `${p ? p.name : tab.pid} · 反向代理`;
  }
  return "终端";
}

export function activateTab(tab) {
  if (!tab || tab.id === store.activeTabId) return;
  store.activeTabId = tab.id;
  if (tab.kind === "service") {
    store.view = "service";
    store.selected = tab.key;
    store.projectHome = null;
  } else if (tab.kind === "project") {
    store.view = "project";
    store.selected = null;
    store.projectHome = tab.pid;
  } else if (tab.kind === "proxy") {
    store.view = "proxy";
    store.selected = null;
    store.projectHome = tab.pid;
  } else {
    store.view = "term";
    store.selected = null;
    store.projectHome = null;
    termTabActivated?.(tab);
  }
}

// App.vue 挂载后注入（终端标签激活 / 侧栏新建会话按钮）
export let termTabActivated = null;
export let newTermSession = null;
export function bindTermHooks({ onTabActivated, onNewSession }) {
  termTabActivated = onTabActivated;
  newTermSession = onNewSession;
}

export function openServiceTab(key) {
  const id = "svc:" + key;
  let t = tabById(id);
  if (!t) {
    t = reactive({ id, kind: "service", key, offset: 0, log: makeLogBuf(4000) });
    store.tabs.push(t);
    pollSvcFromTail(t);
  }
  activateTab(t);
}

export function openProjectTab(pid) {
  const id = "proj:" + pid;
  let t = tabById(id);
  if (!t) {
    t = reactive({
      id, kind: "project", pid,
      svcLogs: new Map(), // key -> log buffer（组件渲染 + store 轮询共用）
    });
    store.tabs.push(t);
  }
  activateTab(t);
}

// 反向代理标签：一个项目一个标签页
export function openProxyTab(pid) {
  const id = "proxy:" + pid;
  let t = tabById(id);
  if (!t) {
    t = reactive({ id, kind: "proxy", pid });
    store.tabs.push(t);
  }
  activateTab(t);
}

// 终端标签：一个会话一个标签；title 由 term store 同步
export function openTermTab(sid) {
  const key = sid != null ? "term:" + sid : "term";
  let t = tabById(key);
  if (!t) {
    t = reactive({ id: key, kind: "term", sid: sid ?? null, title: "终端" });
    store.tabs.push(t);
  }
  activateTab(t);
}

export function closeTab(tab) {
  const i = store.tabs.indexOf(tab);
  if (i < 0) return;
  const wasActive = tab.id === store.activeTabId;
  if (tab.kind === "term" && tab.sid != null) closeTermSessionFor?.(tab.sid);
  store.tabs.splice(i, 1);
  if (wasActive) {
    store.activeTabId = null;
    const next = store.tabs[Math.min(i, store.tabs.length - 1)];
    if (next) activateTab(next);
    else {
      store.view = "service";
      store.selected = null;
      store.projectHome = null;
    }
  }
}
export let closeTermSessionFor = null;
export function bindCloseTermSession(fn) {
  closeTermSessionFor = fn;
}

// 指向已删除项目/服务的标签页随数据刷新自动关闭
function closeStaleTabs() {
  for (const t of [...store.tabs]) {
    if (t.kind === "service" && !store.rows.some((r) => `${r.proj_id}/${r.id}` === t.key)) closeTab(t);
    else if (t.kind === "project" && !store.projects.some((p) => p.id === t.pid)) closeTab(t);
    else if (t.kind === "proxy" && !store.projects.some((p) => p.id === t.pid)) closeTab(t);
  }
}

// ---------------- 数据轮询 ----------------
export async function refresh() {
  try {
    const ov = await invoke("overview");
    store.projects = ov.projects;
    store.rows = ov.services;
    if (ov.crashes?.length) {
      if (!store.seenCrashes) store.seenCrashes = new Set();
      for (const c of ov.crashes) {
        const id = `${c.key}@${c.at}`;
        if (!store.seenCrashes.has(id)) {
          store.seenCrashes.add(id);
          toast(`服务 ${c.key} 异常退出（PID ${c.pid}）${c.reason ? "：" + c.reason : ""}`, true);
        }
      }
    }
    closeStaleTabs();
    detectStateTransitions();
  } catch (e) {
    toast("刷新失败: " + e, true);
  }
}

function detectStateTransitions() {
  for (const r of store.rows) {
    const key = `${r.proj_id}/${r.id}`;
    const prev = store.prevStates.get(key);
    if (prev && prev !== r.state) {
      if (prev === "running" && r.state === "exited" && store.settings?.notify) {
        toast(`⚠ 服务 ${key} 已退出（可能异常终止）${r.exit_code != null ? `，退出码 ${r.exit_code}` : ""}`, true);
      }
    }
    store.prevStates.set(key, r.state);
  }
}

// 服务行 busy 判定（进行中阶段 + 本页刚发起的动作）
export function rowBusy(r) {
  if (!r) return false;
  if (r.phase === "building" || r.phase === "starting") return true;
  return !!(store.busy && store.busy.key === `${r.proj_id}/${r.id}` && isStartCmd(store.busy.cmd));
}

// ---------------- 日志轮询（活动标签页） ----------------
export function pollLog() {
  const t = activeTab();
  if (!t) return;
  if (t.kind === "service") pollSvcLog(t);
  else if (t.kind === "project") pollProjectLogs(t);
}

async function pollSvcLog(t) {
  try {
    const chunk = await invoke("read_log", { key: t.key, offset: t.offset });
    if (chunk.offset === 0 && chunk.lines.length > 0) clearLogView(t.log); // 轮转重置
    if (chunk.lines.length > 0) {
      appendLogLines(t.log, chunk.lines);
      t.offset = chunk.offset;
      commitLog(t.log);
    } else if (chunk.offset > t.offset) {
      t.offset = chunk.offset;
    }
  } catch (_) { /* 服务被删除等情况静默 */ }
}

async function pollSvcFromTail(t) {
  try {
    const chunk = await invoke("read_log", { key: t.key, offset: 0 });
    appendLogLines(t.log, chunk.lines, { tail: true });
    t.offset = chunk.offset;
    commitLog(t.log);
  } catch (_) {}
}

// 项目页逐服务日志卡增量（页在后台时暂停，切回按 offset 续读）
async function pollProjectLogs(t) {
  for (const [key, buf] of t.svcLogs) {
    try {
      const chunk = await invoke("read_log", { key, offset: buf.offset });
      if (chunk.offset === 0 && chunk.lines.length > 0) clearLogView(buf);
      if (chunk.lines.length > 0) {
        appendLogLines(buf, chunk.lines);
        buf.offset = chunk.offset;
        commitLog(buf);
      } else if (chunk.offset > buf.offset) {
        buf.offset = chunk.offset;
      }
    } catch (_) {}
  }
}

// 项目页日志卡首次预热（组件挂载新卡时调用）
export async function loadPhSvcTail(t, key) {
  const buf = t.svcLogs.get(key);
  if (!buf) return;
  try {
    const chunk = await invoke("read_log", { key, offset: 0 });
    appendLogLines(buf, chunk.lines, { tail: true });
    buf.offset = chunk.offset;
    commitLog(buf);
  } catch (_) {}
}

// ---------------- 服务动作（顶栏 / 右键 / 快捷键共用） ----------------
export async function doAction(cmd, label, key = store.selected) {
  if (!key) return;
  const cancelling =
    cmd === "svc_stop" && !!store.busy && store.busy.key === key && isStartCmd(store.busy.cmd);
  if (store.actionLock && !cancelling) return;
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
  store.actionLock = true;
  store.busy = { cmd, key, label };
  try {
    const msg = await invoke(cmd, { key });
    toast(msg || `${label}成功`, false);
    await refresh();
  } catch (e) {
    toast(`${label}失败: ${e}`, true);
  } finally {
    store.actionLock = false;
    store.busy = null;
    refresh();
  }
}

export function serviceRow(key) {
  return store.rows.find((r) => `${r.proj_id}/${r.id}` === key);
}

export function editServiceFlow(key) {
  const row = serviceRow(key);
  if (row) {
    modals.service.editing = row;
    modals.service.visible = true;
  }
}

export async function cloneServiceFlow(key) {
  try {
    const newKey = await invoke("clone_service", { key, newId: null });
    toast(`服务 ${key} 已克隆为 ${newKey}（默认停止）`, false);
    await refresh();
    openServiceTab(newKey);
  } catch (e) {
    toast(String(e), true);
  }
}

export function deleteServiceFlow(key) {
  confirmBox(`确定删除服务 ${key} ？该操作只删配置，不影响项目本身。`, async () => {
    await invoke("delete_service", { key });
    const t = tabById("svc:" + key);
    if (t) closeTab(t);
    toast(`服务 ${key} 已删除`, false);
    await refresh();
  });
}

export async function moveServiceFlow(key, dir) {
  try {
    await invoke("move_service", { key, dir });
    toast(`服务 ${key} 已${dir === "up" ? "上移" : "下移"}`, false);
    await refresh();
  } catch (e) {
    toast(`排序失败: ${e}`, true);
  }
}

// ---------------- 项目一键启动/停止 ----------------
export async function projAction(pid, cmd) {
  if (store.projLock.has(pid)) return;
  store.projLock.add(pid);
  store.projBusyAct.set(pid, cmd === "proj_start" ? "start" : "stop");
  const label = cmd === "proj_start" ? "一键启动" : "一键停止";
  toast(`${label} ${pid}：执行中（有端口就绪检测/启动前构建时可能需要数分钟）…`, false);
  let unStep = null;
  try {
    if (cmd === "proj_start") {
      const { listen } = await import("../lib/ipc.js");
      unStep = await listen("proj://step", (ev) => toast(`${label} ${pid}：${ev.payload}`, false));
    }
    const out = await invoke(cmd, { proj: pid });
    toast(out.lines[out.lines.length - 1], !out.ok);
    await refresh();
  } catch (e) {
    toast(`${label}失败: ${e}`, true);
  } finally {
    if (unStep) unStep();
    store.projLock.delete(pid);
    store.projBusyAct.delete(pid);
  }
}

/// 在 VS Code 中打开目录（项目工作空间 / 服务工作目录）。
/// 目录为空或不存在由后端统一校验并返回可读错误，前端 toast 提示。
export async function openVscode(dir) {
  const d = String(dir || "").trim();
  if (!d) return toast("未绑定工作空间，请先在项目设置中配置工作目录", true);
  try {
    await invoke("open_vscode", { dir: d });
  } catch (e) {
    toast(String(e), true);
  }
}

export function projMenuAct(act, pid) {
  if (act === "start") return projAction(pid, "proj_start");
  if (act === "stop") return projAction(pid, "proj_stop");
  if (act === "vscode") {
    const proj = store.projects.find((p) => p.id === pid);
    return openVscode(proj?.workdir);
  }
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
    const proj = store.projects.find((p) => p.id === pid);
    if (proj) {
      modals.project.editing = proj;
      modals.project.visible = true;
    }
    return;
  }
  if (act === "vcslog") { modals.vcslog.pid = pid; modals.vcslog.visible = true; return; }
  if (act === "vcsstatus") { modals.vcsstatus.pid = pid; modals.vcsstatus.visible = true; return; }
  if (act === "patchimport") { modals.patchimport.pid = pid; modals.patchimport.visible = true; return; }
  if (act === "term") return newTermSession?.(pid);
  if (act === "proxy") return openProxyTab(pid);
  if (act === "del") {
    confirmBox(`确定删除项目 "${pid}" ？项目下全部服务配置将一并删除（运行中服务会被拒绝，日志保留）。`, async () => {
      try {
        await invoke("delete_project", { id: pid });
        toast(`项目 ${pid} 已删除`, false);
        await refresh();
      } catch (e) {
        toast(String(e), true);
      }
    });
  }
}

// ---------------- 检查更新 / 自更新 ----------------
function setUpdDot() {} // 红点由组件从 store.latestUpdate/stagedVer 推导，无需命令式操作

export function showReadyBar(ver) {
  store.stagedVer = ver;
  store.upgradeDeferred = false;
  store.upgradeProgress = null;
}

// 用户取消立即重启：写入后端延后标记，保证下次启动时自动替换生效
export function deferStagedUpdate() {
  if (!store.stagedVer) return;
  store.upgradeDeferred = true;
  store.upgradeProgress = null;
  invoke("defer_update").catch((e) => toast(`保存下次启动生效标记失败: ${e}`, true));
  toast("已取消重启，新版本将在下次启动时生效", false);
}

async function applyStaged() {
  try {
    await invoke("apply_update");
    return true;
  } catch (e) {
    toast(`重启替换失败: ${e}`, true);
    return false;
  }
}

export function startBgPrepare() {
  if (store.upgradeBusy || store.stagedVer) return;
  store.upgradeBusy = true;
  store.upgradeProgress = {
    phase: "download",
    downloaded: 0,
    total: store.latestUpdate?.size || 0,
    error: "",
    source: "",
  };
  const poll = setInterval(async () => {
    const p = await invoke("update_progress").catch(() => null);
    if (p) {
      store.upgradeProgress = p;
      upgradeProgressHandler?.(p);
    }
  }, 600);
  store.bgPoll = poll;
  invoke("prepare_update")
    .then((v) => {
      showReadyBar(v);
      toast(`新版本 v${v} 已下载完成，可立即重启生效；取消则下次启动生效`, false);
    })
    .catch((e) => {
      store.upgradeProgress = null;
      toast(`更新下载失败: ${e}`, true);
    })
    .finally(() => {
      clearInterval(poll);
      store.bgPoll = null;
      store.upgradeBusy = false;
    });
}

let upgradeProgressHandler = null;
export function bindUpgradeProgress(fn) {
  upgradeProgressHandler = fn;
}

export async function onVersionClick() {
  if (store.upgradeBusy || store.latestUpdate?.has_update) {
    modals.upgrade.visible = true;
    return;
  }
  try {
    const u = await invoke("check_update");
    store.latestUpdate = u;
    if (u.has_update) {
      modals.upgrade.visible = true;
    } else {
      toast(`当前已是最新版本 v${u.current}`, false);
    }
  } catch (err) {
    toast(`检查更新失败：${err}`, true);
  }
}

// 立即升级：已暂存 → 重启替换；未暂存 → 预下载（进度可见）→ 就绪自动替换
export async function upgradeNow() {
  if (store.upgradeBusy) return;
  if (store.stagedVer) return applyStaged();
  if (!store.latestUpdate?.has_update) return;
  store.upgradeBusy = true;
  store.upgradeProgress = {
    phase: "download",
    downloaded: 0,
    total: store.latestUpdate?.size || 0,
    error: "",
    source: "",
  };
  toast("正在下载并更新，完成后应用将自动重启替换…", false);
  const poll = setInterval(async () => {
    try {
      const p = await invoke("update_progress");
      store.upgradeProgress = p;
      upgradeProgressHandler?.(p);
      if (p.phase === "ready") {
        clearInterval(poll);
        showReadyBar(store.stagedVer || store.latestUpdate?.latest);
        await applyStaged();
      } else if (p.phase === "failed") {
        clearInterval(poll);
        store.upgradeBusy = false;
        store.upgradeProgress = null;
        store.upgradeError = p.error || "更新失败";
      }
    } catch (_) { /* 替换重启瞬间 invoke 会失败 */ }
  }, 400);
  try {
    await invoke("prepare_update");
  } catch (err) {
    clearInterval(poll);
    store.upgradeProgress = null;
    if (!store.stagedVer) {
      store.upgradeBusy = false;
      store.upgradeError = `更新失败：${err}`;
      toast(`更新失败: ${err}`, true);
    }
  }
}

// ---------------- WebView2 看门狗心跳 ----------------
export function setupWebViewWatchdog() {
  // 心跳顺带上报视口与关键布局探针：主进程据此校验 WebView2 边界是否跟上了窗口，
  // 并把布局数据落盘（webview-size.log），用于区分「布局坏了」还是「像素陈旧」。
  // 探针取 .term-card 的实际 rect（终端卡片是全页最关键的最大块）。
  const beat = () => {
    if (document.visibilityState !== "visible") return;
    let cb = 0, cr = 0, ob = 0, oh = 0, it = 0;
    const card = document.querySelector(".term-card");
    if (card) {
      const r = card.getBoundingClientRect();
      cb = Math.round(r.bottom);
      cr = Math.round(r.right);
      // 输出区与输入行探针：区分「输出区没拉伸」（布局坏）与「卡片满高但
      // 屏幕是旧帧」（合成器顽疾）——旧帧的输出区底边/输入行位置必然对不上
      const out = card.querySelector(".term-out");
      if (out) {
        const or = out.getBoundingClientRect();
        ob = Math.round(or.bottom);
        oh = Math.round(or.height);
      }
      const line = card.querySelector(".term-input-line");
      if (line) it = Math.round(line.getBoundingClientRect().top);
    }
    invoke("ui_heartbeat", {
      w: window.innerWidth,
      h: window.innerHeight,
      cb,
      cr,
      ob,
      oh,
      it,
    }).catch(() => {});
  };
  setInterval(beat, 3000);
  // 尺寸变化后 350ms（拖拽结束/最大最小化完成）立即校验一次，不等下一个心跳周期
  let resizeTimer = 0;
  window.addEventListener("resize", () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(beat, 350);
  });
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") {
      refresh();
      pollLog();
      beat();
    }
  });
}

// ---------------- 快捷键（Ctrl+Alt+S/X/R/E/C/D） ----------------
export function setupHotkeys() {
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      closeMenus();
      return;
    }
    if (!e.ctrlKey || !e.altKey || e.shiftKey || !store.selected) return;
    if (e.target.matches("input, textarea, select")) return;
    if (document.querySelector(".arco-modal-container:not([style*='display: none'])")) return;
    const k = e.key.toLowerCase();
    const run = { s: ["svc_start", "启动"], x: ["svc_stop", "停止"], r: ["svc_restart", "重启"] };
    if (run[k]) {
      e.preventDefault();
      doAction(run[k][0], run[k][1]);
    } else if (k === "e") {
      e.preventDefault();
      editServiceFlow(store.selected);
    } else if (k === "c") {
      e.preventDefault();
      cloneServiceFlow(store.selected);
    } else if (k === "d") {
      e.preventDefault();
      deleteServiceFlow(store.selected);
    }
  });
}

// ---------------- 右键菜单（全局单例浮层） ----------------
export const ctxMenu = reactive({ visible: false, x: 0, y: 0, items: [], onPick: null });
export function openCtxMenu(e, items, onPick) {
  closeMenus();
  ctxMenu.items = items;
  ctxMenu.onPick = (key) => {
    ctxMenu.visible = false;
    onPick(key);
  };
  ctxMenu.visible = true;
  // 先渲染再定位：下一帧按实际尺寸内收
  requestAnimationFrame(() => {
    const el = document.getElementById("sp-ctx-menu");
    const w = el?.offsetWidth || 180, h = el?.offsetHeight || 100;
    ctxMenu.x = Math.max(4, Math.min(e.clientX, window.innerWidth - w - 6));
    ctxMenu.y = Math.max(4, Math.min(e.clientY, window.innerHeight - h - 6));
  });
}
export function closeMenus() {
  ctxMenu.visible = false;
}
