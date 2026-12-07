<template>
  <section class="log-card term-card">
    <div class="term-toolbar">
      <span class="term-info" :title="infoText">{{ infoText }}</span>
      <span class="term-spacer"></span>
      <a-select :model-value="sess?.kind || 'cmd'" size="mini" style="width: 110px" :disabled="!sess || sess.running"
                title="切换当前会话的终端类型（立即生效，历史保留）" @change="onKindChange">
        <a-option value="cmd">CMD</a-option>
        <a-option value="powershell">PowerShell</a-option>
        <a-option value="bash">Bash</a-option>
        <a-option value="sh">sh</a-option>
      </a-select>
      <a-checkbox :model-value="elevChecked" :disabled="!sess || sess.running"
                  title="勾选后本会话的命令以管理员权限执行：每条命令触发 UAC 确认（取消授权则命令不执行）；提权进程无法被应用强制终止"
                  @change="onElevChange">🛡 管理员</a-checkbox>
      <a-checkbox v-model="autoscroll">自动滚动</a-checkbox>
      <a-button size="mini" :disabled="!sess" title="清空当前会话输出（保留会话）" @click="clearCmd()">清屏</a-button>
      <a-button v-if="sess?.running" status="danger" size="mini" title="终止正在执行的命令（整棵进程树）"
                @click="killCmd">■ 中断</a-button>
    </div>

    <div ref="outEl" class="log-body term-out" @mouseup="onOutMouseUp" @scroll.passive="onOutScroll">
      <div v-if="!lines.length" class="log-placeholder">（尚无终端会话：点击左侧「⌨」新建）</div>
      <!-- 会话输出流（ANSI SGR token 还原彩色输出） -->
      <div v-for="(l, i) in lines" :key="i" :class="l.cls">
        <span v-for="(tok, j) in l.tokens" :key="j" :style="tok.s">{{ tok.t }}</span>
      </div>
      <!-- 内联输入行：提示符与光标显示在输出流内（真实输入框隐藏承载键入/IME/选区）。
           命令执行中整行隐藏：不显示「下一个命令输入框」，避免用户在任务未结束/未终止时继续输入 -->
      <div v-if="sess && !sess.running" ref="lineEl" class="term-input-line">
        <span class="t-prompt">{{ prompt }}</span>
        <span class="t-text">{{ beforeCaret }}</span>
        <span ref="caretEl" class="t-caret">{{ caretChar }}</span>
        <span class="t-tail">{{ afterCaret }}</span>
        <span class="t-ghost">{{ ghost }}</span>
      </div>
      <input ref="inputEl" class="term-ghost-input" spellcheck="false" autocomplete="off"
             aria-label="终端命令输入" :value="inputVal" :disabled="!sess" :readonly="!!sess?.running" @keydown="onKey" @input="onInput"
             @compositionstart="onComposition(true)" @compositionend="onComposition(false)"
             @keyup="syncCaret" @click="syncCaret" @select="syncCaret" @paste="onPaste" />
    </div>

    <!-- 命令建议面板（定位到输入行/块光标）：按来源分组——常用命令 / 内置命令 / 目录与文件。
         必须 Teleport 到 body 并固定定位：面板留在卡片里会被卡片的 overflow:hidden 裁剪，
         且开合会牵动卡片所在图层的重光栅（打包版 WebView2 下表现为卡片按旧尺寸绘制、
         底部留出空白带）。移出卡片后，提示框的显示/关闭与卡片尺寸、页面高度完全解耦。 -->
    <Teleport to="body">
      <div v-if="showSuggest" ref="panelEl" class="term-suggest open"
           :style="{
             transform: 'translate3d(' + sgLeft + 'px,' + sgTop + 'px,0)',
             maxHeight: sgMaxH + 'px',
             visibility: sgReady ? 'visible' : 'hidden',
           }">
        <template v-for="(it, idx) in suggest.items" :key="it.cmd + ':' + idx">
          <div v-if="groupLabel(idx)" class="sg-group">{{ groupLabel(idx) }}</div>
          <div class="term-suggest-item" :class="{ active: idx === suggest.sel }"
               @mousedown.prevent="acceptSuggestion(it.cmd, false, it.isDir)">
            <span class="sg-cmd">
              <template v-if="hlLen && it.cmd.toLowerCase().startsWith(hlText)">
                <span class="sg-hl">{{ it.cmd.slice(0, hlLen) }}</span>{{ it.cmd.slice(hlLen) }}
              </template>
              <template v-else>{{ it.cmd }}</template>
            </span>
            <span class="sg-meta" :title="it.desc || ''">{{ it.tag || metaOf(it) }}</span>
          </div>
        </template>
      </div>
    </Teleport>

    <div v-if="statusBar" class="term-status" :class="statusBar.cls">{{ statusBar.text }}</div>
  </section>
