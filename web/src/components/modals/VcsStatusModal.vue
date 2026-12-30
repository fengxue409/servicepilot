<template>
  <a-modal v-model:visible="m.visible" :title="`待提交变更 — ${m.pid || ''}`" :width="640" :footer="true">
    <span v-if="info?.vcs" class="vcs-badge" style="margin-left: 8px">{{ info.vcs.toUpperCase() }}</span>
    <div class="vcs-body" style="max-height: 420px; overflow-y: auto; margin-top: 8px">
      <div v-if="!changes.length" class="ph-empty">{{ hint }}</div>
      <div v-for="(f, i) in changes" :key="i" class="commit-file clickable" title="点击查看该文件与基线的差异"
           @click="openDiff(f)">
        <span class="chg-act-badge" :class="chgActCls(f.action)">{{ f.action }}</span>
        <span class="chg-path">{{ f.path }}</span>
      </div>
    </div>
    <template #footer>
      <a-button size="small" @click="load">刷新</a-button>
      <a-button @click="m.visible = false">关闭</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { modals } from "../../stores/store.js";
import { chgActCls } from "../../lib/format.js";

const m = modals.vcsstatus;
const changes = ref([]);
const hint = ref("加载中…");
const info = ref(null);

watch(
  () => m.visible,
  (v) => {
    if (v) load();
  },
);

async function load() {
  hint.value = "加载中…";
  try {
    info.value = await invoke("vcs_info", { proj: m.pid });
    changes.value = await invoke("vcs_status", { proj: m.pid });
    if (!changes.value.length) hint.value = "没有待提交的变更（工作区干净）";
  } catch (e) {
    changes.value = [];
    hint.value = String(e);
  }
}

// 点击文件行：查看与基线的差异
function openDiff(f) {
  Object.assign(modals.vcsdiff, { pid: m.pid, rev: null, path: f.path, action: f.action, visible: true });
}
</script>
