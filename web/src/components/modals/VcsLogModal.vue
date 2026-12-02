<template>
  <a-modal v-model:visible="m.visible" :title="`提交历史 — ${m.pid || ''}`" :width="640" :footer="true">
    <span v-if="info?.vcs" class="vcs-badge" style="margin-left: 8px">{{ info.vcs.toUpperCase() }}</span>
    <div class="vcs-body" style="max-height: 420px; overflow-y: auto; margin-top: 8px">
      <div v-if="!commits.length" class="ph-empty">{{ hint }}</div>
      <div v-for="(c, i) in commits" :key="i" class="commit">
        <div class="commit-head">
          <span class="commit-rev">{{ c.revision.slice(0, 8) }}</span>
          <span class="commit-author">{{ c.author }}</span>
          <span class="commit-date">{{ fmtDate(c.date) }}</span>
        </div>
        <div class="commit-msg">{{ c.message }}</div>
        <details v-if="c.files.length" class="commit-files">
          <summary>变更文件（{{ c.files.length }}）</summary>
          <div v-for="(f, j) in c.files" :key="j" class="commit-file">
            <span class="chg-act-badge" :class="chgActCls(f.action)">{{ f.action }}</span>
            <span class="chg-path">{{ f.path }}</span>
          </div>
        </details>
      </div>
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
import { modals } from "../../stores/store.js";
import { fmtDate, chgActCls } from "../../lib/format.js";

const m = modals.vcslog;
const commits = ref([]);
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
    commits.value = await invoke("vcs_log", { proj: m.pid, limit: 30 });
    if (!commits.value.length) hint.value = "仓库还没有提交记录";
  } catch (e) {
    commits.value = [];
    hint.value = String(e);
  }
}
</script>
