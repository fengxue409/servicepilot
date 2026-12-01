/* 终端会话面板：多终端命令代理执行（CMD / PowerShell / Bash / sh）
   依赖 app.js 的全局 $ / el / toast / invoke / listen / openModal / closeModal。
   输出经后端 term://line 事件实时推送；切换会话用 term_read 增量回放补齐。 */

const TERM_MAX_NODES = 3000; // 每会话输出 DOM 上限（超出丢弃最旧）

const termState = {
  sessions: [],       // term_list 快照
  active: null,       // 当前会话 id
  lastSeq: new Map(), // sid -> 已追加的最大 seq（事件/回放去重）
  bufs: new Map(),    // sid -> 输出容器 div（全部保留，切换不丢历史）
  inited: new Set(),  // 已完成历史回放的会话
  hist: new Map(),    // sid -> 命令历史
  histPos: new Map(), // sid -> 历史浏览位置
  draft: new Map(),   // sid -> 未提交的输入草稿（会话切换不丢）
  scrollPos: new Map(), // sid -> 输出区视口滚动位置（切换标签后恢复到离开时的位置）
};

// 真实输入框隐藏在输出区（承载键入 / IME / 选区），可视化「提示符+文字+光标」内嵌输出流末尾
function termInputEl() {
  return $("term-input");
}

function focusTermInput() {
  termInputEl().focus({ preventScroll: true });
}

// ---------------- 视图切换 ----------------
// 终端页 DOM 常驻（#term-card，会话输出缓冲都在页内），随应用标签页系统显隐：
// 打开/切换走 app.js 的 openTermTab()；此处只负责「页可见时」的即时响应。

// 标签页切回终端页时触发：立即刷新会话状态并聚焦输入框
function onTermTabShown() {
  pollTerm();
  focusTermInput();
  // display:none 期间浏览器丢弃了 #term-out 的滚动偏移（重显归零且不发 scroll 事件，
  // 记忆值未被污染），此处按记忆值原位恢复；期间新到达的输出也不抢用户位置
  if (termState.active != null) restoreTermScroll(termState.active);
}
window.onTermTabShown = onTermTabShown;

// ---------------- 渲染 ----------------

function activeSession() {
  return termState.sessions.find((s) => s.id === termState.active) || null;
}

function renderTermTabs() {
  const bar = $("term-tabs");
  bar.innerHTML = "";
  for (const s of termState.sessions) {
    const tab = el("div", "", "term-tab" + (s.id === termState.active ? " active" : ""));
    const dotCls = s.running ? " run" : s.last ? ` ${s.last.state}` : "";
    tab.appendChild(el("span", "", "term-dot" + dotCls));
    tab.appendChild(el("span", s.name));
    if (s.elevated) {
      const badge = el("span", "🛡", "elev-badge");
      badge.title = "管理员模式：命令经 UAC 提权执行";
      tab.appendChild(badge);
    }
    tab.appendChild(el("span", s.kind === "powershell" ? "PS" : s.kind === "cmd" ? "CMD" : s.kind, "kind"));
    const x = el("span", "✕", "x");
    x.title = "关闭会话";
    x.addEventListener("click", (e) => {
      e.stopPropagation();
      closeSession(s);
    });
    tab.appendChild(x);
    tab.addEventListener("click", () => {
      if (termState.active === s.id) return;
      termState.active = s.id;
      switchTermView();
      renderTermTabs();
      renderTermStatus();
      focusTermInput();
    });
    bar.appendChild(tab);
  }
}

// 顶部标签页绑定会话：每个终端标签对应一个会话，激活标签即切换到该会话视图
function selectTermSession(sid) {
  if (sid == null) return; // 未绑定的旧终端页：保持当前会话不动
  termState.active = sid;  // 会话可能尚未进轮询快照，先置 active，poll 到达后视图自愈
  hideSuggest();           // 切会话：面板/ghost 属于旧输入上下文，先收起
  switchTermView();
  renderTermTabs();
  renderTermStatus();
  focusTermInput();
}
window.selectTermSession = selectTermSession;

function switchTermView() {
  // 所有缓冲共享 #term-out 一个滚动容器；应用标签页用 display:none 显隐整页时，
  // 浏览器会丢弃隐藏子树内的滚动偏移（重显后归零）。位置记忆只由 scroll 事件/
  // 可见时的自动滚底写入（此处不再回读保存——隐藏后回读拿到的是被重置的 0，
  // 会把真实位置覆盖掉），切换后按记忆值原位恢复。
  const has = termState.sessions.length > 0;
  $("term-placeholder").classList.toggle("hidden", has);
  for (const [sid, buf] of termState.bufs) {
    buf.style.display = sid === termState.active ? "" : "none";
  }
  if (termState.active != null) {
    getBuf(termState.active);
    // 切换会话：恢复该会话的未提交草稿到隐藏输入框
    termInputEl().value = termState.draft.get(termState.active) || "";
    restoreTermScroll(termState.active);
  }
  syncInline();
}

// 终端页当前是否可见（display:none 子树内 offsetParent 为 null）
function termCardVisible() {
  const out = $("term-out");
  return !!(out && out.offsetParent !== null);
}

// 保存/恢复会话的输出区滚动位置（无记录时默认贴底，符合终端「跟随最新输出」习惯）
function saveTermScroll(sid) {
  termState.scrollPos.set(sid, $("term-out").scrollTop);
}

function restoreTermScroll(sid) {
  const out = $("term-out");
  const pos = termState.scrollPos.get(sid);
  out.scrollTop = pos != null ? pos : out.scrollHeight;
}

function makeInlineLine() {
  const line = document.createElement("div");
  line.className = "term-input-line";
  const pr = el("span", "", "t-prompt");
  const tx = el("span", "", "t-text");
  const ct = el("span", "", "t-caret");
  const tl = el("span", "", "t-tail");
  const gh = el("span", "", "t-ghost"); // ghost 补全：建议命令的剩余部分（灰色，Tab/→ 接受）
  line.append(pr, tx, ct, tl, gh);
  line._prompt = pr;
  line._text = tx;
  line._caret = ct;
  line._tail = tl;
  line._ghost = gh;
  return line;
}

function getBuf(sid) {
  let b = termState.bufs.get(sid);
  if (!b) {
    b = document.createElement("div");
    b.className = "term-stream";
    b.style.display = sid === termState.active ? "" : "none";
    // 内联输入行：嵌在本会话输出流末尾，就地键入（命令回显由后端 sys 行推送，接在其后）
    const line = makeInlineLine();
    b.appendChild(line);
    b._inline = line;
    b._lastLine = null; // 最后一行输出节点引用（\r 原地刷新的替换目标）
    $("term-out").appendChild(b);
    termState.bufs.set(sid, b);
  }
  return b;
}

