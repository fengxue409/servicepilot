<template>
  <a-modal v-model:visible="m.visible" :title="`文件差异 — ${m.path || ''}`" :width="880" :footer="true">
    <div class="vcs-diff-meta">
      <span v-if="info?.vcs" class="vcs-badge">{{ info.vcs.toUpperCase() }}</span>
      <span v-if="m.rev" class="vcs-badge" :title="m.rev">@ {{ m.rev.slice(0, 8) }}</span>
      <span v-else class="vcs-diff-scope">工作区 vs 基线</span>
      <span style="flex: 1"></span>
      <span class="chg-act-badge" :class="chgActCls(m.action)" v-if="m.action">{{ m.action }}</span>
      <a-button size="small" @click="copyDiff">复制差异</a-button>
    </div>
    <div class="vcs-diff-body">
      <div v-if="loading" class="ph-empty">加载中…</div>
      <div v-else-if="error" class="ph-empty diff-err">{{ error }}</div>
      <div v-else-if="!lines.length" class="ph-empty">无文本差异（可能是二进制文件，或内容与基线一致）</div>
      <pre v-else class="diff-pre"><span v-for="(l, i) in lines" :key="i" :class="lineCls(l)">{{ l || " " }}</span></pre>
    </div>
    <template #footer>
      <a-button size="small" @click="load">刷新</a-button>
      <a-button @click="m.visible = false">关闭</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { modals, toast } from "../../stores/store.js";
import { chgActCls } from "../../lib/format.js";

const m = modals.vcsdiff;
const lines = ref([]);
const loading = ref(false);
const error = ref("");
const info = ref(null);

const shortRev = computed(() => (m.rev ? m.rev.slice(0, 8) : ""));

watch(
  () => m.visible,
  (v) => {
    if (v) load();
  },
);

async function load() {
  loading.value = true;
  error.value = "";
  lines.value = [];
  try {
    info.value = await invoke("vcs_info", { proj: m.pid });
    const text = await invoke("vcs_diff", { proj: m.pid, rev: m.rev || null, path: m.path, action: m.action || "" });
    lines.value = String(text ?? "").split("\n");
    // 尾部空行去掉（diff 文本以 \n 结尾会产生一个空行）
    while (lines.value.length && lines.value[lines.value.length - 1] === "") lines.value.pop();
  } catch (e) {
    error.value = String(e);
  } finally {
    loading.value = false;
  }
}

// 行配色：diff 元信息 / hunk 头 / 增 / 删 / 正文
function lineCls(t) {
  if (
    /^(diff --git |Index: |={5,}|--- |\+\+\+ |new file mode|deleted file mode|rename |similarity index|dissimilarity index|old mode|new mode|new file|copy |Binary files |Property changes)/.test(t)
  )
    return "diff-meta";
  if (t.startsWith("@@")) return "diff-hunk";
  if (t.startsWith("+")) return "diff-add";
  if (t.startsWith("-")) return "diff-del";
  return "";
}

async function copyDiff() {
  try {
    await navigator.clipboard.writeText(lines.value.join("\n"));
    toast("差异内容已复制", false);
  } catch (e) {
    toast(`复制失败: ${e}`, true);
  }
}
</script>
