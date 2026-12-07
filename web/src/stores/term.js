/* 终端会话状态层：多终端命令代理（CMD / PowerShell / Bash / sh）
   输出经后端 term://line 事件实时推送；term_read 增量回放补齐；
   补全（命令历史 + 路径钻取）、↑↓ 历史、多行粘贴排队全部在此实现。 */
import { reactive, shallowRef, triggerRef, markRaw } from "vue";
import { Message } from "@arco-design/web-vue";
import { invoke, listen } from "../lib/ipc.js";
import { ansiToTokens, ansiHasVisible } from "../lib/ansi.js";
import { store, openTermTab, toast } from "./store.js";

const TERM_MAX_LINES = 3000;

export const termState = reactive({
  sessions: [],       // term_list 快照
  active: null,       // 当前会话 id
  bufs: new Map(),    // sid -> 输出行数组（shallowRef 包裹）
  lastSeq: new Map(), // sid -> 已追加的最大 seq（事件/回放去重）
  inited: new Set(),  // 已完成历史回放的会话
  hist: new Map(),    // sid -> 命令历史
  histPos: new Map(),
  draft: new Map(),
  scrollPos: new Map(), // sid -> 视口滚动位置
});

function makeBuf() {
  const lines = [];
  // markRaw：bufs 存在 reactive(termState) 里，不 markRaw 会被代理解包 ref（同 makeLogBuf）
  return markRaw({ ref: shallowRef(lines), lines, lastLine: null }); // lastLine: 最后一个非 sys 行引用（\r 替换目标）
}

export function getBuf(sid) {
  let b = termState.bufs.get(sid);
  if (!b) {
    b = makeBuf();
    termState.bufs.set(sid, b);
  }
  return b;
}

export function activeSession() {
  return termState.sessions.find((s) => s.id === termState.active) || null;
}

// ---------------- 输出追加 ----------------
function appendTermLines(sid, lines) {
  if (!lines || !lines.length) return;
  const seen = termState.lastSeq.get(sid) || 0;
  const fresh = lines.filter((l) => l.seq > seen);
  if (!fresh.length) return;
  termState.lastSeq.set(sid, fresh[fresh.length - 1].seq);
  const buf = getBuf(sid);
  const arr = buf.lines;
  for (const l of fresh) {
    if (!ansiHasVisible(l.text) && (l.cr || l.text !== "")) continue;
    const cls = "term-line" + (l.stream === "err" ? " err" : l.stream === "sys" ? " sys" : "");
    // \r 原地刷新（进度条单行更新）：替换最后一行非 sys 输出
    if (l.cr && buf.lastLine && !buf.lastLine.cls.includes("sys")) {
      buf.lastLine.tokens = ansiToTokens(l.text);
      continue;
    }
    const item = { cls, tokens: ansiToTokens(l.text) };
    arr.push(item);
    buf.lastLine = item;
  }
  while (arr.length > TERM_MAX_LINES) arr.shift();
  triggerRef(buf.ref);
}

async function backfill(sid) {
  if (termState.inited.has(sid)) return;
  termState.inited.add(sid);
  try {
    const r = await invoke("term_read", { id: sid, since: 0 });
    appendTermLines(sid, r.lines);
  } catch (_) { /* 会话可能已被关闭 */ }
}

// ---------------- 轮询 ----------------
let termPolling = false;
const runPrevRunning = new Map();

export async function pollTerm() {
  if (termPolling) return;
  termPolling = true;
  try {
    const list = await invoke("term_list");
    for (const s of list) {
      if (runPrevRunning.get(s.id) && !s.running) {
        termState.histPos.set(s.id, (termState.hist.get(s.id) || []).length);
        // 命令正常执行完毕（非 killed/failed）才记录为常用命令（安全过滤见 stores/termhist.js）
        if (s.last?.state === "success") recordCmd(s.last.command);
      }
      runPrevRunning.set(s.id, !!s.running);
    }
    for (const k of runPrevRunning.keys()) {
      if (!list.some((x) => x.id === k)) runPrevRunning.delete(k);
    }
    termState.sessions = list;
    for (const s of list) {
      backfill(s.id);
      syncTabTitle(s);
    }
    if (termState.active == null || !list.some((s) => s.id === termState.active)) {
      termState.active = list.length ? list[list.length - 1].id : null;
    }
  } catch (_) { /* 后端异常时静默，下轮再试 */ }
  termPolling = false;
}