// 与后端回显一致的提示符（term.rs term_submit：workdir / PS workdir> / workdir $）
function promptOf(s) {
  const wd = s.workdir || "";
  return s.kind === "cmd" ? `${wd}>` : s.kind === "powershell" ? `PS ${wd}>` : `${wd} $`;
}

// 内联输入行同步：提示符、草稿文本（按光标位置拆分，支持行中插入）、执行中置灰
function syncInline(sid = termState.active) {
  if (sid == null) return;
  const buf = termState.bufs.get(sid);
  if (!buf || !buf._inline) return;
  const s = termState.sessions.find((x) => x.id === sid) || null;
  const line = buf._inline;
  line.style.display = s ? "" : "none";
  line.classList.toggle("busy", !!(s && s.running));
  line._prompt.textContent = s ? promptOf(s) : "";
  const isAct = sid === termState.active;
  const val = isAct ? termInputEl().value : (termState.draft.get(sid) || "");
  const pos = isAct ? Math.min(termInputEl().selectionStart ?? val.length, val.length) : val.length;
  line._text.textContent = val.slice(0, pos);
  // 块光标 = 真实字符格：光标处字符放进 t-caret（背景打块色遮字），行尾用 nbsp 占位。
  // 有真实基线 → 与文字基线精确对齐（垂直居中）；块宽 = 字符实际 advance（CJK 自动 2 格）。
  line._caret.textContent = val.slice(pos, pos + 1) || "\u00a0";
  line._tail.textContent = val.slice(pos + 1);
  // ghost 补全：当前高亮建议以输入为前缀时，在行尾灰色显示剩余部分
  const sg = suggestState.items[suggestState.sel];
  const raw = isAct ? termInputEl().value : val;
  line._ghost.textContent =
    suggestState.open && sg && sg.cmd.toLowerCase().startsWith(raw.trim().toLowerCase()) && raw.trim()
      ? sg.cmd.slice(raw.trim().length)
      : "";
}

function renderTermStatus() {
  const s = activeSession();
  const bar = $("term-status");
  $("btn-term-kill").classList.toggle("hidden", !(s && s.running));
  $("btn-term-clear").disabled = !s;
  $("term-input").disabled = !s;
  // 类型快速切换：无会话禁用；执行中禁用（term_update 要求先中断）
  const ks = $("term-kind-switch");
  ks.disabled = !s || !!s.running;
  if (s && ks.value !== s.kind) ks.value = s.kind;
  // 管理员模式复选框：跟随当前会话状态；执行中禁止切换
  const ev = $("term-elev");
  ev.disabled = !s || !!s.running;
  if (s && ev.checked !== s.elevated) ev.checked = s.elevated;
  // 信息行（随 poll 刷新，cd 后工作目录实时跟进）
  if (s) {
    const wd = s.workdir || "（默认目录）";
    const elevTag = s.elevated ? " · 🛡 管理员" : "";
    $("term-info").textContent = `${s.name} · ${s.kind.toUpperCase()}${elevTag} · ${wd} · 已执行 ${s.exec_count} 条命令`;
    $("term-info").title = $("term-info").textContent;
  } else {
    $("term-info").textContent = "";
  }
  // 全部会话的内联输入行刷新（提示符 / 执行中态）
  for (const sid of termState.bufs.keys()) syncInline(sid);
  if (!s) {
    bar.hidden = true;
    return;
  }
  bar.hidden = false;
  if (s.running) {
    const secs = Math.max(0, Math.floor((Date.now() - s.running.started_ms) / 1000));
    bar.className = "term-status run";
    bar.textContent = s.elevated
      ? `● 执行中（管理员权限）：${s.running.command}（PID ${s.running.pid} · ${secs}s）—— 提权进程不受应用控制，无法 Ctrl+C 或强制终止，请等待其自然结束`
      : `● 执行中：${s.running.command}（PID ${s.running.pid} · ${secs}s）—— Ctrl+C 优雅中断（触发退出钩子），「■ 中断」强制终止`;
    $("btn-term-kill").title = s.elevated
      ? "尝试强制终止（管理员权限进程可能拒绝普通权限应用的终止请求）"
      : "终止正在执行的命令（整棵进程树）";
  } else if (s.last) {
    const st = s.last;
    const dur = st.ms >= 1000 ? `${(st.ms / 1000).toFixed(1)}s` : `${st.ms}ms`;
    if (st.state === "success") {
      bar.className = "term-status ok";
      bar.textContent = `✔ 已完成 · 退出码 0 · 耗时 ${dur}`;
    } else if (st.state === "killed") {
      bar.className = "term-status kill";
      bar.textContent = `■ 已终止${st.exit_code != null ? ` · 退出码 ${st.exit_code}` : ""} · 耗时 ${dur}`;
    } else {
      bar.className = "term-status err";
      bar.textContent = `✘ 失败 · 退出码 ${st.exit_code != null ? st.exit_code : "未知"} · 耗时 ${dur}`;
    }
  } else {
    bar.hidden = true;
  }
}

// ---------------- ANSI 转义序列解析 ----------------
// npm/vite/PowerShell 等工具输出 ANSI 转义序列（颜色/加粗/光标控制）。
// 渲染策略：SGR（\x1b[...m）转成带样式的 span 还原彩色输出；
// 其余控制序列（光标移动、OSC 标题等）直接剥离——行式输出下无意义。

const ANSI_BASE16 = [
  "#3f3f3f", "#f14c4c", "#23d18b", "#f5c542",
  "#3b8eea", "#d670d6", "#29b8db", "#e0e0e0",
  "#7f7f7f", "#ff6b6b", "#4be3a0", "#ffd76e",
  "#5ea9ff", "#e68ee6", "#4fd6e8", "#ffffff",
];
const ANSI_FG = {
  30: "#3f3f3f", 31: "#f14c4c", 32: "#23d18b", 33: "#f5c542",
  34: "#3b8eea", 35: "#d670d6", 36: "#29b8db", 37: "#e0e0e0",
  90: "#7f7f7f", 91: "#ff6b6b", 92: "#4be3a0", 93: "#ffd76e",
  94: "#5ea9ff", 95: "#e68ee6", 96: "#4fd6e8", 97: "#ffffff",
};
const ANSI_BG = {
  40: "#2d2d2d", 41: "#7a2b2b", 42: "#1d5c3f", 43: "#7a6420",
  44: "#254d8a", 45: "#6e3a6e", 46: "#1d5c66", 47: "#5a5a5a",
  100: "#4a4a4a", 101: "#9a3d3d", 102: "#2d7d58", 103: "#9a8230",
  104: "#3a6ab0", 105: "#8f4f8f", 106: "#2d7d8a", 107: "#8a8a8a",
};