</template>

<script setup>
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  termState, activeSession, pollTerm, runCmd, killCmd, ctrlC, clearCmd,
  setElevated, updateKind, suggest, refreshSuggest, shouldShowSuggest,
  acceptSuggestion, moveSuggestSel, histNav, markSuggestEscaped,
  pasteLines, bindTermPanelHooks, hideSuggest,
} from "../stores/term.js";
import { store } from "../stores/store.js";
import { invoke } from "../lib/ipc.js";

const props = defineProps({ visible: Boolean });
const sess = computed(() => activeSession());
// 管理员复选框乐观覆盖层：null=跟随后端；true/false=用户点击后的即时意图。
// poll 带回的 elevated 与覆盖值一致时清除（下一节 watch）
const elevOverride = ref(null);
const elevChecked = computed(() => elevOverride.value ?? !!sess.value?.elevated);
watch(
  () => sess.value?.elevated,
  () => { if (elevOverride.value !== null) elevOverride.value = null; },
);
// 输出缓冲原地修改，ref 会在每批追加、覆盖或清屏后触发。取快照让等长更新也能渲染。
const lines = computed(() => termState.bufs.get(termState.active)?.ref.value.slice() ?? []);
const autoscroll = ref(true);
const inputEl = ref(null);
const lineEl = ref(null);
const caretEl = ref(null);
const outEl = ref(null);
const caretPos = ref(0);
const composing = ref(false);

// 隐藏输入框的实时值（draft 为持久层）
const inputVal = computed({
  get: () => {
    const sid = termState.active;
    return sid != null ? termState.draft.get(sid) || "" : "";
  },
  set: (v) => {
    const sid = termState.active;
    if (sid != null) termState.draft.set(sid, v);
  },
});

// ---------------- 内联输入行渲染 ----------------
const prompt = computed(() => {
  const s = sess.value;
  if (!s) return "";
  const wd = s.workdir || "";
  return s.kind === "cmd" ? `${wd}>` : s.kind === "powershell" ? `PS ${wd}>` : `${wd} $`;
});
const val = computed(() => inputVal.value);
const pos = computed(() => Math.min(caretPos.value, val.value.length));
const beforeCaret = computed(() => val.value.slice(0, pos.value));
const caretChar = computed(() => val.value.slice(pos.value, pos.value + 1) || "\u00a0");
const afterCaret = computed(() => val.value.slice(pos.value + 1));
const hlText = computed(() => val.value.trim().toLowerCase());
const hlLen = computed(() => val.value.trim().length);
const ghost = computed(() => {
  const sg = suggest.items[suggest.sel];
  if (showSuggest.value && sg && sg.cmd.toLowerCase().startsWith(hlText.value) && hlText.value) {
    return sg.cmd.slice(hlText.value.length);
  }
  return "";
});
function metaOf(it) {
  if (it.src === "builtin") return it.desc || "内置";
  const e = cmdHist.get(it.cmd);
  return e ? `×${e.count}` : "常用";
}
// 分组标题：仅在每个来源组的首项前渲染（路径建议无 src，自成一组）
function groupLabel(idx) {
  const it = suggest.items[idx];
  if (!it) return "";
  const prev = idx > 0 ? suggest.items[idx - 1] : null;
  if (prev && prev.src === it.src && (prev.isDir != null) === (it.isDir != null)) return "";
  if (it.isDir != null || it.tag) return "目录 / 文件";
  return it.src === "hist" ? "常用命令" : "内置命令";
}

