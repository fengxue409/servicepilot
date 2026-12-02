<template>
  <a-modal :visible="visible" title="Classpath 条目" :width="680" unmount-on-close
           :footer="true" @cancel="cancel" @close="cancel">
    <template #header>
      <div>Classpath 条目 <span class="ph-empty" style="display:inline; padding:0">（启动时注入 CLASSPATH 环境变量，java 默认读取）</span></div>
    </template>
    <a-input v-model="filter" size="small" placeholder="关键字筛选条目，如 boot、lib、classes；留空显示全部" />
    <div v-if="filter && !filteredItems.length" class="kv-empty-hint">无匹配条目</div>

    <!-- 条目列表（>6 条折叠，只显示前 4 条） -->
    <div class="kv-editor" style="margin-top: 8px">
      <div v-for="(item, i) in foldedItems" :key="i" class="kv-row cp">
        <a-input v-model="item.v" size="small" placeholder="jar 包或 classes 目录路径，如 D:/x/target/app.jar" />
        <button class="kv-x" title="删除此条目" @click="items.splice(i, 1)">×</button>
      </div>
    </div>
    <a-button v-if="hiddenCount > 0" size="mini" type="text" @click="expanded = !expanded">
      {{ expanded ? "收起" : `… 还有 ${hiddenCount} 条，点击展开` }}
    </a-button>

    <!-- 扫描选择面板 -->
    <div v-if="pickOpen" class="cp-pick">
      <div class="cp-pick-bar">
        <a-input v-model="pickFilter" size="small" placeholder="关键字筛选，如 boot、lib、classes；留空显示全部" />
      </div>
      <div v-for="g in pickGroups" :key="g.dir" class="cp-group">
        <div class="cp-item cp-group-head">
          <span></span>
          <code class="cp-name" :title="g.dir">{{ g.rel }}</code>
          <span class="cp-badge">{{ g.items.length }} 条</span>
          <span></span><span></span>
        </div>
        <div class="cp-item cp-item-head">
          <span></span><span>文件名</span><span class="cp-num">大小</span><span class="cp-num">修改时间</span><span></span>
        </div>
        <label v-for="e in g.items" :key="e.path" class="cp-item" :class="{ 'cp-filtered': pickHidden(e) }">
          <input v-model="e.checked" type="checkbox" />
          <code class="cp-name" :title="e.path">{{ e.rel }}</code>
          <span class="cp-num">{{ fmtSize(e.size) }}</span>
          <span class="cp-num">{{ fmtMtime(e.mtime) }}</span>
          <span></span>
        </label>
      </div>
      <div class="cp-meta">CLASSPATH 现有 {{ items.length }} 条 · 匹配扫描结果 {{ matchedCount }} 条</div>
      <div class="cp-pick-foot">
        <span class="cp-count">已选 {{ checkedCount }} 条</span>
        <a-button size="mini" @click="selectAll">全选</a-button>
        <a-button size="mini" @click="selectBy(/(^|\/)classes(\/|$)/i)">全选 classes</a-button>
        <a-button size="mini" @click="selectBy(/\.jar$/i)">全选 jar</a-button>
        <a-button size="mini" @click="clearAll">清空</a-button>
        <a-button size="mini" @click="pickOpen = false">取消</a-button>
        <a-button type="primary" size="mini" @click="applyPick">应用到列表</a-button>
      </div>
    </div>

    <div style="display: flex; gap: 6px; margin-top: 10px">
      <a-button size="mini" @click="addItem">＋ 添加条目</a-button>
      <a-button size="mini" @click="scan">自动扫描工作目录 jar</a-button>
    </div>
    <template #footer>
      <a-button @click="cancel">取消</a-button>
      <a-button type="primary" @click="confirm">确定</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, reactive, ref } from "vue";
import { invoke } from "../../lib/ipc.js";
import { toast } from "../../stores/store.js";
import { fmtSize, fmtMtime } from "../../lib/format.js";

const props = defineProps({
  visible: { type: Boolean, default: false },
  workdir: { type: String, default: "" },
});
const emit = defineEmits(["update:visible", "confirm"]);

const items = reactive([]); // {v}
const filter = ref("");
const expanded = ref(false);
const CP_FOLD_AT = 6, CP_FOLD_KEEP = 4;

// 模糊匹配：关键字的每个字符按顺序出现在目标串中（子序列）
function fuzzyHit(text, kw) {
  if (!kw) return true;
  let i = 0;
  for (const ch of text) {
    if (ch === kw[i]) i++;
    if (i >= kw.length) return true;
  }
  return false;
}

const filteredIdx = computed(() => {
  const kw = filter.value.trim().toLowerCase();
  return items.map((it, i) => ({ it, i, hit: !kw || fuzzyHit((it.v || "").toLowerCase(), kw) }));
});
const foldedItems = computed(() => {
  const vis = filteredIdx.value.filter((x) => x.hit);
  if (filter.value.trim()) return vis.map((x) => x.it); // 筛选期间无视折叠
  if (items.length <= CP_FOLD_AT || expanded.value) return vis.map((x) => x.it);
  return vis.slice(0, CP_FOLD_KEEP).map((x) => x.it);
});
const hiddenCount = computed(() =>
  filter.value.trim() || items.length <= CP_FOLD_AT || expanded.value ? 0 : items.length - CP_FOLD_KEEP,
);

