<template>
  <a-modal v-model:visible="m.visible" :title="`导入补丁包 — ${m.pid || ''}`" :width="880" :footer="true">
    <div class="pi-loadbar">
      <a-input v-model="zipPath" size="small" placeholder="补丁包 zip 路径（如 D:\apps\patch\demo.zip）" style="flex: 1"
               @pressEnter="load" />
      <a-button size="small" type="primary" :loading="loading" @click="load">加载比对</a-button>
      <a-button size="small" @click="resetAll">清空</a-button>
    </div>

    <div v-if="rejected.length" class="pi-rejected">
      <div v-for="(r, i) in rejected" :key="i" class="pi-reject-line">✗ {{ r[0] }} — {{ r[1] }}</div>
    </div>

    <template v-if="diff">
      <div class="pi-summary">
        <span>共 <b>{{ diff.files.length }}</b> 个文件</span>
        <span class="pi-tag new">新增 {{ cnt("new") }}</span>
        <span class="pi-tag changed">变更 {{ cnt("changed") }}</span>
        <span class="pi-tag binary">二进制 {{ cnt("binary") }}</span>
        <span class="pi-tag oversize">超大 {{ cnt("oversize") }}</span>
        <span class="pi-tag same">一致 {{ cnt("same") }}</span>
        <span v-if="conflictCount" class="pi-tag conflict">⚠ 冲突 {{ conflictCount }}</span>
        <span style="flex: 1"></span>
        <a-link style="font-size: 12px" @click="selectAllFiles">全选全部变更</a-link>
        <a-link style="font-size: 12px" @click="clearAll">清空选择</a-link>
      </div>

      <div class="pi-files">
        <div v-if="!diff.files.length" class="ph-empty">补丁包内没有可导入的文件</div>
        <details v-for="f in diff.files" :key="f.path" class="pi-file" :class="{ conflict: f.conflict, same: f.status === 'same' }">
          <summary class="pi-file-head">
            <label class="pi-file-check" @click.stop>
              <a-checkbox
                :model-value="fileChecked(f)"
                :indeterminate="fileIndeterminate(f)"
                :disabled="f.status === 'same'"
                @change="(v) => toggleFile(f, !!v)"
              />
              <span class="pi-tag" :class="f.status">{{ statusLabel(f) }}</span>
              <span class="pi-path">{{ f.path }}</span>
              <span v-if="f.conflict" class="pi-conflict" title="该文件存在未提交的本地修改，导入会覆盖所选行的当前内容">⚠ 未提交修改</span>
              <span class="pi-count">+{{ f.ins_count }} -{{ f.del_count }}</span>
            </label>
          </summary>
          <div v-if="f.warning" class="pi-warning">{{ f.warning }}</div>
          <!-- 行级比对（文本文件） -->
          <div v-if="f.lines.length" class="pi-lines">
            <div v-for="(l, i) in f.lines" :key="i" class="pi-line" :class="l.kind">
              <a-checkbox v-if="l.kind !== 'ctx'" :model-value="selHas(f, i)" @change="(v) => toggleLine(f, i, !!v)" />
              <span v-else class="pi-cb-space"></span>
              <span class="pi-no">{{ l.old_no || "" }}</span>
              <span class="pi-no">{{ l.new_no || "" }}</span>
              <span class="pi-text">{{ l.text || " " }}</span>
            </div>
          </div>
          <!-- 二进制/超大：整文件开关 -->
          <div v-else-if="f.status !== 'same'" class="pi-binary-note">
            {{ f.status === "binary" ? "二进制文件：仅支持整文件导入（覆盖当前文件）" : "整文件导入（覆盖当前文件）" }}
          </div>
          <div v-else class="pi-binary-note">当前内容与补丁一致，无需导入</div>
        </details>
      </div>

      <div class="pi-applybar">
        <span class="pi-pick">已选 {{ pickedFiles.length }} 个文件 / {{ pickedLines }} 个变更行</span>
        <a-button type="primary" size="small" :disabled="!pickedFiles.length || applying" @click="apply">
          导入所选
        </a-button>
      </div>

      <div v-if="report" class="pi-report">
        <div class="pi-report-sum">
          <span class="pi-tag ok">成功 {{ report.applied }}</span>
          <span class="pi-tag skip">跳过 {{ report.skipped }}</span>
          <span class="pi-tag fail">失败 {{ report.failed }}</span>
        </div>
        <div v-for="(r, i) in report.files" :key="i" class="pi-report-line" :class="r.action">
          <span class="pi-act">{{ r.action === "applied" ? "✓" : r.action === "failed" ? "✗" : "—" }}</span>
          <span class="pi-path">{{ r.path }}</span>
          <span class="pi-detail">{{ r.detail }}</span>
        </div>
      </div>
    </template>
    <div v-else-if="!loading" class="ph-empty" style="padding: 24px 0">
      输入补丁包路径后点「加载比对」：与当前工作副本逐文件比对，可按整包 / 单文件 / 单个变更行选择导入
    </div>
    <template #footer>
      <a-button @click="m.visible = false">关闭</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, reactive, ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { modals, toast, confirmBox } from "../../stores/store.js";