// xterm 256 色（16 基色 + 6×6×6 立方 + 24 级灰度）→ CSS 颜色
function ansi256(n) {
  n |= 0;
  if (n < 16) return ANSI_BASE16[n];
  if (n < 232) {
    const v = n - 16;
    const c = (x) => (x === 0 ? 0 : x * 40 + 55);
    return `rgb(${c((v / 36) | 0)},${c(((v / 6) | 0) % 6)},${c(v % 6)})`;
  }
  const g = 8 + (n - 232) * 10;
  return `rgb(${g},${g},${g})`;
}

// 解析一段 SGR 参数（"1;32" / "38;5;196" / "38;2;10;200;80"），更新渲染状态
function ansiApplySgr(params, st) {
  const arr = (params || "").split(";").map((s) => {
    const n = parseInt(s, 10);
    return Number.isNaN(n) ? 0 : n;
  });
  let i = 0;
  while (i < arr.length) {
    const p = arr[i];
    if (p === 0) {
      st.fg = st.bg = null;
      st.bold = st.dim = st.italic = st.underline = false;
    } else if (p === 1) st.bold = true;
    else if (p === 2) st.dim = true;
    else if (p === 3) st.italic = true;
    else if (p === 4) st.underline = true;
    else if (p === 22) { st.bold = st.dim = false; }
    else if (p === 23) st.italic = false;
    else if (p === 24) st.underline = false;
    else if (p >= 30 && p <= 37) st.fg = ANSI_FG[p];
    else if (p === 39) st.fg = null;
    else if (p >= 40 && p <= 47) st.bg = ANSI_BG[p];
    else if (p === 49) st.bg = null;
    else if (p >= 90 && p <= 97) st.fg = ANSI_FG[p];
    else if (p >= 100 && p <= 107) st.bg = ANSI_BG[p];
    else if (p === 38 || p === 48) {
      // 扩展色：38;5;n（256 色）/ 38;2;r;g;b（真彩）
      let color = null;
      if (arr[i + 1] === 5) color = ansi256(arr[i + 2]);
      else if (arr[i + 1] === 2) color = `rgb(${arr[i + 2] || 0},${arr[i + 3] || 0},${arr[i + 4] || 0})`;
      if (color) { if (p === 38) st.fg = color; else st.bg = color; }
      i += arr[i + 1] === 5 ? 2 : 4;
    }
    i++;
  }
}

const TERM_BG_RGB = [12, 12, 12]; // #0c0c0c
const TERM_DEFAULT_FG_RGB = [204, 204, 204]; // #cccccc

// CSS 颜色 → [r,g,b]（本文件产出的颜色只有 #rrggbb 与 rgb(r,g,b) 两种形态）
function parseColorToRgb(c) {
  if (!c) return null;
  if (c[0] === "#") {
    const h = c.slice(1);
    if (h.length === 3) return [0, 1, 2].map((i) => parseInt(h[i] + h[i], 16));
    return [0, 1, 2].map((i) => parseInt(h.slice(i * 2, i * 2 + 2), 16));
  }
  const m = c.match(/^rgb\((\d+),\s*(\d+),\s*(\d+)\)$/);
  return m ? [+m[1], +m[2], +m[3]] : null;
}

// 终端文字有效色合成 + 可读性钳制：
// 1) dim（SGR 2）按 65% 前景混入 35% 终端底色——与旧 opacity:0.65 观感一致，但可参与钳制判断；
// 2) 无显式背景色且合成结果过暗（均亮度 < 120）时等比提亮。ConPTY 会把 faint 重编码为
//    #666666 一类的真彩暗灰（实测 = 默认前景 #cccccc 的一半），在 #0c0c0c 底上几乎不可见；
//    钳制后回到可读暗灰，等比缩放保留色相，不影升正常颜色（#cccccc、#7f7f7f 均不触发）。
function termFgColor(fg, dim, hasBg) {
  let [r, g, b] = parseColorToRgb(fg) || TERM_DEFAULT_FG_RGB;
  if (dim) {
    r = 0.65 * r + 0.35 * TERM_BG_RGB[0];
    g = 0.65 * g + 0.35 * TERM_BG_RGB[1];
    b = 0.65 * b + 0.35 * TERM_BG_RGB[2];
  }
  const lum = (r + g + b) / 3;
  if (!hasBg && lum > 0 && lum < 120) {
    const k = 120 / lum;
    r *= k; g *= k; b *= k;
  }
  return `rgb(${Math.round(r)}, ${Math.round(g)}, ${Math.round(b)})`;
}

function ansiStyleSpan(st) {
  const s = document.createElement("span");
  if (st.bg) s.style.backgroundColor = st.bg;
  if (st.fg || st.dim) s.style.color = termFgColor(st.fg, st.dim, !!st.bg);
  if (st.bold) s.style.fontWeight = "600";
  if (st.italic) s.style.fontStyle = "italic";
  if (st.underline) s.style.textDecoration = "underline";
  return s;
}