// ---------------- 扫描选择面板 ----------------
const pickOpen = ref(false);
const pickList = reactive([]); // {path, rel, size, mtime, checked}
const pickFilter = ref("");

const wd = computed(() => props.workdir.trim().replace(/\\/g, "/").replace(/\/+$/, ""));
// 路径归一化：反斜杠→正斜杠、去首尾引号、去尾斜杠（先归一化再判盘符）
const norm = (s) => s.trim().replace(/\\/g, "/").replace(/^["']+|["']+$/g, "").replace(/\/+$/, "");
const abs = (p) => {
  const q = norm(p);
  return !wd.value || /^[a-zA-Z]:\//.test(q) || q.startsWith("/") ? q : `${wd.value}/${q}`;
};
const keyOf = (p) => abs(p).toLowerCase();
const relOf = (p) => (wd.value && p.startsWith(wd.value + "/") ? p.slice(wd.value.length + 1) : p);
// 多候选键 + 段边界后缀兜底
const cands = (p) => [...new Set([keyOf(p), norm(p).toLowerCase(), (relOf(p) || "").toLowerCase()])];
const segHit = (a, b) => a.endsWith("/" + b) || b.endsWith("/" + a);
function inCp(e) {
  const ks = cands(e.path);
  const cpKeys = items.map((it) => norm(it.v).toLowerCase()).filter(Boolean);
  return ks.some((k) => cpKeys.includes(k)) || cpKeys.some((k) => ks.some((x) => segHit(k, x)));
}

const pickGroups = computed(() => {
  const groups = new Map();
  for (const e of pickList) {
    const p = e.path;
    const i = p.lastIndexOf("/");
    const dir = i > 0 ? p.slice(0, i) : p;
    if (!groups.has(dir)) groups.set(dir, []);
    groups.get(dir).push(e);
  }
  return [...groups.entries()].map(([dir, gitems]) => ({
    dir,
    rel: relOf(dir),
    items: gitems,
  }));
});
function pickHidden(e) {
  const kw = pickFilter.value.trim().toLowerCase();
  return !!kw && !`${e.path} ${e.rel}`.toLowerCase().includes(kw);
}
const checkedCount = computed(() => pickList.filter((e) => e.checked).length);
const matchedCount = computed(() => pickList.filter(inCp).length);

function visibleItems() {
  return pickList.filter((e) => !pickHidden(e));
}
function selectAll() {
  visibleItems().forEach((e) => (e.checked = true));
}
function selectBy(re) {
  visibleItems().forEach((e) => { if (re.test(e.path)) e.checked = true; });
}
function clearAll() {
  pickList.forEach((e) => (e.checked = false));
}
function applyPick() {
  const vals = pickList.filter((e) => e.checked).map((e) => norm(e.path));
  const covered = (p) => pickList.some((e) => cands(e.path).some((x) => x === keyOf(p) || segHit(keyOf(p), x)));
  const cpKeysBefore = new Set(items.map((it) => norm(it.v).toLowerCase()).filter(Boolean));
  const curRows = items.map((it) => norm(it.v)).filter(Boolean);
  const keptRows = curRows.filter((p) => !covered(p)); // 扫描范围外的既有条目原样保留
  const seen = new Set();
  const final = [];
  for (const v of [...keptRows, ...vals]) {
    const k = keyOf(v);
    if (seen.has(k)) continue;
    seen.add(k);
    final.push(v);
  }
  const added = vals.filter((v) => !cpKeysBefore.has(keyOf(v))).length;
  const removed = [...cpKeysBefore].filter((k) => !vals.some((v) => keyOf(v) === k)).length;
  items.length = 0;
  final.forEach((v) => items.push({ v }));
  toast(`已应用到列表：共 ${final.length} 条（新增 ${added}、移除 ${removed}）`, false);
  pickOpen.value = false;
}

async function scan() {
  if (!wd.value) return toast("请先填写工作目录，再执行自动扫描", true);
  try {
    const list = await invoke("scan_classpath", { workdir: wd.value });
    if (!list.length) return toast("未扫描到 jar 或 classes 目录（检查工作目录是否正确）", true);
    pickList.length = 0;
    for (const e of list) {
      pickList.push({ path: e.path, rel: relOf(e.path), size: e.size, mtime: e.mtime, checked: inCp(e) });
    }
    pickFilter.value = "";
    pickOpen.value = true;
  } catch (e) {
    toast(String(e), true);
  }
}

function addItem() {
  items.push({ v: "" });
  expanded.value = true;
}

// ---------------- 对外接口 ----------------
function open(vals) {
  items.length = 0;
  vals.forEach((v) => items.push({ v }));
  filter.value = "";
  expanded.value = false;
  pickOpen.value = false;
  emit("update:visible", true);
}
function cancel() {
  emit("update:visible", false);
}
function confirm() {
  const vals = items.map((it) => (it.v || "").trim()).filter(Boolean);
  emit("confirm", vals);
}
defineExpose({ open });
</script>