const m = modals.patchimport;
const zipPath = ref("");
const loading = ref(false);
const applying = ref(false);
const diff = ref(null); // { zip_path, files, rejected }
const rejected = ref([]);
const report = ref(null);
// 选择状态：path -> { [行下标]: true }（文本行级）；binary/oversize 用 { "*": true } 表示整文件。
// 用普通 reactive 对象键值（Set 双层 reactive 代理在 computed 中响应不可靠）
const sel = reactive({});
const fileAll = reactive({}); // path -> bool（binary/oversize 的整文件开关）

watch(
  () => m.visible,
  (v) => {
    if (v) resetAll();
  },
);

function resetSel() {
  Object.keys(sel).forEach((k) => delete sel[k]);
  Object.keys(fileAll).forEach((k) => delete fileAll[k]);
}
function resetAll() {
  diff.value = null;
  rejected.value = [];
  report.value = null;
  resetSel();
}

const statusLabel = (f) =>
  ({ new: "新增", changed: "变更", binary: "二进制", oversize: "超大", same: "一致" }[f.status] || f.status);

const cnt = (st) => diff.value?.files.filter((f) => f.status === st).length ?? 0;
const conflictCount = computed(() => diff.value?.files.filter((f) => f.conflict).length ?? 0);

function selObj(f) {
  if (!sel[f.path]) sel[f.path] = reactive({});
  return sel[f.path];
}
function selCount(f) {
  return Object.keys(sel[f.path] || {}).length;
}
function selHas(f, i) {
  return !!sel[f.path]?.[i];
}
function toggleLine(f, i, on) {
  if (on) selObj(f)[i] = true;
  else delete selObj(f)[i];
}
// 文件级勾选：文本=全选/清空全部变更行；二进制/超大=整文件开关
function toggleFile(f, on) {
  if (f.status === "same") return;
  if (f.lines.length) {
    f.lines.forEach((l, i) => {
      if (l.kind === "ctx") return;
      if (on) selObj(f)[i] = true;
      else delete selObj(f)[i];
    });
    fileAll[f.path] = on;
  } else {
    fileAll[f.path] = on;
    if (on) selObj(f)["*"] = true;
    else delete selObj(f)["*"];
  }
}
function fileChecked(f) {
  if (f.status === "same") return false;
  if (f.lines.length) {
    const chg = f.lines.filter((l) => l.kind !== "ctx").length;
    return chg > 0 && selCount(f) === chg;
  }
  return !!fileAll[f.path];
}
function fileIndeterminate(f) {
  if (f.status === "same" || !f.lines.length) return false;
  const chg = f.lines.filter((l) => l.kind !== "ctx").length;
  const n = selCount(f);
  return n > 0 && n < chg;
}
function selectAllFiles() {
  diff.value.files.forEach((f) => toggleFile(f, f.status !== "same"));
}
function clearAll() {
  diff.value.files.forEach((f) => toggleFile(f, false));
}

const pickedFiles = computed(() => {
  if (!diff.value) return [];
  return diff.value.files.filter((f) => f.status !== "same" && selCount(f) > 0);
});
const pickedLines = computed(() => {
  let n = 0;
  for (const f of pickedFiles.value) {
    if (f.lines.length) n += selCount(f);
    else n += 1; // 整文件算一项
  }
  return n;
});

async function load() {
  if (!m.pid) return;
  const p = zipPath.value.trim();
  if (!p) return toast("请先填写补丁包 zip 路径", true);
  loading.value = true;
  report.value = null;
  resetSel();
  try {
    diff.value = await invoke("vcs_patch_load", { proj: m.pid, zipPath: p });
    rejected.value = diff.value.rejected || [];
    const s = diff.value.files;
    const warn = s.filter((f) => f.conflict).length;
    toast(`比对完成：${s.length} 个文件${warn ? `，其中 ${warn} 个存在未提交本地修改` : ""}`, false);
  } catch (e) {
    diff.value = null;
    rejected.value = [];
    toast(String(e), true);
  } finally {
    loading.value = false;
  }
}

function doApply() {
  const conflicts = pickedFiles.value.filter((f) => f.conflict).length;
  const msg = conflicts
    ? `所选内容中包含 ${conflicts} 个存在未提交本地修改的文件，导入将覆盖这些文件中所选行的当前内容。确认导入？`
    : `确认将所选 ${pickedFiles.value.length} 个文件导入到当前工作副本？`;
  confirmBox(msg, runApply);
}

async function runApply() {
  applying.value = true;
  try {
    const selections = pickedFiles.value.map((f) => {
      if (f.lines.length) {
        return { path: f.path, mode: "lines", lines: Object.keys(sel[f.path]).map(Number).sort((a, b) => a - b), wcHash: f.wc_hash || null };
      }
      return { path: f.path, mode: "all", lines: [] };
    });
    report.value = await invoke("vcs_patch_apply", { proj: m.pid, zipPath: zipPath.value.trim(), selections });
    const r = report.value;
    toast(`导入完成：成功 ${r.applied}，跳过 ${r.skipped}，失败 ${r.failed}`, r.failed > 0);
  } catch (e) {
    toast(String(e), true);
  } finally {
    applying.value = false;
  }
}
function apply() {
  if (!pickedFiles.value.length) return;
  doApply();
}
</script>