const ANSI_CSI_RE = /\x1b\[([0-9;:<=>?]*)([\x20-\x2f]*)([\x40-\x7e])/g;
const ANSI_OSC_RE = /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g; // OSC（窗口标题等）
const ANSI_MISC_RE = /\x1b[@-Z\\-_]/g; // 其余单字符转义（\x7 也归入不可见清理）

// ANSI 文本 → DocumentFragment（SGR 样式 span + 纯文本节点）。
// span 延迟创建：仅当有文本要放入时才建，避免连续转义序列产生空 span。
function ansiToFragment(text) {
  text = text.replace(ANSI_OSC_RE, "").replace(ANSI_MISC_RE, "");
  const frag = document.createDocumentFragment();
  const st = { fg: null, bg: null, bold: false, dim: false, italic: false, underline: false };
  let span = null;
  const put = (t) => {
    if (!span) { span = ansiStyleSpan(st); frag.appendChild(span); }
    span.appendChild(document.createTextNode(t));
  };
  let last = 0, m;
  ANSI_CSI_RE.lastIndex = 0;
  while ((m = ANSI_CSI_RE.exec(text))) {
    if (m.index > last) put(text.slice(last, m.index));
    last = ANSI_CSI_RE.lastIndex;
    if (m[3] === "m") {
      ansiApplySgr(m[1].replace(/:/g, ";"), st);
      span = null; // 样式已变：下一段文本开新 span
    }
    // 非 SGR 的 CSI（光标移动等）直接丢弃
  }
  if (last < text.length) put(text.slice(last));
  return frag;
}

// ---------------- 输出追加 ----------------

// 行文本剥离全部转义序列后是否还有可见字符。
// 纯转义的快照（如 ConPTY 残留的属性复位 \x1b[0m）渲染为空——不能用它替换正在展示的
// 进度行（否则闪现即消失），也不能追加成空节点。text === "" 视为有意的空行，不受影响。
// 剥离全部转义序列后是否还有内容（含纯空格——空格是真实的空显示行，不能丢弃）。
// 返回 false 表示纯转义/空串：cr 行（或非空原文）渲染后无可见内容，不参与追加/替换
function ansiHasVisible(text) {
  const s = text
    .replace(ANSI_CSI_RE, "")
    .replace(ANSI_OSC_RE, "")
    .replace(ANSI_MISC_RE, "");
  return s.length > 0;
}

function appendTermLines(sid, lines) {
  if (!lines || !lines.length) return;
  const seen = termState.lastSeq.get(sid) || 0;
  const fresh = lines.filter((l) => l.seq > seen);
  if (!fresh.length) return;
  termState.lastSeq.set(sid, fresh[fresh.length - 1].seq);
  const buf = getBuf(sid);
  const at = buf._inline; // 新输出插在内联输入行之前，输入行永远垫底
  for (const l of fresh) {
    // 纯转义内容：跳过（空串 cr=false 是有意空行，照常追加）
    if (!ansiHasVisible(l.text) && (l.cr || l.text !== "")) continue;
    const cls = "term-line" + (l.stream === "err" ? " err" : l.stream === "sys" ? " sys" : "");
    // \r 原地刷新（进度条/构建进度单行更新）：替换最后一行输出节点而非追加。
    // sys 行不参与替换（后端注入消息不能被吞掉），退化为追加新行
    if (l.cr && buf._lastLine && !buf._lastLine.classList.contains("sys")) {
      buf._lastLine.className = cls;
      buf._lastLine.replaceChildren(ansiToFragment(l.text));
      continue;
    }
    const d = document.createElement("div");
    d.className = cls;
    d.appendChild(ansiToFragment(l.text));
    buf.insertBefore(d, at);
    buf._lastLine = d; // 记录最后一行输出节点，供后续 cr 快照原位替换
  }
  while (buf.childElementCount > TERM_MAX_NODES) buf.removeChild(buf.firstChild);
  if (sid === termState.active && $("term-autoscroll").checked && termCardVisible()) {
    const out = $("term-out");
    out.scrollTop = out.scrollHeight;
    termState.scrollPos.set(sid, out.scrollTop); // 自动滚底同步进位置记忆，切换标签后按底部恢复
  }
  // 终端页隐藏期间的新输出：不滚动也不写记忆（隐藏时 scrollTop 恒为 0，
  // 写入会覆盖真实位置；切回时按离开时视口原位恢复）
}

// 用户滚动输出区时实时记忆当前会话的视口位置（切换标签后据此原位恢复）；
// 终端页隐藏时不记录（隐藏子树内 scrollTop 恒为 0，记录会覆盖真实位置）
$("term-out").addEventListener("scroll", () => {
  if (termState.active != null && termCardVisible()) saveTermScroll(termState.active);
});

async function backfill(sid) {
  if (termState.inited.has(sid)) return;
  termState.inited.add(sid);
  try {
    const r = await invoke("term_read", { id: sid, since: 0 });
    appendTermLines(sid, r.lines);
  } catch (_) { /* 会话可能已被关闭 */ }
}

// ---------------- 数据轮询 ----------------

let termPolling = false;
const runPrevRunning = new Map(); // sid -> 上一轮 poll 的执行中状态（检测命令结束沿）
async function pollTerm() {
  if (termPolling) return;
  termPolling = true;
  try {
    const list = await invoke("term_list");
    // 执行→空闲转换检测：命令刚结束的会话把历史游标复位到末位，
    // 保证结束后首次 ↑ 命中最新一条历史（含刚执行完的命令），不受执行期间任何操作影响
    for (const s of list) {
      if (runPrevRunning.get(s.id) && !s.running) {
        termState.histPos.set(s.id, (termState.hist.get(s.id) || []).length);
      }
      runPrevRunning.set(s.id, !!s.running);
    }
    for (const k of runPrevRunning.keys()) {
      if (!list.some((x) => x.id === k)) runPrevRunning.delete(k); // 会话已删除，清理
    }
    termState.sessions = list;
    for (const s of list) backfill(s.id); // 新会话历史回放（含事件早于回放的增量，seq 去重）
    if (termState.active == null || !list.some((s) => s.id === termState.active)) {
      termState.active = list.length ? list[list.length - 1].id : null;
      switchTermView();
    }
    renderTermTabs();
    renderTermStatus();
  } catch (_) { /* 后端异常时静默，下轮再试 */ }
  termPolling = false;
}

// ---------------- 动作 ----------------

// ---------------- 命令智能补全（频次 + 近因评分，localStorage 持久化跨会话复用） ----------------

const CMDHIST_KEY = "sp_term_cmdhist_v1";
const CMDHIST_MAX = 500;
// 冷启动内置常用命令（评分低于任何用户历史，仅历史不足时可见）
const COMMON_CMDS = [
  "npm run dev", "npm install", "npm run build", "git status", "git pull",
  "git push", "git add .", "git commit", "cargo build", "cargo run",
  "cargo tauri dev", "dir", "python --version", "pip install",
];

let cmdHist = (() => {
  try { return new Map(JSON.parse(localStorage.getItem(CMDHIST_KEY) || "[]")); }
  catch { return new Map(); }
})();

function saveCmdHist() {
  try { localStorage.setItem(CMDHIST_KEY, JSON.stringify([...cmdHist])); } catch { /* 隐私模式等：忽略 */ }
}

// 记录一条命令执行（全局，跨会话/跨应用重启）：频次 +1、刷新最近使用时间
function recordCmd(cmd) {
  const cur = cmdHist.get(cmd) || { count: 0, last: 0 };
  cur.count += 1;
  cur.last = Date.now();
  cmdHist.delete(cmd); // Map 保插入序：重新插入 = 最近使用沉底
  cmdHist.set(cmd, cur);
  while (cmdHist.size > CMDHIST_MAX) cmdHist.delete(cmdHist.keys().next().value);
  saveCmdHist();
}

// 热度评分：频次 × 近因衰减（半衰期 7 天）——高频 + 常用优先
function cmdHeat(entry) {
  const days = (Date.now() - entry.last) / 86400000;
  return entry.count * Math.pow(0.5, days / 7);
}

// 模糊匹配：前缀(100) > 子串(60) > 子序列(30)；连续命中与单词边界额外加分；不命中返回 -1
function fuzzyScore(input, cmd) {
  if (!input) return 0;
  const i = input.toLowerCase(), c = cmd.toLowerCase();
  let base;
  if (c.startsWith(i)) base = 100;
  else if (c.includes(i)) base = 60;
  else {
    // 子序列匹配（fzf 风格）
    let pos = 0, streak = 0, best = 0, boundary = 0;
    for (let k = 0; k < c.length && pos < i.length; k++) {
      if (c[k] === i[pos]) {
        pos++; streak++;
        if (k === 0 || /[\s\-_/\\:.]/.test(c[k - 1])) boundary++; // 单词边界命中
        best = Math.max(best, streak);
      } else streak = 0;
    }
    if (pos < i.length) return -1;
    base = 30 + Math.min(best, 10) + boundary * 2;
  }
  return base;
}

const suggestState = { items: [], sel: 0, open: false };

// 计算建议：历史按 匹配分 + 热度 排序；输入为空时展示高频常用
function computeSuggestions() {
  const val = termInputEl().value.trim();
  // 未输入任何内容：无建议（面板保持隐藏），不主动罗列历史/常用命令
  if (!val) {
    suggestState.items = [];
    suggestState.sel = 0;
    return;
  }
  const entries = [...cmdHist.entries()].map(([cmd, e]) => ({ cmd, heat: cmdHeat(e) }));
  const list = [];
  for (const { cmd, heat } of entries) {
    const m = fuzzyScore(val, cmd);
    if (m >= 0) list.push({ cmd, score: m * 1000 + heat }); // 匹配等级主导，同级比热度
  }
  // 内置常用命令兜底（仅前缀/子串命中，排历史之后）
  for (const cmd of COMMON_CMDS) {
    if (!entries.some((e) => e.cmd === cmd) && fuzzyScore(val, cmd) >= 60) {
      list.push({ cmd, score: fuzzyScore(val, cmd) });
    }
  }
  // 完全匹配的候选项剔除：已敲完整条命令时无补全价值，面板随之隐藏（剩余更长候选仍可继续补全）
  const list2 = list.filter((it) => it.cmd.toLowerCase() !== val.toLowerCase());
  list2.sort((a, b) => b.score - a.score || a.cmd.localeCompare(b.cmd));
  suggestState.items = list2.slice(0, 8);
  suggestState.sel = 0;
}

// 建议面板 DOM（常驻 #term-card，动态定位到输入行下方）
function suggestPanel() {
  let p = $("term-suggest");
  if (!p) {
    p = document.createElement("div");
    p.className = "term-suggest";
    p.id = "term-suggest";
    $("term-card").appendChild(p);
  }
  return p;
}

function renderSuggest() {
  const panel = suggestPanel();
  const s = activeSession();
  const val = termInputEl().value;
  const show = sugShouldShow(val) && suggestState.items.length > 0;
  suggestState.open = show;
  panel.classList.toggle("open", show);
  if (!show) return;
  panel.innerHTML = "";
  const hl = val.trim().toLowerCase();
  suggestState.items.forEach((it, idx) => {
    const d = document.createElement("div");
    d.className = "term-suggest-item" + (idx === suggestState.sel ? " active" : "");
    const c = document.createElement("span");
    c.className = "sg-cmd";
    // 前缀命中部分高亮
    if (hl && it.cmd.toLowerCase().startsWith(hl)) {
      const h = document.createElement("span");
      h.className = "sg-hl";
      h.textContent = it.cmd.slice(0, hl.length);
      c.appendChild(h);
      c.appendChild(document.createTextNode(it.cmd.slice(hl.length)));
    } else c.textContent = it.cmd;
    const meta = document.createElement("span");
    meta.className = "sg-meta";
    const e = cmdHist.get(it.cmd);
    meta.textContent = it.tag || (e ? `×${e.count}` : "常用");
    d.append(c, meta);
    d.addEventListener("mousedown", (ev) => { ev.preventDefault(); acceptSuggestion(it.cmd, false, it.isDir); });
    panel.appendChild(d);
  });
  positionSuggest();
}

// 面板显示条件：会话存在且空闲、非 IME 组合、输入未含未上屏内容异常、面板未被 Esc 关闭
function sugShouldShow(val) {
  const s = activeSession();
  return !!(s && !s.running && !sugHidden && suggestState.items.length);
}
let sugHidden = false; // Esc 关闭后不再自动弹出，直到输入变化

function positionSuggest() {
  const line = activeSession() ? termState.bufs.get(termState.active)?._inline : null;
  if (!line) return;
  const panel = suggestPanel();
  const card = $("term-card");
  const cr = card.getBoundingClientRect();
  // 水平基准 = 块光标位置（跟随输入光标）；块光标是字符格，取其左缘（即上一字符右缘）
  const cRect = line._caret.getBoundingClientRect();
  let left = cRect.left - cr.left;
  const lr = line.getBoundingClientRect();
  const ph = panel.offsetHeight || 0;
  const spaceBelow = cr.bottom - lr.bottom - 4; // 卡片下缘到输入行下缘的可用空间
  const spaceAbove = lr.top - cr.top - 4;
  // 自动翻转：下方放不下且上方空间更大时，弹到光标所在行上方（避免遮挡或截断）
  if (ph > 0 && spaceBelow < ph && spaceAbove > spaceBelow) {
    panel.style.top = Math.max(2, lr.top - cr.top - ph - 2) + "px";
    panel.classList.add("flip");
  } else {
    panel.style.top = lr.bottom - cr.top + 2 + "px";
    panel.classList.remove("flip");
  }
  // 钳制：不超卡片右缘，至少留 4px 边距
  const pw = panel.offsetWidth || 300;
  const maxLeft = cr.width - pw - 4;
  panel.style.left = Math.max(4, Math.min(left, maxLeft)) + "px";
}
// 卡片尺寸随窗口变化 → 已打开的面板立即重定位
window.addEventListener("resize", () => { if (suggestState.open) positionSuggest(); });

// Tab / → / 点击：接受建议（value 替换为建议命令，光标移到末尾）。
// keepSel=true（Tab/↑/↓ 循环）时保持当前选中项不重算排序，否则重算建议。
// isDir=true：补全目标是目录 → 自动追加分隔符（Linux 会话用 /，其余用 \），
// 使片段以 \ 结尾触发「视为目录 → 列出其下级子项」的钻取语义
function acceptSuggestion(cmd, keepSel = false, isDir = false) {
  const inp = termInputEl();
  let value = cmd;
  if (isDir && !/[\\/]$/.test(cmd)) {
    const s = activeSession();
    value += s && s.kind === "sh" ? "/" : "\\";
  }
  inp.value = value;
  if (termState.active != null) {
    termState.draft.set(termState.active, value);
    // 一致性：建议选择后把历史浏览位复位到末位，避免先翻过历史再选建议后，
    // 下次 ↑ 从旧位置继续而漏掉最新一条
    const h = termState.hist.get(termState.active);
    if (h) termState.histPos.set(termState.active, h.length);
  }
  inp.setSelectionRange(value.length, value.length);
  sugHidden = false;
  if (keepSel) { renderSuggest(); syncInline(); }
  else { refreshSuggest(); }
  focusTermInput();
}

// 循环移动待选项（dir=1 Tab 向下 / Shift+Tab 或 ↑ 向上），选中项同步回输入行（ghost 跟随）
function moveSuggestSel(dir) {
  if (!suggestState.items.length) return false;
  const n = suggestState.items.length;
  suggestState.sel = (suggestState.sel + dir + n) % n;
  const it = suggestState.items[suggestState.sel];
  acceptSuggestion(it.cmd, true, it.isDir);
  return true;
}

// 输入变化后重算建议并渲染（ghost 由 syncInline 读取 suggestState 渲染）
function refreshSuggest() {
  const val = termInputEl().value;
  dirSuggestTick++; // 任何刷新都使在途的目录提示结果作废（陈旧防护）
  // cd 类命令：历史建议让位于下级目录提示（仅目录），等异步结果渲染
  if (CD_RE.test(val)) {
    suggestState.items = [];
    suggestState.open = false;
    renderSuggest();
    syncInline();
    maybePathSuggest(val, true);
    return;
  }
  // 路径上下文（.\src\、~、盘符开头，或 ls/cp/mv 等文件操作命令的参数位）：
  // 同时列出目录与文件，与其他命令保持一致的列举逻辑
  if (isPathContext(val)) {
    suggestState.items = [];
    suggestState.open = false;
    renderSuggest();
    syncInline();
    maybePathSuggest(val, false);
    return;
  }
  computeSuggestions();
  renderSuggest();
  syncInline();
}

// ---------------- 路径补全（cd 类命令 + 通用路径上下文） ----------------

const CD_RE = /^\s*(cd|chdir|set-location|sl)(?:\s+(.*))?\s*$/i;
// 文件操作类命令：其参数位与 cd 一样按路径补全，但目录与文件都列（dirsOnly=false）
const FILE_OP_RE = /^\s*(ls|dir|gci|get-childitem|cp|copy|copy-item|mv|move|move-item|rm|del|erase|ri|remove-item|cat|type|gc|get-content|mkdir|md|rmdir|rd|pushd|popd|test-path|code|notepad|start|ii|invoke-item)(?=\s|$)/i;

let dirSuggestTick = 0;

// 取输入行最后一个空白分隔的 token（可能为空串）
function lastToken(val) {
  const m = val.match(/([^\s]*)$/);
  return m ? m[1] : "";
}

// 最后一个 token 是否为路径样式：含路径分隔符、~ 开头或盘符开头（如 .\src、D:\w、~）
function pathLikeToken(tok) {
  return /[\\/]/.test(tok) || tok.startsWith("~") || /^[a-zA-Z]:/.test(tok);
}

// 判定当前输入是否处于「路径补全上下文」：
// - 最后 token 本身是路径样式（裸路径输入，如 `.\`、`.\sr`、`D:\`）
// - 或是文件操作类命令且已进入参数位（命令词后出现过空格，如 `ls `、`cp .\a`）
function isPathContext(val) {
  const tok = lastToken(val);
  if (pathLikeToken(tok)) return true;
  if (!FILE_OP_RE.test(val)) return false;
  // 参数位判定：输入含空白（尾部空格的空 token 也算，如 `ls ` → 列工作目录全部子项）
  return /\s/.test(val) && !/^\s+$/.test(val);
}

// cd 命令前缀重建：保留用户已敲的路径分隔（"cd " → "cd src"；"cd .\sr" → "cd .\src"）
function cdPrefix(cmdWord, fragRaw) {
  const sep = Math.max(fragRaw.lastIndexOf("\\"), fragRaw.lastIndexOf("/"));
  return sep >= 0 ? cmdWord + " " + fragRaw.slice(0, sep + 1) : cmdWord + " ";
}

// 异步拉取路径候选作为建议项（输错/无会话/执行中静默放弃）。
// dirsOnly=true 仅目录（cd 语义）；false 目录+文件都列（📁/📄 区分）。
// 后端规则：片段以 \ 或 / 结尾 → 视为目录本身，列出其全部子项
function maybePathSuggest(val, dirsOnly) {
  const s = activeSession();
  if (!s || s.running) return;
  let fragRaw = "";
  let base = "";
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
      // 完全匹配的候选项剔除（与命令建议规则一致：已敲完整名时无补全价值；
      // 想继续钻取子目录可再敲一个 \，或经 Tab 接受目录候选时自动追加）
      const fragL = fragRaw.trim().toLowerCase();
      suggestState.items = entries
        .filter((e) => e.name.toLowerCase() !== fragL)
        .map((e, i) => ({
          cmd: base + e.name,
          isDir: e.is_dir,
          score: 9000 - i, // 后端已按 目录优先→前缀命中→包含命中→字典序 排序，保序
          tag: e.is_dir ? "📁" : "📄",
        }));
      suggestState.sel = 0;
      sugHidden = false;
      renderSuggest();
      syncInline();
    })
    .catch(() => {});
}