function syncCaret() {
  caretPos.value = inputEl.value?.selectionStart ?? inputVal.value.length;
}
function setInput(v) {
  const el = inputEl.value;
  // 必须先同步隐藏输入框的 DOM 值再定位光标：只写 draft 不写 DOM 时，
  // setSelectionRange(v.length) 会被旧 DOM 值的长度钳制（如 "cod" 钳到 3），
  // 光标停在补全前的位置，且后续键入会叠加在旧值上产生脏数据（"cod"→"codx"）
  if (el && el.value !== v) el.value = v;
  inputVal.value = v;
  caretPos.value = v.length;
  nextTick(() => {
    const inp = inputEl.value;
    if (!inp || inp.value !== v) return;
    inp.setSelectionRange(v.length, v.length);
    caretPos.value = inp.selectionStart;
    scrollInputIntoView();
  });
}
function focusInput() {
  inputEl.value?.focus({ preventScroll: true });
}

// ---------------- 建议面板 ----------------
// 面板 Teleport 到 body、position:fixed，用 transform 平移定位：
// 合成器层面移动，不产生周边区域的重绘——WebView2 下反复改 top/left 会把旧位置
// 留成残影（看起来像「弹了两次」）。
const sgTop = ref(0), sgLeft = ref(0), sgMaxH = ref(0);
// 首帧先量高度再定位：未定位前 visibility:hidden，避免面板在左上角闪一帧
const sgReady = ref(false);
const panelEl = ref(null);
let lastHeal = 0; // 呈现自愈节流时间戳（见下方 healPaint）
const showSuggest = computed(() => props.visible && shouldShowSuggest());
watch(showSuggest, (open) => {
  suggest.open = open;
  if (open) scrollInputIntoView();
  else sgReady.value = false;
}, { flush: "post" });
watch(
  [showSuggest, () => suggest.items, () => suggest.sel, pos, val, prompt],
  scheduleSuggestPos,
  { flush: "post" },
);

const SG_GAP = 4;   // 面板与输入行的间距
const SG_EDGE = 6;  // 与视口边缘的最小间距

// 高频事件（滚动/缩放/连续键入）合并到同一帧，避免一帧内多次读写布局
let sgRaf = 0;
function scheduleSuggestPos() {
  if (sgRaf || !showSuggest.value) return;
  sgRaf = requestAnimationFrame(() => { sgRaf = 0; positionSuggest(); });
}

// 定位策略：先量面板自然高度，再看输入行上下各有多少可用空间——
// 下方放得下就放下方；否则放上方；两侧都放不下就选空间大的一侧并「限高 + 内部滚动」。
// 关键约束：面板的顶/底始终贴着输入行，既不覆盖输入行，也不越出视口。
function positionSuggest() {
  const caret = caretEl.value;
  const panel = panelEl.value;
  if (!showSuggest.value || !caret || !panel) return;
  const lr = lineEl.value.getBoundingClientRect();
  if (!inputLineIsVisible(lr)) {
    // 正在翻阅历史时先隐藏浮层，下一次键入会把输入行带回可视区。
    sgReady.value = false;
    return;
  }

  const vw = document.documentElement.clientWidth;
  const vh = document.documentElement.clientHeight;
  const natural = panel.scrollHeight + panel.offsetHeight - panel.clientHeight;
  const below = vh - SG_EDGE - lr.bottom - SG_GAP;
  const above = lr.top - SG_GAP - SG_EDGE;
  const placeAbove = natural > below && above > below;
  const room = Math.max(0, Math.floor(placeAbove ? above : below));
  const height = Math.min(natural, room);
  sgTop.value = placeAbove ? lr.top - SG_GAP - height : lr.bottom + SG_GAP;
  sgLeft.value = Math.max(SG_EDGE, Math.min(caret.getBoundingClientRect().left, vw - panel.offsetWidth - SG_EDGE));
  sgMaxH.value = room;
  sgReady.value = height > 0;
}
// 视口变化：断点可能跨越（卡片内联边距需交回 CSS），面板也要跟着输入行重定位
let resizeHealT = 0;
function onResize() {
  ensureCardFilled();
  scheduleSuggestPos();
  // 窗口尺寸/最大化切换是瓦片陈旧的高发时刻：停止变化后强制一次全量重绘
  clearTimeout(resizeHealT);
  resizeHealT = setTimeout(healPaint, 300);
}

