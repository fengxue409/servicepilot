<template>
  <a-modal v-model:visible="m.visible" :title="`提交历史 — ${m.pid || ''}`" :width="640" :footer="true">
    <span v-if="info?.vcs" class="vcs-badge" style="margin-left: 8px">{{ info.vcs.toUpperCase() }}</span>
    <div class="vcs-body" style="max-height: 420px; overflow-y: auto; margin-top: 8px">
      <div v-if="!commits.length" class="ph-empty">{{ hint }}</div>
      <div v-for="(c, i) in commits" :key="i" class="commit" :class="{ 'range-hit': inRange(c) }">
        <div class="commit-head">
          <span class="commit-rev">{{ c.revision.slice(0, 8) }}</span>
          <span class="commit-author">{{ c.author }}</span>
          <span class="commit-date">{{ fmtDate(c.date) }}</span>
          <span class="range-btns">
            <a-button v-if="startRev !== c.revision" size="mini" type="text" @click="pickStart(c)">设为起</a-button>
            <span v-else class="range-tag start">起</span>
            <a-button v-if="endRev !== c.revision" size="mini" type="text" @click="pickEnd(c)">设为止</a-button>
            <span v-else class="range-tag end">止</span>
          </span>
        </div>
        <div class="commit-msg">{{ c.message }}</div>
        <details v-if="c.files.length" class="commit-files">
          <summary>变更文件（{{ c.files.length }}）</summary>
          <div v-for="(f, j) in c.files" :key="j" class="commit-file clickable" title="点击查看该文件的差异"
               @click="openDiff(c, f)">
            <span class="chg-act-badge" :class="chgActCls(f.action)">{{ f.action }}</span>
            <span class="chg-path">{{ f.path }}</span>
          </div>
        </details>
      </div>
    </div>
    <div class="export-bar">
      <div class="export-line">
        <span class="export-label">导出区间：</span>
        <span class="range-show">
          <template v-if="startRev">{{ startRev.slice(0, 8) }} ~ {{ endRev === "latest" ? "最新" : endRev.slice(0, 8) }}</template>
          <template v-else>未选择开始版本（点上方提交的「设为起」）</template>
        </span>
        <a-link v-if="startRev" style="font-size: 12px; margin-left: 6px" @click="resetRange">清除</a-link>
      </div>
      <div class="export-line">
        <a-input v-model="destDir" size="mini" placeholder="目标目录/zip 路径（留空 = 桌面\ServicePilot导出\）" style="flex: 1" />
        <a-button size="mini" type="primary" :disabled="!startRev || exporting" @click="doExport('files')">导出变更文件包</a-button>
        <a-button size="mini" :disabled="!startRev || exporting" @click="doExport('patch')">导出补丁包(zip)</a-button>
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
import { modals, toast } from "../../stores/store.js";
import { fmtDate, chgActCls } from "../../lib/format.js";

const m = modals.vcslog;
const commits = ref([]);
const hint = ref("加载中…");
const info = ref(null);
const startRev = ref(null); // 开始版本（较旧），null 未选
const endRev = ref("latest"); // 结束版本（较新）或具体版本号；默认最新
const destDir = ref("");
const exporting = ref(false);

watch(
  () => m.visible,
  (v) => {
    if (v) load();
  },
);

async function load() {
  hint.value = "加载中…";
  startRev.value = null;
  endRev.value = "latest";
  try {
    info.value = await invoke("vcs_info", { proj: m.pid });
    commits.value = await invoke("vcs_log", { proj: m.pid, limit: 30 });
    if (!commits.value.length) hint.value = "仓库还没有提交记录";
  } catch (e) {
    commits.value = [];
    hint.value = String(e);
  }
}

function pickStart(c) {
  startRev.value = c.revision;
  // 结束版本在开始之前（列表 newest-first：结束下标更小）则自动改为最新，保证 起~止 有效
  const si = commits.value.findIndex((x) => x.revision === startRev.value);
  if (endRev.value !== "latest") {
    const ei = commits.value.findIndex((x) => x.revision === endRev.value);
    if (ei >= si) endRev.value = "latest";
  }
}

function pickEnd(c) {
  if (!startRev.value) {
    // 还没选开始：把当前条目当开始、结束取最新（常见用法：从这里到最新）
    startRev.value = c.revision;
    endRev.value = "latest";
    return;
  }
  const si = commits.value.findIndex((x) => x.revision === startRev.value);
  const ei = commits.value.findIndex((x) => x.revision === c.revision);
  if (ei > si) {
    // 选的结束比开始还旧：交换，开始改为该条
    startRev.value = c.revision;
    endRev.value = "latest";
    return;
  }
  endRev.value = c.revision;
}

function resetRange() {
  startRev.value = null;
  endRev.value = "latest";
}

function inRange(c) {
  if (!startRev.value) return false;
  const idx = commits.value.findIndex((x) => x.revision === c.revision);
  const si = commits.value.findIndex((x) => x.revision === startRev.value);
  const ei = endRev.value === "latest" ? 0 : commits.value.findIndex((x) => x.revision === endRev.value);
  return idx >= ei && idx <= si; // newest-first：两端闭区间
}

async function doExport(kind) {
  if (!startRev.value) return;
  exporting.value = true;
  try {
    const dest = destDir.value.trim() || null;
    const msg = await invoke(kind === "patch" ? "vcs_export_patch" : "vcs_export_files", {
      proj: m.pid,
      start: startRev.value,
      end: endRev.value,
      dest,
    });
    toast(msg, false);
  } catch (e) {
    toast(String(e), true);
  } finally {
    exporting.value = false;
  }
}

// 点击文件行：查看该提交内该文件的差异
function openDiff(c, f) {
  Object.assign(modals.vcsdiff, { pid: m.pid, rev: c.revision, path: f.path, action: f.action, visible: true });
}
</script>

<style scoped>
.range-btns {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 2px;
}
.range-tag {
  font-size: 11px;
  padding: 0 5px;
  border-radius: 3px;
  line-height: 18px;
}
.range-tag.start {
  background: var(--sp-accent, #165dff);
  color: #fff;
}
.range-tag.end {
  background: var(--sp-success, #00b42a);
  color: #fff;
}
.commit.range-hit {
  background: color-mix(in srgb, var(--sp-accent, #165dff) 6%, transparent);
}
.export-bar {
  margin-top: 8px;
  border-top: 1px solid var(--sp-glass-border, #e5e6eb);
  padding-top: 8px;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.export-line {
  display: flex;
  align-items: center;
  gap: 8px;
}
.export-label {
  font-size: var(--sp-text-sm);
  color: var(--sp-ink-3);
  white-space: nowrap;
}
.range-show {
  font-size: var(--sp-text-sm);
  color: var(--sp-ink-2);
}
</style>