// ---------------- 历史（每会话） ----------------

function pushHist(sid, cmd) {
  const h = termState.hist.get(sid) || [];
  if (h[h.length - 1] !== cmd) h.push(cmd);
  while (h.length > 200) h.shift();
  termState.hist.set(sid, h);
  termState.histPos.set(sid, h.length);
}

function histNav(sid, dir) {
  // 防御性守卫：会话执行中一律拒绝（执行结束后游标由 pollTerm 复位，见 runPrevRunning）
  const sRun = termState.sessions.find((x) => x.id === sid);
  if (sRun && sRun.running) return;
  const h = termState.hist.get(sid) || [];
  if (!h.length) return;
  hideSuggest(); // ↑/↓ 浏览历史时关闭补全面板（两套导航互不打架）
  let pos = termState.histPos.get(sid) ?? h.length;
  // 离开草稿位（末位）前保存正在编辑的内容：真实 shell 语义——回到末位恢复草稿
  if (pos === h.length) termState.draft.set(sid, termInputEl().value);
  pos = Math.max(0, Math.min(h.length, pos + dir));
  termState.histPos.set(sid, pos);
  termInputEl().value = pos === h.length ? (termState.draft.get(sid) || "") : h[pos];
  syncInline(sid);
}

// 关闭补全面板（Esc / 历史导航 / 执行中）
function hideSuggest() {
  suggestState.items = [];
  suggestState.open = false;
  suggestPanel().classList.remove("open");
  syncInline();
}