// 命令历史频次（tagOf 用）
import { CMDHIST } from "../stores/termhist.js";
const cmdHist = CMDHIST;

// ---------------- 状态栏 ----------------
const infoText = computed(() => {
  const s = sess.value;
  if (!s) return "";
  const wd = s.workdir || "（默认目录）";
  const elevTag = s.elevated ? " · 🛡 管理员" : "";
  return `${s.name} · ${s.kind.toUpperCase()}${elevTag} · ${wd} · 已执行 ${s.exec_count} 条命令`;
});
const statusBar = computed(() => {
  const s = sess.value;
  if (!s) return null;
  if (s.running) {
    const secs = Math.max(0, Math.floor((Date.now() - s.running.started_ms) / 1000));
    return {
      cls: "run",
      text: s.elevated
        ? `● 执行中（管理员权限）：${s.running.command}（PID ${s.running.pid} · ${secs}s）—— 提权进程不受应用控制，无法 Ctrl+C 或强制终止，请等待其自然结束`
        : `● 执行中：${s.running.command}（PID ${s.running.pid} · ${secs}s）—— Ctrl+C 优雅中断（触发退出钩子），「■ 中断」强制终止`,
    };
  }
  if (s.last) {
    const st = s.last;
    const dur = st.ms >= 1000 ? `${(st.ms / 1000).toFixed(1)}s` : `${st.ms}ms`;
    if (st.state === "success") return { cls: "ok", text: `✔ 已完成 · 退出码 0 · 耗时 ${dur}` };
    if (st.state === "killed") return { cls: "kill", text: `■ 已终止${st.exit_code != null ? ` · 退出码 ${st.exit_code}` : ""} · 耗时 ${dur}` };
    return { cls: "err", text: `✘ 失败 · 退出码 ${st.exit_code != null ? st.exit_code : "未知"} · 耗时 ${dur}` };
  }
  return null;
});

// ---------------- 呈现层自愈 ----------------
// 本机 WebView2 存在合成器瓦片陈旧问题（实测证据：心跳上报 js=client=1920x1032
// 完全一致、DOM 布局正确，但屏幕长时间卡在旧帧/错位拼接，只有新失效区域重绘）。
// 也就是说毛病不在布局也不在视口尺寸，而在「旧瓦片不再重光栅」。
// 应对分两级（与 --disable-partial-raster、Rust 侧 webview hide/show 兜底组合）：
// ① healPaint()：同一任务内 display:none → 强制布局 → 还原，全文档标记失效，
//    下一帧所有瓦片全量重光栅。中间不产生任何帧，肉眼零闪烁。
// ② 不再用 will-change 反复升降图层——层churn 本身可能助长瓦片陈旧。
function healPaint() {
  const now = Date.now();
  if (now - lastHeal < 800) return;
  lastHeal = now;
  const b = document.body;
  if (!b) return;
  const d = b.style.display;
  b.style.display = "none";
  void b.offsetHeight; // 同步强制布局：整个文档进入失效待重绘状态
  b.style.display = d;
}
// 兜底巡检：瓦片陈旧从 JS 侧无法直接探测，用低频全量重绘保证
// 任何陈旧区域最多 8 秒内被强制刷新一次（开销 <2ms，肉眼不可感知）。
setInterval(healPaint, 8000);
// 陈旧帧恰好形成于启动窗口期（隐藏创建 → 按恢复的小尺寸渲染首帧 → maximize
// 下发后未损坏瓦片不重光栅）：挂载后头几秒密集自愈，把启动期旧帧当场清掉。
for (const t of [600, 1600, 3000, 5000]) setTimeout(healPaint, t);