function syncTabTitle(s) {
  const { tabById } = require_tab();
  const t = tabById("term:" + s.id);
  if (t) t.title = s.name || "终端";
}
// 延迟解引用避免循环 import（store.js 不 import term.js，App.vue 做粘合）
let _tabById = null;
export function bindTabLookup(fn) {
  _tabById = fn;
}
function require_tab() {
  return { tabById: _tabById || (() => null) };
}

// ---------------- 会话切换 / 清理 ----------------
export function selectTermSession(sid) {
  if (sid == null) return;
  termState.active = sid;
  termPanelHooks?.onSessionSwitched?.();
}

export function cleanupSession(s) {
  termState.bufs.delete(s.id);
  termState.lastSeq.delete(s.id);
  termState.inited.delete(s.id);
  termState.hist.delete(s.id);
  termState.draft.delete(s.id);
  termState.scrollPos.delete(s.id);
  if (termState.active === s.id) termState.active = null;
  pollTerm();
}

export async function closeSession(s) {
  try {
    await invoke("term_remove", { id: s.id });
    cleanupSession(s);
  } catch (e) {
    toast(String(e), true);
  }
}

// 关闭终端标签 = 结束会话
export async function closeTermSessionFor(sid) {
  const s = termState.sessions.find((x) => x.id === sid);
  if (!s || !termState.bufs.has(sid)) return;
  try {
    await invoke("term_remove", { id: sid });
    cleanupSession(s);
  } catch (_) { /* 会话可能已被移除 */ }
}

// ---------------- 命令智能补全 ----------------
// 命令历史与热度评分见 stores/termhist.js（与 TermPanel 共用）
import { CMDHIST, BUILTIN_CMDS, cmdHeat, recordCmd } from "./termhist.js";

// 模糊匹配评分在 lib/fuzzy.js（纯函数，可 node 单测）
import { fuzzyScore } from "../lib/fuzzy.js";

export const suggest = reactive({ items: [], sel: 0, open: false, hidden: false });
// hidden 必须是响应式的：showSuggest 计算属性在面板收起时会短路跳过 items 依赖
// （suggest.items.length 未跟踪），若 hidden 用普通变量，收起后输入新内容面板
// 不会重开，直到下一次 poll 替换 sessions「顺便」触发重算（最长滞后 1s）

function computeSuggestions(val) {
  val = val.trim();
  // 空输入：面板保持隐藏（输入框为空时不显示命令提示/建议）
  if (!val) {
    suggest.items = [];
    suggest.sel = 0;
    return;
  }
  const entries = [...CMDHIST.entries()].map(([cmd, e]) => ({ cmd, heat: cmdHeat(e) }));
  const list = [];
  for (const { cmd, heat } of entries) {
    const m = fuzzyScore(val, cmd);
    if (m >= 0) list.push({ cmd, score: m * 1000 + heat, src: "hist" }); // 匹配等级主导，同级比热度
  }
  // 内置命令兜底（仅前缀/子串命中，排历史之后；已收录进历史的内置项跳过避免重复）
  for (const b of BUILTIN_CMDS) {
    if (!entries.some((e) => e.cmd === b.cmd) && fuzzyScore(val, b.cmd) >= 60) {
      list.push({ cmd: b.cmd, score: fuzzyScore(val, b.cmd), src: "builtin", desc: b.desc });
    }
  }
  const list2 = list
    .filter((it) => it.cmd.toLowerCase() !== val.toLowerCase())
    // 分组排序：常用命令（用户安全历史）在前，内置命令在后，组内按匹配分/字典序
    .sort((a, b) =>
      (a.src === "builtin" ? 1 : 0) - (b.src === "builtin" ? 1 : 0) ||
      b.score - a.score || a.cmd.localeCompare(b.cmd));
  suggest.items = list2.slice(0, 8);
  suggest.sel = 0;
}