async function runCmd() {
  const s = activeSession();
  if (!s) {
    toast("请先新建/选择终端会话", true);
    return;
  }
  const cmd = termInputEl().value.trim();
  if (!cmd) return;
  if (s.running) {
    toast("上一条命令仍在执行中，可「中断」后再提交", true);
    return;
  }
  try {
    await invoke("term_submit", { id: s.id, command: cmd });
    pushHist(s.id, cmd);
    recordCmd(cmd); // 全局命令频次记录（localStorage 持久化，供智能补全）
    termInputEl().value = "";
    termState.draft.set(s.id, "");
    termState.histPos.set(s.id, (termState.hist.get(s.id) || []).length);
    hideSuggest(); // 提交后收起建议面板（清空的输入行无需补全）
    syncInline(s.id);
    pollTerm(); // 立即刷新执行中状态；命令回显由后端 sys 行流式推送
  } catch (e) {
    toast(String(e), true);
  }
}

async function killCmd() {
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

// Ctrl+C 软中断：向命令进程树发送 CTRL_C_EVENT（SIGINT 语义），
// 前台进程优雅退出并触发退出钩子；后端第二次收到升级为硬杀
async function ctrlC() {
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

function cleanupSession(s) {
  const buf = termState.bufs.get(s.id);
  if (buf) buf.remove();
  termState.bufs.delete(s.id);
  termState.lastSeq.delete(s.id);
  termState.inited.delete(s.id);
  termState.hist.delete(s.id);
  termState.draft.delete(s.id);
  termState.scrollPos.delete(s.id);
  if (termState.active === s.id) termState.active = null;
  hideSuggest(); // 会话关闭：建议面板随之收起
  window.closeTermTabFor?.(s.id); // 该会话的顶部标签页随之关闭
  pollTerm();
}

async function closeSession(s) {
  try {
    await invoke("term_remove", { id: s.id });
    cleanupSession(s);
  } catch (e) {
    toast(String(e), true);
  }
}

// 关闭终端标签 = 结束会话（app.js closeTab 调用）。
// bufs 已删说明走的是 closeSession 路径，跳过以防重复 term_remove
window.closeTermSessionFor = async (sid) => {
  const s = termState.sessions.find((x) => x.id === sid);
  if (!s || !termState.bufs.has(sid)) return;
  try {
    await invoke("term_remove", { id: sid });
    cleanupSession(s);
  } catch (_) { /* 会话可能已被移除 */ }
};

// ---------------- 事件与入口 ----------------

/// 项目终端：每次点击都新建一个终端会话（不复用/不覆盖已有会话），开独立顶部标签页。
/// 起始目录 = 项目工作空间；类型取设置项「默认终端类型」；名称用项目名便于辨认。
async function openProjectTerminal(pid) {
  const proj = state.projects.find((p) => p.id === pid);
  if (!proj) return;
  if (!proj.workdir) {
    toast("该项目未绑定工作空间，请先在「编辑项目」中设置", true);
    return;
  }
  try {
    const s = await invoke("term_create", {
      name: proj.name,
      kind: state.settings?.term_default_kind || "cmd",
      workdir: proj.workdir,
    });
    await pollTerm(); // 快照先到位，标签激活即可渲染会话视图
    openTermTab(s.id);
    focusTermInput();
    toast(`已新开项目终端：${s.name}（${s.workdir}）`, false);
  } catch (e) {
    toast(String(e), true);
  }
}

// 侧栏「打开终端」：每次点击新建一个终端会话并开独立标签页（不复用已有会话）。
// 名称留空由后端自动命名（终端 N）；类型取设置项「默认终端类型」；目录留空用默认目录。
$("btn-term").addEventListener("click", async () => {
  try {
    const s = await invoke("term_create", {
      name: "",
      kind: state.settings?.term_default_kind || "cmd",
      workdir: "",
    });
    await pollTerm(); // 快照先到位，标签激活即可渲染会话视图
    openTermTab(s.id);
    focusTermInput();
  } catch (e) {
    toast(String(e), true);
  }
});
$("btn-term-clear").addEventListener("click", async () => {
  const s = activeSession();
  if (!s) return;
  try {
    await invoke("term_clear", { id: s.id });
    // 清空输出但保留内联输入行（草稿与光标不丢）
    const buf = termState.bufs.get(s.id);
    if (buf) {
      const keep = buf._inline;
      buf.innerHTML = "";
      if (keep) buf.appendChild(keep);
      buf._lastLine = null; // 清屏后无输出行可替换，cr 快照退化为追加
    }
  } catch (e) {
    toast(String(e), true);
  }
});
$("btn-term-kill").addEventListener("click", killCmd);

// 管理员模式切换：作用于当前会话（执行中禁切；失败回显原状态）
$("term-elev").addEventListener("change", async (e) => {
  const s = activeSession();
  if (!s || s.running) {
    e.target.checked = !e.target.checked;
    return;
  }
  try {
    await invoke("term_set_elevated", { id: s.id, on: e.target.checked });
    toast(
      e.target.checked
        ? "已开启管理员模式：本会话后续命令将触发 UAC 提权（取消授权则命令不执行）"
        : "已关闭管理员模式：后续命令恢复普通权限",
      false,
    );
    pollTerm(); // 刷新会话状态 + 系统提示行
  } catch (err) {
    toast(String(err), true);
    e.target.checked = !e.target.checked;
  }
});

// 类型快速切换：热切换当前会话终端类型（保留名称/目录/输出历史），执行中不可切
$("term-kind-switch").addEventListener("change", async (e) => {
  const s = activeSession();
  if (!s || s.running) return;
  try {
    await invoke("term_update", { id: s.id, name: s.name, kind: e.target.value, workdir: s.workdir });
    toast(`终端类型已切换为 ${e.target.options[e.target.selectedIndex].text}，历史已保留`, false);
    pollTerm();
  } catch (err) {
    toast(String(err), true);
    e.target.value = s.kind; // 失败回显原类型
  }
});
// IME 组合中（e.isComposing / keyCode 229）的 Enter 是「选字」，不触发执行——中文输入不误发
function composing(e) {
  return e.isComposing || e.keyCode === 229;
}
// 输入框/多行区有没有选中文字（有选区时 Ctrl+C 放行给复制）
function hasSelection(el) {
  return el.selectionStart != null && el.selectionEnd != null && el.selectionStart !== el.selectionEnd;
}
// 终端热键：Ctrl+C 无选区时 —— 执行中→发送 Ctrl+C 信号（SIGINT 语义，触发进程退出钩子；
// 再次 Ctrl+C 升级硬杀）；空闲→清空当前输入行（真实终端 ^C 观感）；Ctrl+L 清屏
function termHotkeys(e) {
  if (composing(e) || !e.ctrlKey || e.shiftKey || e.altKey) return false;
  const k = e.key.toLowerCase();
  if (k === "c") {
    // 真实终端语义：输出区有选中文本 → Ctrl+C = 复制选区，不当中断信号
    const outSel = String(window.getSelection?.() || "");
    if (outSel && !hasSelection(termInputEl())) {
      e.preventDefault();
      navigator.clipboard?.writeText(outSel).catch(() => {});
      return true;
    }
    if (!hasSelection(termInputEl())) {
      e.preventDefault();
      const s = activeSession();
      if (s && s.running) {
        ctrlC(); // 软信号优先：与真实 PowerShell Ctrl+C 行为一致
      } else {
        termInputEl().value = "";
        if (termState.active != null) termState.draft.set(termState.active, "");
        syncInline();
      }
      return true;
    }
    return false; // 输入框自身有选区 → 放行浏览器复制
  }
  if (k === "l") {
    e.preventDefault();
    $("btn-term-clear").click();
    return true;
  }
  return false;
}
$("term-input").addEventListener("keydown", (e) => {
  if (termHotkeys(e)) return;
  if (composing(e)) return;
  if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
    e.preventDefault();
    runCmd();
  } else if (e.key === "Tab") {
    // Tab 优先级：有激活的补全建议 → 确认当前选中项（不切换待选项）；
    // 无建议 → 原有行为（弹出/刷新建议：空输入展示常用列表，有输入匹配首条）
    e.preventDefault();
    if (suggestState.open && suggestState.items.length) {
      const it = suggestState.items[suggestState.sel];
      acceptSuggestion(it.cmd, false, it.isDir); // 目录候选 → 追加 \ 钻取其子级
      return;
    }
    refreshSuggest(); // 空输入展示常用列表；有输入时匹配候选项
    if (suggestState.items.length && termInputEl().value.trim()) {
      const it = suggestState.items[suggestState.sel];
      acceptSuggestion(it.cmd, false, it.isDir); // 有匹配 → 直接补全首条
    }
  } else if (e.key === "ArrowRight" && suggestState.open) {
    // → 仅在光标位于行尾时接受 ghost 补全，否则放行移动光标
    const inp = termInputEl();
    if (inp.selectionStart === inp.value.length && inp.value.trim()) {
      e.preventDefault();
      const it = suggestState.items[suggestState.sel];
      acceptSuggestion(it.cmd, false, it.isDir);
    }
  } else if (e.key === "Escape" && suggestState.open) {
    e.preventDefault();
    sugHidden = true;
    hideSuggest();
  } else if (e.key === "ArrowUp") {
    e.preventDefault();
    // 执行中：↑/↓ 不导航历史（内联行渲染在流式输出尾部，改写会与输出滚动视觉冲突；
    // 且污染历史游标导致命令结束后 ↑ 命中错位）——按键不生效，输入行保持原样
    const sCur = activeSession();
    if (termState.active == null || (sCur && sCur.running)) return;
    // 仲裁：补全面板打开时 ↑ 在待选项间循环（PSReadLine ListView 语义）；
    // 面板关闭（或 Esc 后）才是历史导航——两套导航同一时刻只生效一套
    if (suggestState.open) moveSuggestSel(-1);
    else histNav(termState.active, -1);
  } else if (e.key === "ArrowDown") {
    e.preventDefault();
    const sCur = activeSession();
    if (termState.active == null || (sCur && sCur.running)) return;
    if (suggestState.open) moveSuggestSel(1);
    else histNav(termState.active, 1);
  }
});

// IME 组字期间不弹建议（组字串参与匹配会持续闪烁误提示）；上屏后恢复
termInputEl().addEventListener("compositionstart", () => { sugHidden = true; hideSuggest(); });
termInputEl().addEventListener("compositionend", () => { sugHidden = false; refreshSuggest(); });

// ---------------- 多行粘贴：逐行排队执行 ----------------
// 单行 <input> 粘贴多行文本时浏览器会把换行折叠成空格（命令被静默改写成一条错误命令）。
// 拦截含换行的粘贴，按真实 PowerShell 控制台的行为逐行提交执行；单行（仅末尾带换行）回填输入框。
function waitSessionIdle(sid, maxMs = 300000) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    const tick = async () => {
      try {
        const list = await invoke("term_list");
        const s = list.find((x) => x.id === sid);
        if (!s) return resolve(false); // 会话已被删除 → 中止队列
        if (!s.running) return resolve(true);
      } catch { /* 查询失败按继续等待处理 */ }
      if (Date.now() - t0 >= maxMs) return resolve(false);
      setTimeout(tick, 400);
    };
    tick();
  });
}