// ---------------- 工具栏动作 ----------------
async function onKindChange(v) {
  const s = sess.value;
  if (!s || s.running) return;
  await updateKind(s, v); // 失败 toast；下轮 poll 刷新回显原类型
}
async function onElevChange(on) {
  const s = sess.value;
  if (!s || s.running) return;
  // 乐观更新：受控复选框必须立即反映用户意图，否则在真实 IPC 往返窗口内
  // Arco 会把视觉状态回弹到旧值（打包环境几十至几百毫秒），用户以为没点上
  // 再次点击时 Arco 从回弹后的旧 DOM 值重新起算，造成状态丢失或反向。
  // 后端确认（poll 带回 elevated）后清除覆盖；失败则立即回退到后端真实值。
  elevOverride.value = on;
  const ok = await setElevated(s, on);
  if (!ok) elevOverride.value = null;
}

// ---------------- 输出滚动（位置记忆 / 自动贴底） ----------------
function onOutScroll() {
  const sid = termState.active;
  if (props.visible && sid != null && outEl.value) termState.scrollPos.set(sid, outEl.value.scrollTop);
  // 输出区滚动会改变输入行的视口位置：面板固定定位后必须跟着走，否则会脱锚
  scheduleSuggestPos();
}
function scrollOutputToEnd() {
  const el = outEl.value;
  const sid = termState.active;
  if (!props.visible || sid == null || !el) return;
  el.scrollTop = el.scrollHeight;
  termState.scrollPos.set(sid, el.scrollTop);
}
watch(
  [() => termState.active, () => props.visible, lines, () => !!sess.value?.running, autoscroll],
  ([sid, visible], [previousSid, wasVisible]) => {
    const out = outEl.value;
    if (!visible || sid == null || !out) return;
    if (autoscroll.value) scrollOutputToEnd();
    else if (sid !== previousSid || !wasVisible) {
      out.scrollTop = termState.scrollPos.get(sid) ?? out.scrollHeight;
    }
    if (sid !== previousSid || !wasVisible) {
      caretPos.value = inputVal.value.length;
      focusInput();
    }
    scheduleSuggestPos();
  },
  { flush: "post" },
);

// ---------------- 键盘 / 输入 ----------------
function isComposing(e) {
  return e.isComposing || e.keyCode === 229;
}
function hasSelection(el) {
  return el.selectionStart != null && el.selectionEnd != null && el.selectionStart !== el.selectionEnd;
}
function onInput() {
  inputVal.value = inputEl.value.value;
  syncCaret();
  nextTick(scrollInputIntoView);
  if (!composing.value) refreshSuggest(inputVal.value);
}
function inputLineIsVisible(line) {
  const out = outEl.value;
  const top = out.getBoundingClientRect().top;
  const bottom = Math.min(top + out.clientHeight, document.documentElement.clientHeight);
  return line.height > 0 && line.top >= Math.max(0, top) - 1 && line.bottom <= bottom + 1;
}
function scrollInputIntoView() {
  if (!props.visible || !lineEl.value) return;
  if (!inputLineIsVisible(lineEl.value.getBoundingClientRect())) scrollOutputToEnd();
  scheduleSuggestPos();
}
function onComposition(v) {
  composing.value = v;
  if (!v) {
    nextTick(scrollInputIntoView);
    refreshSuggest(inputVal.value);
  }
  else { hideSuggest(); markSuggestEscaped(); }
}