<style scoped>
.pi-loadbar { display: flex; gap: 8px; margin-bottom: 8px; }
.pi-rejected { margin-bottom: 8px; }
.pi-reject-line { color: #f53f3f; font-size: var(--sp-text-sm); }
.pi-summary {
  display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
  padding: 6px 0; border-top: 1px solid var(--sp-glass-border, #e5e6eb);
  font-size: var(--sp-text-sm); color: var(--sp-ink-2);
}
.pi-tag { font-size: 11px; padding: 0 6px; border-radius: 3px; line-height: 18px; white-space: nowrap; }
.pi-tag.new { background: color-mix(in srgb, #00b42a 15%, transparent); color: #00b42a; }
.pi-tag.changed { background: color-mix(in srgb, #ff7d00 15%, transparent); color: #ff7d00; }
.pi-tag.binary, .pi-tag.oversize { background: color-mix(in srgb, #86909c 20%, transparent); color: var(--sp-ink-2); }
.pi-tag.same { background: transparent; color: var(--sp-ink-3); }
.pi-tag.conflict { background: color-mix(in srgb, #f53f3f 15%, transparent); color: #f53f3f; }
.pi-tag.ok { background: color-mix(in srgb, #00b42a 15%, transparent); color: #00b42a; }
.pi-tag.skip { background: color-mix(in srgb, #ff7d00 15%, transparent); color: #ff7d00; }
.pi-tag.fail { background: color-mix(in srgb, #f53f3f 15%, transparent); color: #f53f3f; }
.pi-files { max-height: 380px; overflow-y: auto; border: 1px solid var(--sp-glass-border, #e5e6eb); border-radius: 6px; }
.pi-file { border-bottom: 1px solid var(--sp-glass-border, #e5e6eb); }
.pi-file:last-child { border-bottom: 0; }
.pi-file.same { opacity: 0.55; }
.pi-file-head {
  display: flex; align-items: center; padding: 6px 8px; cursor: pointer;
  user-select: none; font-size: var(--sp-text-sm);
}
.pi-file-head:hover { background: var(--sp-bg-hover); }
.pi-file.conflict .pi-path { color: #f53f3f; }
.pi-file-check { display: flex; align-items: center; gap: 8px; flex: 1; min-width: 0; }
.pi-path { font-family: var(--sp-font-mono); color: var(--sp-ink-1); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pi-conflict { color: #f53f3f; font-size: 11px; white-space: nowrap; }
.pi-count { color: var(--sp-ink-3); font-size: 11px; white-space: nowrap; margin-right: 4px; }
.pi-warning { padding: 4px 10px; color: #ff7d00; font-size: var(--sp-text-sm); }
.pi-lines { max-height: 260px; overflow-y: auto; background: color-mix(in srgb, var(--sp-ink-3) 5%, transparent); }
.pi-line {
  display: flex; align-items: center; gap: 6px; padding: 0 8px;
  font-family: var(--sp-font-mono); font-size: 12px; line-height: 20px; white-space: nowrap;
}
.pi-line.ins { background: color-mix(in srgb, #00b42a 10%, transparent); color: #00b42a; }
.pi-line.del { background: color-mix(in srgb, #f53f3f 10%, transparent); color: #f53f3f; text-decoration: line-through; }
.pi-line.ctx { color: var(--sp-ink-3); }
.pi-cb-space { width: 14px; display: inline-block; }
.pi-no {
  min-width: 34px; text-align: right; color: var(--sp-ink-3); font-size: 11px;
  user-select: none; display: inline-block; flex-shrink: 0;
}
.pi-text { flex: 1; overflow: hidden; text-overflow: ellipsis; }
.pi-binary-note { padding: 6px 10px; color: var(--sp-ink-3); font-size: var(--sp-text-sm); }
.pi-applybar {
  display: flex; align-items: center; gap: 10px; padding: 8px 0 0;
  border-top: 1px solid var(--sp-glass-border, #e5e6eb); margin-top: 8px;
}
.pi-pick { font-size: var(--sp-text-sm); color: var(--sp-ink-2); }
.pi-report {
  margin-top: 8px; padding-top: 6px; border-top: 1px solid var(--sp-glass-border, #e5e6eb);
  max-height: 160px; overflow-y: auto;
}
.pi-report-sum { display: flex; gap: 8px; margin-bottom: 4px; }
.pi-report-line {
  display: flex; gap: 8px; align-items: baseline; font-size: var(--sp-text-sm);
  line-height: 20px;
}
.pi-report-line .pi-act { flex-shrink: 0; }
.pi-report-line.applied .pi-act { color: #00b42a; }
.pi-report-line.skipped .pi-act { color: #ff7d00; }
.pi-report-line.failed .pi-act, .pi-report-line.failed .pi-path { color: #f53f3f; }
.pi-report-line .pi-detail { color: var(--sp-ink-3); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