// ---------------- 路径补全 ----------------
const CD_RE = /^\s*(cd|chdir|set-location|sl)(?:\s+(.*))?\s*$/i;
const FILE_OP_RE = /^\s*(ls|dir|gci|get-childitem|cp|copy|copy-item|mv|move|move-item|rm|del|erase|ri|remove-item|cat|type|gc|get-content|mkdir|md|rmdir|rd|pushd|popd|test-path|code|notepad|start|ii|invoke-item)(?=\s|$)/i;

let dirSuggestTick = 0;

function lastToken(val) {
  const m = val.match(/([^\s]*)$/);
  return m ? m[1] : "";
}
function pathLikeToken(tok) {
  return /[\\/]/.test(tok) || tok.startsWith("~") || /^[a-zA-Z]:/.test(tok);
}
function isPathContext(val) {
  const tok = lastToken(val);
  if (pathLikeToken(tok)) return true;
  if (!FILE_OP_RE.test(val)) return false;
  return /\s/.test(val) && !/^\s+$/.test(val);
}
function cdPrefix(cmdWord, fragRaw) {
  const sep = Math.max(fragRaw.lastIndexOf("\\"), fragRaw.lastIndexOf("/"));
  return sep >= 0 ? cmdWord + " " + fragRaw.slice(0, sep + 1) : cmdWord + " ";
}

function maybePathSuggest(val, dirsOnly) {
  const s = activeSession();
  if (!s || s.running) return;
  let fragRaw = "", base = "";
  const m = val.match(CD_RE);
  if (m) {
    fragRaw = m[2] || "";
    base = cdPrefix(m[1], fragRaw);
  } else {
    fragRaw = lastToken(val);
    const start = val.length - fragRaw.length;
    const sep = Math.max(fragRaw.lastIndexOf("\\"), fragRaw.lastIndexOf("/"));
    base = sep >= 0 ? val.slice(0, start + sep + 1) : val.slice(0, start);
  }
  const tick = dirSuggestTick;
  invoke("term_list_dirs", { id: s.id, frag: fragRaw.trim(), dirsOnly })
    .then((entries) => {
      if (tick !== dirSuggestTick || !entries.length) return;
      const fragL = fragRaw.trim().toLowerCase();
      suggest.items = entries
        .filter((e) => e.name.toLowerCase() !== fragL)
        .map((e, i) => ({
          cmd: base + e.name,
          isDir: e.is_dir,
          score: 9000 - i,
          tag: e.is_dir ? "📁" : "📄",
        }));
      suggest.sel = 0;
      suggest.hidden = false;
      termPanelHooks?.onSuggestChanged?.();
    })
    .catch(() => {});
}

export function hideSuggest() {
  suggest.items = [];
  suggest.open = false;
  termPanelHooks?.onSuggestChanged?.();
}

// 输入变化后重算建议
export function refreshSuggest(val) {
  dirSuggestTick++;
  suggest.hidden = false;
  if (CD_RE.test(val)) {
    suggest.items = [];
    suggest.open = false;
    maybePathSuggest(val, true);
    return;
  }
  if (isPathContext(val)) {
    suggest.items = [];
    suggest.open = false;
    maybePathSuggest(val, false);
    return;
  }
  computeSuggestions(val);
  suggest.open = false; // 由 TermPanel 决定是否可见（依赖会话/运行态）
  termPanelHooks?.onSuggestChanged?.();
}

export function shouldShowSuggest() {
  const s = activeSession();
  return !!(s && !s.running && !suggest.hidden && suggest.items.length);
}