function onKey(e) {
  // Ctrl+C / Ctrl+L 热键
  if (e.ctrlKey && !e.shiftKey && !e.altKey) {
    const k = e.key.toLowerCase();
    if (k === "c") {
      // 输出区有选中文本 → 复制选区，不当中断信号
      const outSel = String(window.getSelection?.() || "");
      if (outSel && !hasSelection(inputEl.value)) {
        e.preventDefault();
        navigator.clipboard?.writeText(outSel).catch(() => {});
        return;
      }
      if (!hasSelection(inputEl.value)) {
        e.preventDefault();
        const s = sess.value;
        if (s && s.running) ctrlC();
        else setInput("");
        return;
      }
      return; // 输入框自身有选区 → 放行复制
    }
    if (k === "l") {
      e.preventDefault();
      clearCmd();
      return;
    }
    return;
  }
  if (isComposing(e)) return;
  if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
    e.preventDefault();
    runCmd(inputVal.value);
    setInput("");
    syncCaret();
  } else if (e.key === "Tab") {
    e.preventDefault();
    if (suggest.items.length) {
      const it = suggest.items[suggest.sel];
      acceptSuggestion(it.cmd, false, it.isDir);
    } else {
      refreshSuggest(inputVal.value);
      if (suggest.items.length && inputVal.value.trim()) {
        const it = suggest.items[suggest.sel];
        acceptSuggestion(it.cmd, false, it.isDir);
      }
    }
  } else if (e.key === "ArrowRight" && suggest.items.length) {
    const inp = inputEl.value;
    if (inp.selectionStart === inp.value.length && inp.value.trim()) {
      e.preventDefault();
      const it = suggest.items[suggest.sel];
      acceptSuggestion(it.cmd, false, it.isDir);
    }
  } else if (e.key === "Escape" && suggest.items.length) {
    e.preventDefault();
    markSuggestEscaped();
  } else if (e.key === "ArrowUp") {
    e.preventDefault();
    const s = sess.value;
    if (termState.active == null || (s && s.running)) return;
    if (suggest.items.length) moveSuggestSel(-1);
    else histNav(termState.active, -1);
    syncCaret();
  } else if (e.key === "ArrowDown") {
    e.preventDefault();
    const s = sess.value;
    if (termState.active == null || (s && s.running)) return;
    if (suggest.items.length) moveSuggestSel(1);
    else histNav(termState.active, 1);
    syncCaret();
  }
}

function onPaste(e) {
  const text = (e.clipboardData || window.clipboardData)?.getData("text") || "";
  if (!/\r?\n/.test(text)) return;
  e.preventDefault();
  const arr = text.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  if (arr.length === 1) {
    setInput(inputVal.value + arr[0]);
    refreshSuggest(inputVal.value);
    return;
  }
  pasteLines(arr);
}

// 点击输出区空白处：就地聚焦输入（有选区时放行，方便复制输出文字）
function onOutMouseUp() {
  const sel = document.getSelection();
  if (!sel || sel.isCollapsed) focusInput();
}

// 点击面板与输入行以外的区域：收起建议面板（捕获阶段，避免被输出区聚焦逻辑拦截）
function onDocMousedown(e) {
  if (!showSuggest.value) return;
  const t = e.target;
  if (t && typeof t.closest === "function" && (t.closest(".term-suggest") || t.closest(".term-input-line"))) return;
  markSuggestEscaped();
}