termInputEl().addEventListener("paste", (e) => {
  const text = (e.clipboardData || window.clipboardData)?.getData("text") || "";
  if (!/\r?\n/.test(text)) return; // 纯单行：走浏览器默认粘贴
  e.preventDefault();
  const lines = text.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  const inp = termInputEl();
  if (lines.length === 1) {
    // 末尾带换行的单条命令：就地填入输入框，不自动执行（保留用户核对的机会）
    inp.setRangeText(lines[0], inp.selectionStart ?? inp.value.length, inp.selectionEnd ?? inp.value.length, "end");
    inp.dispatchEvent(new Event("input", { bubbles: true }));
    syncInline();
    return;
  }
  const sid = termState.active;
  if (sid == null) return;
  toast(`检测到多行粘贴（${lines.length} 行），将逐行排队执行`, false);
  (async () => {
    let done = 0;
    for (const line of lines) {
      if (!(await waitSessionIdle(sid))) {
        toast("粘贴队列已中止（会话被删除或等待超时）", true);
        return;
      }
      try {
        await invoke("term_submit", { id: sid, command: line });
        pushHist(sid, line); // 与逐行敲入一致，进入 ↑/↓ 历史
        done++;
      } catch (err) {
        if (!String(err).includes("执行中")) {
          toast(`第 ${done + 1} 行提交失败：${String(err)}`, true);
          return;
        }
        // 竞态撞上「上一条还在跑」：等空闲后重试本行（仅一次）
        if (!(await waitSessionIdle(sid))) return;
        try {
          await invoke("term_submit", { id: sid, command: line });
          pushHist(sid, line);
          done++;
        } catch (err2) {
          toast(`第 ${done + 1} 行提交失败：${String(err2)}`, true);
          return;
        }
      }
      // 等本行命令跑完再提交下一行（输出按行天然分组，语义与逐行敲入一致）
      if (!(await waitSessionIdle(sid))) {
        toast("粘贴队列已中止（等待超时或会话被删除）", true);
        return;
      }
    }
    toast(`粘贴队列执行完毕（${done}/${lines.length} 行）`, false);
  })();
});

// 隐藏输入框 → 内联输入行实时同步（键入 / 光标移动 / 选区变化）
termInputEl().addEventListener("input", () => {
  if (termState.active != null) termState.draft.set(termState.active, termInputEl().value);
  sugHidden = false; // 输入变化解除 Esc 抑制
  refreshSuggest();
});
["keyup", "click", "select"].forEach((ev) =>
  termInputEl().addEventListener(ev, () => syncInline())
);
// 输出区滚动时建议面板跟随输入行重新定位
$("term-out").addEventListener("scroll", () => {
  if (suggestState.open) positionSuggest();
});
// 点击输出区任意空白处：就地聚焦输入（有选区时放行，方便复制输出文字）
$("term-out").addEventListener("mouseup", () => {
  const sel = document.getSelection();
  if (!sel || sel.isCollapsed) focusTermInput();
});

// 实时输出推送（含后台会话；切回时靠 buf 保留的历史无缝续显）
listen("term://line", (ev) => {
  const p = ev.payload;
  appendTermLines(p.sid, p.lines);
});
// 命令结束：立即刷新状态（不等下轮轮询）
listen("term://done", () => pollTerm());

setInterval(pollTerm, 1000);
pollTerm();