export function acceptSuggestion(cmd, keepSel = false, isDir = false) {
  let value = cmd;
  if (isDir && !/[\\/]$/.test(cmd)) {
    const s = activeSession();
    value += s && s.kind === "sh" ? "/" : "\\";
  }
  termPanelHooks?.setInput?.(value);
  if (termState.active != null) {
    termState.draft.set(termState.active, value);
    const h = termState.hist.get(termState.active);
    if (h) termState.histPos.set(termState.active, h.length);
  }
  suggest.hidden = false;
  if (keepSel) {
    // 方向键在列表内切换：面板保持打开，列表不动
    termPanelHooks?.onSuggestChanged?.();
    return;
  }
  if (isDir) {
    // 补全目录后继续下一级：按新输入重算（面板留在原位、内容换成新目录）
    refreshSuggest(value);
    return;
  }
  // 补全整条命令后必须收起：否则面板会一直挂着补全前的旧列表
  // （输入已变、候选未变，看起来就像「重复弹出/重复渲染」），
  // 直到下次输入变化再重新弹出。
  hideSuggest();
  suggest.hidden = true;
}

export function moveSuggestSel(dir) {
  if (!suggest.items.length) return false;
  const n = suggest.items.length;
  suggest.sel = (suggest.sel + dir + n) % n;
  const it = suggest.items[suggest.sel];
  acceptSuggestion(it.cmd, true, it.isDir);
  return true;
}

export function markSuggestEscaped() {
  hideSuggest();
  suggest.hidden = true; // Esc 关闭后不再自动弹出，直到输入变化（refreshSuggest 重置）
}

// ---------------- 历史 ----------------
function pushHist(sid, cmd) {
  const h = termState.hist.get(sid) || [];
  if (h[h.length - 1] !== cmd) h.push(cmd);
  while (h.length > 200) h.shift();
  termState.hist.set(sid, h);
  termState.histPos.set(sid, h.length);
}

export function histNav(sid, dir) {
  const sRun = termState.sessions.find((x) => x.id === sid);
  if (sRun && sRun.running) return;
  const h = termState.hist.get(sid) || [];
  if (!h.length) return;
  hideSuggest();
  suggest.hidden = false;
  let pos = termState.histPos.get(sid) ?? h.length;
  if (pos === h.length) termState.draft.set(sid, termPanelHooks?.getInput?.() ?? "");
  pos = Math.max(0, Math.min(h.length, pos + dir));
  termState.histPos.set(sid, pos);
  termPanelHooks?.setInput?.(pos === h.length ? (termState.draft.get(sid) || "") : h[pos]);
}

// ---------------- 动作 ----------------
export async function runCmd(input) {
  const s = activeSession();
  if (!s) {
    toast("请先新建/选择终端会话", true);
    return;
  }
  const cmd = (input || "").trim();
  if (!cmd) return;
  if (s.running) {
    toast("上一条命令仍在执行中，可「中断」后再提交", true);
    return;
  }
  try {
    await invoke("term_submit", { id: s.id, command: cmd });
    pushHist(s.id, cmd);
    termState.draft.set(s.id, "");
    termState.histPos.set(s.id, (termState.hist.get(s.id) || []).length);
    hideSuggest();
    pollTerm();
  } catch (e) {
    toast(String(e), true);
  }
}

export async function killCmd() {
  const s = activeSession();
  if (!s) return;
  try {
    const msg = await invoke("term_kill", { id: s.id });
    toast(msg, false);
    pollTerm();
  } catch (e) {
    toast(String(e), true);
  }
}

export async function ctrlC() {
  const s = activeSession();
  if (!s) return;
  try {
    const msg = await invoke("term_ctrl_c", { id: s.id });
    toast(msg, false);
    pollTerm();
  } catch (e) {
    toast(String(e), true);
  }
}

export async function clearCmd(sid) {
  const s = activeSession();
  if (!s) return;
  try {
    await invoke("term_clear", { id: s.id });
    const buf = termState.bufs.get(s.id);
    if (buf) {
      buf.lines.length = 0;
      buf.lastLine = null;
      triggerRef(buf.ref);
    }
  } catch (e) {
    toast(String(e), true);
  }
}

