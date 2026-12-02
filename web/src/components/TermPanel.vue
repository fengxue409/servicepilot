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
      <a-checkbox :model-value="!!sess?.elevated" :disabled="!sess || sess.running"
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
      <!-- 内联输入行：提示符与光标显示在输出流内（真实输入框隐藏承载键入/IME/选区） -->
      <div v-if="sess" class="term-input-line" :class="{ busy: sess.running }">
        <span class="t-prompt">{{ prompt }}</span>
        <span class="t-text">{{ beforeCaret }}</span>
        <span ref="caretEl" class="t-caret">{{ caretChar }}</span>
        <span class="t-tail">{{ afterCaret }}</span>
        <span class="t-ghost">{{ ghost }}</span>
      </div>
      <input ref="inputEl" class="term-ghost-input" spellcheck="false" autocomplete="off"
             aria-label="终端命令输入" :disabled="!sess" @keydown="onKey" @input="onInput"
             @compositionstart="onComposition(true)" @compositionend="onComposition(false)"
             @keyup="syncCaret" @click="syncCaret" @select="syncCaret" @paste="onPaste" />
    </div>

    <!-- 命令建议面板（定位到输入行/块光标） -->
    <div v-if="showSuggest" class="term-suggest open" :style="{ top: sgTop + 'px', left: sgLeft + 'px' }">
      <div v-for="(it, idx) in suggest.items" :key="it.cmd" class="term-suggest-item"
           :class="{ active: idx === suggest.sel }"
           @mousedown.prevent="acceptSuggestion(it.cmd, false, it.isDir)">
        <span class="sg-cmd">
          <template v-if="hlLen && it.cmd.toLowerCase().startsWith(hlText)">
            <span class="sg-hl">{{ it.cmd.slice(0, hlLen) }}</span>{{ it.cmd.slice(hlLen) }}
          </template>
          <template v-else>{{ it.cmd }}</template>
        </span>
        <span class="sg-meta">{{ it.tag || tagOf(it.cmd) }}</span>
      </div>
    </div>

    <div v-if="statusBar" class="term-status" :class="statusBar.cls">{{ statusBar.text }}</div>
  </section>
</template>

<script setup>
import { computed, nextTick, onMounted, ref, watch } from "vue";
import {
  termState, activeSession, pollTerm, runCmd, killCmd, ctrlC, clearCmd,
  setElevated, updateKind, suggest, refreshSuggest, shouldShowSuggest,
  acceptSuggestion, moveSuggestSel, histNav, markSuggestEscaped,
  pasteLines, bindTermPanelHooks, hideSuggest,
} from "../stores/term.js";
import { store } from "../stores/store.js";
import { invoke } from "../lib/ipc.js";

const sess = computed(() => activeSession());
const lines = computed(() => (termState.active != null ? termState.bufs.get(termState.active)?.lines || [] : []));
const autoscroll = ref(true);
const inputEl = ref(null);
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
function tagOf(cmd) {
  const e = cmdHist.get(cmd);
  return e ? `×${e.count}` : "常用";
}

function syncCaret() {
  caretPos.value = inputEl.value?.selectionStart ?? inputVal.value.length;
}
function setInput(v) {
  inputVal.value = v;
  caretPos.value = v.length;
  nextTick(() => inputEl.value?.setSelectionRange(v.length, v.length));
}
function focusInput() {
  inputEl.value?.focus({ preventScroll: true });
}

// ---------------- 建议面板 ----------------
const sgTop = ref(0), sgLeft = ref(0);
const showSuggest = computed(() => shouldShowSuggest() && suggest.items.length > 0);
watch(showSuggest, (open) => (suggest.open = open));
watch(
  [showSuggest, () => suggest.items, () => suggest.sel, pos],
  () => nextTick(positionSuggest),
  { flush: "post" },
);

function positionSuggest() {
  const card = outEl.value?.parentElement;
  const caret = caretEl.value;
  if (!card || !caret || !showSuggest.value) return;
  const cr = card.getBoundingClientRect();
  const cRect = caret.getBoundingClientRect();
  let left = cRect.left - cr.left;
  const lineEl = caret.closest(".term-input-line");
  const lr = lineEl?.getBoundingClientRect();
  if (!lr) return;
  const panel = document.querySelector(".term-suggest");
  const ph = panel?.offsetHeight || 0;
  const spaceBelow = cr.bottom - lr.bottom - 4;
  const spaceAbove = lr.top - cr.top - 4;
  if (ph > 0 && spaceBelow < ph && spaceAbove > spaceBelow) {
    sgTop.value = Math.max(2, lr.top - cr.top - ph - 2);
  } else {
    sgTop.value = lr.bottom - cr.top + 2;
  }
  const pw = panel?.offsetWidth || 300;
  sgLeft.value = Math.max(4, Math.min(left, cr.width - pw - 4));
}
window.addEventListener("resize", () => { if (showSuggest.value) positionSuggest(); });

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

// ---------------- 工具栏动作 ----------------
async function onKindChange(v) {
  const s = sess.value;
  if (!s || s.running) return;
  await updateKind(s, v); // 失败 toast；下轮 poll 刷新回显原类型
}
async function onElevChange(on) {
  const s = sess.value;
  if (!s || s.running) return;
  await setElevated(s, on);
}

// ---------------- 输出滚动（位置记忆 / 自动贴底） ----------------
function onOutScroll() {
  const sid = termState.active;
  if (sid != null && outEl.value) termState.scrollPos.set(sid, outEl.value.scrollTop);
}
watch(
  () => (termState.active != null ? termState.bufs.get(termState.active)?.ref.value.length : 0),
  () => {
    const sid = termState.active;
    const el = outEl.value;
    if (sid == null || !el || !autoscroll.value) return;
    el.scrollTop = el.scrollHeight;
    termState.scrollPos.set(sid, el.scrollTop);
  },
);
watch(
  () => termState.active,
  (sid) => {
    if (sid == null) return;
    nextTick(() => {
      const el = outEl.value;
      if (el) el.scrollTop = termState.scrollPos.get(sid) ?? el.scrollHeight;
      caretPos.value = inputVal.value.length;
      focusInput();
    });
  },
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
  if (!composing.value) refreshSuggest(inputVal.value);
}
function onComposition(v) {
  composing.value = v;
  if (!v) refreshSuggest(inputVal.value);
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

// ---------------- TermPanel 回调挂钩注册 ----------------
onMounted(() => {
  bindTermPanelHooks({
    onSessionSwitched: () => {
      hideSuggest();
      markSuggestEscaped();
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
