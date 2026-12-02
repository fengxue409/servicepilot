<template>
  <a-modal v-model:visible="m.visible" title="软件升级" :width="480" :footer="true">
    <div class="upg-rows">
      <div class="upg-row"><span class="upg-label">当前版本</span><span class="mono">v{{ u?.current || store.version }}</span></div>
      <div class="upg-row"><span class="upg-label">最新版本</span><span class="mono">{{ u?.latest ? "v" + u.latest : "—" }}</span></div>
      <div class="upg-row"><span class="upg-label">安装包</span><span class="mono">{{ u?.size ? fmtSize(u.size) : "—" }}</span></div>
    </div>
    <div class="upg-notes">{{ notes }}</div>
    <div v-if="progress" class="upg-progress">
      <div class="upg-bar">
        <div class="upg-bar-fill" :class="{ 'upg-indeterminate': pct === null }" :style="{ width: pct === null ? '100%' : pct + '%' }"></div>
      </div>
      <div class="upg-phase">{{ phaseText }}</div>
    </div>
    <div v-if="store.upgradeError" class="upg-error">{{ store.upgradeError }}</div>
    <template #footer>
      <a-button type="primary" status="success" :loading="busy" @click="onUpgradeNow">
        {{ store.stagedVer ? "重启并替换" : "立即升级" }}
      </a-button>
      <a-button :loading="busy" @click="m.visible = false">稍后提醒</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { store, modals, toast, upgradeNow } from "../../stores/store.js";
import { fmtSize } from "../../lib/format.js";

const m = modals.upgrade;
const progress = ref(null);
const busy = computed(() => store.upgradeBusy);

const u = computed(() => store.latestUpdate);
const notes = computed(() => {
  const n = String(u.value?.notes || "");
  const lines = n.split("\n");
  return lines.length > 60 ? lines.slice(0, 60).join("\n") + "\n…" : n || "（无更新说明）";
});
const pct = computed(() =>
  progress.value && progress.value.total > 0
    ? Math.min(100, Math.round((progress.value.downloaded / progress.value.total) * 100))
    : null,
);
const phaseText = computed(() => {
  const p = progress.value;
  if (!p) return "";
  const label = { download: "下载安装包", extract: "解压安装包", ready: "下载完成，等待替换", swap: "替换程序文件" }[p.phase] || p.phase;
  const src = p.source ? `（${p.source}）` : "";
  return p.phase === "download" && pct.value !== null
    ? `下载安装包 ${pct.value}%（${fmtSize(p.downloaded)} / ${fmtSize(p.total)}）${src}`
    : `${label}${src}…`;
});

// 进度轮询（窗口打开期间；store.startBgPrepare 的后台轮询也推到这里）
let poll = null;
watch(
  () => m.visible,
  (v) => {
    if (v) {
      store.upgradeError = null;
      poll = setInterval(async () => {
        const p = await invoke("update_progress").catch(() => null);
        if (p) progress.value = p;
      }, 400);
    } else if (poll) {
      clearInterval(poll);
      poll = null;
    }
  },
);

watch(
  () => store.stagedVer,
  (ver) => { if (ver) progress.value = { phase: "ready", downloaded: 0, total: 0, source: "" }; },
);

async function onUpgradeNow() {
  store.upgradeError = null;
  if (store.stagedVer) {
    progress.value = { phase: "swap", downloaded: 0, total: 0, source: "" };
    try {
      await invoke("apply_update");
    } catch (e) {
      toast(`重启替换失败: ${e}`, true);
    }
    return;
  }
  if (!u.value?.has_update) return;
  progress.value = { phase: "download", downloaded: 0, total: u.value.size || 0, source: "" };
  await upgradeNow();
}
</script>