// ---------------- 终端卡布局自愈守卫 ----------------
// 打包版 WebView2 曾出现 .term-card 未铺满宿主的异常（页面下半部分空白，
// 疑似 inset 简写解析/级联差异），此处检测塌陷并用显式长属性强制恢复；
// 布局正常时零干预。断点值与 theme.css 的响应式 inset 保持一致。
// 内联值会盖掉媒体查询，所以记住「写入时的断点」，窗口跨断点缩放时先撤销内联、
// 交回 CSS，再重新检测——否则旧断点的边距会一直粘住，看起来就像「底部间距错乱」。
const BP = () => (window.innerWidth <= 900 ? 2 : window.innerWidth <= 1100 ? 1 : 0);
let fillBp = null;
function ensureCardFilled() {
  const card = outEl.value?.parentElement;
  const host = card?.parentElement;
  if (!props.visible || !card || !host) return;
  const bp = BP();
  if (fillBp !== null && fillBp !== bp) {
    for (const p of ["top", "right", "bottom", "left", "margin"]) card.style.removeProperty(p);
    fillBp = null;
  }
  const hr = host.getBoundingClientRect();
  const cr = card.getBoundingClientRect();
  if (hr.height - cr.height > 80 || hr.width - cr.width > 80) {
    card.style.position = "absolute";
    card.style.top = bp === 2 ? "10px" : bp === 1 ? "14px" : "16px";
    card.style.left = card.style.right = bp === 2 ? "14px" : bp === 1 ? "20px" : "28px";
    card.style.bottom = bp === 2 ? "16px" : bp === 1 ? "20px" : "24px";
    card.style.margin = "0";
    fillBp = bp;
    healPaint(); // 卡片塌缩多半是陈旧图层的错，补一次全量重绘把真实尺寸画出来
  }
}
let cardFixRO = null;
let outResizeObserver = null;

// 执行中 Ctrl+C 全局捕获：输入行隐藏后焦点可能漂移（不在隐藏输入框上），
// 在捕获阶段统一处理保证「优雅中断」始终可达；stopPropagation 同时防止
// 隐藏输入框的 onKey 重复触发 ctrlC（后端第二次 Ctrl+C 会升级为硬杀）
function onWinKeydown(e) {
  if (!e.ctrlKey || e.shiftKey || e.altKey || e.key?.toLowerCase() !== "c") return;
  if (!outEl.value || outEl.value.offsetParent === null) return; // 终端页不可见
  const s = sess.value;
  if (!s || !s.running) return;
  const t = e.target;
  if (t && t !== inputEl.value && (t.isContentEditable || /^(input|textarea|select)$/i.test(t.tagName))) return;
  if (String(window.getSelection?.() || "")) return; // 有选区 → 放行浏览器复制
  e.preventDefault();
  e.stopPropagation();
  ctrlC();
}
onMounted(() => {
  window.addEventListener("mousedown", onDocMousedown, true);
  window.addEventListener("resize", onResize);
  ensureCardFilled();
  // 宿主尺寸变化（窗口缩放/标签切换）后复查一次卡片是否铺满
  if (outEl.value?.parentElement?.parentElement && typeof ResizeObserver !== "undefined") {
    cardFixRO = new ResizeObserver(ensureCardFilled);
    cardFixRO.observe(outEl.value.parentElement.parentElement);
  }
  if (outEl.value && typeof ResizeObserver !== "undefined") {
    outResizeObserver = new ResizeObserver(() => {
      ensureCardFilled();
      if (autoscroll.value) scrollOutputToEnd();
      else if (sgReady.value) scrollInputIntoView();
      scheduleSuggestPos();
    });
    outResizeObserver.observe(outEl.value);
  }
});
onBeforeUnmount(() => {
  window.removeEventListener("mousedown", onDocMousedown, true);
  window.removeEventListener("resize", onResize);
  clearTimeout(resizeHealT);
  cancelAnimationFrame(sgRaf);
  cardFixRO?.disconnect();
  cardFixRO = null;
  outResizeObserver?.disconnect();
});
onMounted(() => window.addEventListener("keydown", onWinKeydown, true));
onBeforeUnmount(() => window.removeEventListener("keydown", onWinKeydown, true));

// ---------------- TermPanel 回调挂钩注册 ----------------
onMounted(() => {
  bindTermPanelHooks({
    onSessionSwitched: () => {
      hideSuggest();
      markSuggestEscaped();
      elevOverride.value = null; // 覆盖层属于会话上下文，切换后回退到新会话真实值
      healPaint(); // 会话/标签切换也是呈现陈旧的触发点
      focusInput();
    },
    onSuggestChanged: () => {},
    setInput,
    getInput: () => inputVal.value,
    focusInput,
  });
  pollTerm();
});
</script>