export async function setElevated(s, on) {
  try {
    await invoke("term_set_elevated", { id: s.id, on });
    toast(
      on
        ? "已开启管理员模式：本会话后续命令将触发 UAC 提权（取消授权则命令不执行）"
        : "已关闭管理员模式：后续命令恢复普通权限",
      false,
    );
    pollTerm();
    return true;
  } catch (err) {
    toast(String(err), true);
    return false;
  }
}

export async function updateKind(s, kind) {
  try {
    await invoke("term_update", { id: s.id, name: s.name, kind, workdir: s.workdir });
    toast(`终端类型已切换为 ${kind.toUpperCase()}，历史已保留`, false);
    pollTerm();
    return true;
  } catch (err) {
    toast(String(err), true);
    return false;
  }
}

// ---------------- 新建会话入口 ----------------
export async function newSession() {
  try {
    const s = await invoke("term_create", {
      name: "",
      kind: store.settings?.term_default_kind || "cmd",
      workdir: "",
    });
    await pollTerm();
    openTermTab(s.id);
    termPanelHooks?.focusInput?.();
  } catch (e) {
    toast(String(e), true);
  }
}

export async function openProjectTerminal(pid) {
  const proj = store.projects.find((p) => p.id === pid);
  if (!proj) return;
  if (!proj.workdir) {
    toast("该项目未绑定工作空间，请先在「编辑项目」中设置", true);
    return;
  }
  try {
    const s = await invoke("term_create", {
      name: proj.name,
      kind: store.settings?.term_default_kind || "cmd",
      workdir: proj.workdir,
    });
    await pollTerm();
    openTermTab(s.id);
    termPanelHooks?.focusInput?.();
    toast(`已新开项目终端：${s.name}（${s.workdir}）`, false);
  } catch (e) {
    toast(String(e), true);
  }
}

// ---------------- 多行粘贴：逐行排队执行 ----------------
function waitSessionIdle(sid, maxMs = 300000) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    const tick = async () => {
      try {
        const list = await invoke("term_list");
        const s = list.find((x) => x.id === sid);
        if (!s) return resolve(false);
        if (!s.running) return resolve(true);
      } catch { /* 查询失败按继续等待处理 */ }
      if (Date.now() - t0 >= maxMs) return resolve(false);
      setTimeout(tick, 400);
    };
    tick();
  });
}

export async function pasteLines(lines) {
  const sid = termState.active;
  if (sid == null || lines.length < 2) return false;
  toast(`检测到多行粘贴（${lines.length} 行），将逐行排队执行`, false);
  let done = 0;
  for (const line of lines) {
    if (!(await waitSessionIdle(sid))) {
      toast("粘贴队列已中止（会话被删除或等待超时）", true);
      return true;
    }
    try {
      await invoke("term_submit", { id: sid, command: line });
      pushHist(sid, line);
      done++;
    } catch (err) {
      if (!String(err).includes("执行中")) {
        toast(`第 ${done + 1} 行提交失败：${String(err)}`, true);
        return true;
      }
      if (!(await waitSessionIdle(sid))) return true;
      try {
        await invoke("term_submit", { id: sid, command: line });
        pushHist(sid, line);
        done++;
      } catch (err2) {
        toast(`第 ${done + 1} 行提交失败：${String(err2)}`, true);
        return true;
      }
    }
    if (!(await waitSessionIdle(sid))) {
      toast("粘贴队列已中止（等待超时或会话被删除）", true);
      return true;
    }
  }
  toast(`粘贴队列执行完毕（${done}/${lines.length} 行）`, false);
  return true;
}

// ---------------- TermPanel 回调挂钩（避免循环依赖） ----------------
export const termPanelHooks = {
  onSessionSwitched: null,
  onSuggestChanged: null,
  setInput: null,
  getInput: null,
  focusInput: null,
};
export function bindTermPanelHooks(hooks) {
  Object.assign(termPanelHooks, hooks);
}

// ---------------- 事件（模块加载即订阅） ----------------
listen("term://line", (ev) => {
  const p = ev.payload;
  appendTermLines(p.sid, p.lines);
});
listen("term://done", () => pollTerm());
