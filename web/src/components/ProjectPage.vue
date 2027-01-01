<template>
  <div class="page" data-kind="project">
    <section class="project-home">
      <header class="ph-head">
        <span class="ph-title">{{ headTitle }}</span>
        <span v-if="vcsInfo?.vcs" class="vcs-badge">{{ vcsInfo.vcs.toUpperCase() }}</span>
        <span class="ph-ws" :title="wsFull">{{ wsText }}</span>
        <span class="ph-spacer"></span>
        <a-button size="small" @click="openProxyTab(tab.pid)"
                  title="在标签页中打开项目反向代理：本地端口监听、前缀匹配转发与兜底直通">⇄ 反向代理</a-button>
        <a-button size="small" @click="openTerm" title="在项目工作空间目录打开终端"><SpIcon name="terminal" :size="12" /> 项目终端</a-button>
        <a-button size="small" :disabled="!proj?.workdir" @click="openVscode(proj?.workdir)"
                  :title="proj?.workdir ? `在 VS Code 中打开项目工作空间：${proj.workdir}` : '未绑定工作空间，请先编辑项目配置工作目录'">
          <SpIcon name="code" :size="12" /> VSCode
        </a-button>

        <!-- 服务状态条：一眼总览运行情况，点击直达服务页 -->
        <div v-if="svcCards.length" class="ph-status-strip">
          <button v-for="card in svcCards" :key="card.key" class="strip-chip"
                  :title="`打开服务页：${card.name}`" @click="openServiceTab(card.key)">
            <span class="dot" :class="stateClsOf(card.row)"></span>
            <span class="strip-id">{{ card.row.id }}</span>
            <span class="pill" :class="stateClsOf(card.row)">{{ stateText(card.row) }}</span>
          </button>
        </div>
      </header>

      <div class="ph-grid">
        <!-- 提交历史 -->
        <div ref="commitsCard" class="ph-card">
          <div class="ph-card-head">
            <span>提交历史</span>
            <a-button size="mini" @click="loadCommits()" title="重新加载提交历史（每 5 秒自动刷新）">刷新</a-button>
            <a-button size="mini" @click="zoomCardTo(commitsCard)" title="放大 / 还原（Esc 也可还原）">⛶</a-button>
          </div>
          <div class="ph-body ph-commits">
            <div v-if="!commits.length" class="ph-empty">{{ commitsHint }}</div>
            <div v-for="(c, i) in commits" :key="c.revision || i" class="commit">
              <div class="commit-head">
                <span class="commit-rev">{{ c.revision.slice(0, 8) }}</span>
                <span class="commit-author">{{ c.author }}</span>
                <span class="commit-date">{{ fmtDate(c.date) }}</span>
              </div>
              <div class="commit-msg">{{ c.message }}</div>
              <details v-if="c.files.length" class="commit-files">
                <summary>变更文件（{{ c.files.length }}）</summary>
                <div v-for="(f, j) in c.files" :key="j" class="commit-file clickable" title="点击查看该文件的差异"
                     @click="openDiff(c.revision, f)">
                  <span class="chg-act-badge" :class="chgActCls(f.action)">{{ f.action }}</span>
                  <span class="chg-path">{{ f.path }}</span>
                </div>
              </details>
            </div>
          </div>
        </div>

        <!-- 待提交变更 -->
        <div ref="changesCard" class="ph-card">
          <div class="ph-card-head">
            <span>待提交变更</span>
            <span v-if="selCount" class="ph-empty" style="padding: 0">已选 {{ selCount }}</span>
            <a-button size="mini" @click="toggleView"
                      :title="`当前：${chgView === 'tree' ? '树形目录' : '平铺列表'}视图，点击切换（勾选状态保留）`">
              {{ chgView === "tree" ? "列表" : "树形" }}
            </a-button>
            <a-button size="mini" @click="openIgnore" title="查看 / 编辑忽略规则文件">忽略规则</a-button>
            <a-button size="mini" @click="loadChanges()" title="重新加载变更列表（每 5 秒自动刷新）">刷新</a-button>
            <a-button size="mini" @click="zoomCardTo(changesCard)" title="放大 / 还原（Esc 也可还原）">⛶</a-button>
          </div>
          <div class="ph-body ph-changes">
            <div v-if="!changes.length" class="ph-empty">{{ changesHint }}</div>
            <template v-else-if="chgView === 'list'">
              <div v-for="f in changes" :key="f.path" class="commit-file clickable" title="点击查看该文件与基线的差异"
                   @click="openDiff(null, f)">
                <input class="ph-chk" type="checkbox" :checked="sel.has(f.path)"
                       :disabled="svnUncommittable(f)"
                       :title="svnUncommittable(f) ? '该条目 SVN 无法直接提交（未纳管等），需先 svn add 或处理' : ''"
                       @change="onCheck(f.path, $event)" @click.stop @contextmenu.prevent="igMenu($event, f.path)" />
                <span class="chg-act-badge" :class="chgActCls(f.action)">{{ f.action }}</span>
                <span class="chg-path">{{ f.path }}</span>
              </div>
            </template>
            <template v-else-if="chgView === 'tree'">
              <template v-for="row in flatRows" :key="(row.type === 'dir' ? 'd:' : 'f:') + (row.path || row.f.path)">
                <!-- 目录行：折叠箭头 + 批量勾选子树 -->
                <div v-if="row.type === 'dir'" class="commit-file chg-dir" :style="{ paddingLeft: row.depth * 16 + 'px' }"
                     @click="toggleDir(row.path)">
                  <input class="ph-chk" type="checkbox" :checked="row.allSelected" :indeterminate.prop="row.indeterminate"
                         @change="onDirCheck(row.all, $event)" @click.stop />
                  <span class="chg-act-badge">{{ collapsed.get(row.path) ? "▸" : "▾" }}</span>
                  <span class="chg-path">{{ row.label }}</span>
                </div>
                <!-- 文件行 -->
                <div v-else class="commit-file clickable" :style="{ paddingLeft: row.depth * 16 + 'px' }"
                     title="点击查看该文件与基线的差异" @click="openDiff(null, row.f)">
                  <input class="ph-chk" type="checkbox" :checked="sel.has(row.f.path)" :disabled="svnUncommittable(row.f)"
                         :title="svnUncommittable(row.f) ? '该条目 SVN 无法直接提交（未纳管等），需先 svn add 或处理' : ''"
                         @change="onCheck(row.f.path, $event)" @click.stop @contextmenu.prevent="igMenu($event, row.f.path)" />
                  <span class="chg-act-badge" :class="chgActCls(row.f.action)">{{ row.f.action }}</span>
                  <span class="chg-path">{{ row.f.name }}</span>
                </div>
              </template>
            </template>
          </div>
          <div v-if="canCommit" class="ph-commit-bar">
            <a-input v-model="commitMsg" size="small" placeholder="提交信息（必填）" />
            <a-button size="small" :loading="committing" :disabled="!selCount" @click="doCommit(false)"
                      title="仅提交选中的文件">提交</a-button>
            <a-button type="primary" size="small" :loading="committing" :disabled="!selCount"
                      :title="vcsInfo?.vcs === 'svn' ? 'SVN 没有推送概念，点击等同「提交」' : '提交选中文件后推送到远程（Git）'"
                      @click="doCommit(true)">提交并推送</a-button>
          </div>
        </div>
      </div>

      <!-- 端口检测 -->
      <div ref="portsCard" class="ph-card ph-ports-card">
        <div class="ph-card-head">
          <span>端口检测</span>
          <span v-if="mine.size" class="ph-empty" style="padding: 0">占用 {{ owned.length }} 项 / 配置 {{ mine.size }} 端口</span>
          <span class="ph-spacer"></span>
          <a-input v-model="portInput" size="mini" style="width: 130px" placeholder="端口号或 PID"
                   @keydown.enter="manualKill" />
          <a-button size="mini" @click="manualKill" title="清理指定端口或 PID 的占用进程（不限于列表内端口）">清理</a-button>
          <a-button size="mini" @click="killAll" title="强制结束列表中全部占用进程（本项目端口）">一键清理</a-button>
          <a-button size="mini" @click="loadPorts" title="重新检测端口占用">刷新</a-button>
        </div>
        <div class="ph-body">
          <div v-if="!mine.size" class="ph-empty">本项目没有服务配置监听端口（编辑服务配置端口后，这里只检测这些端口）</div>
          <div v-else class="port-row port-head">
            <span>端口号</span><span>PID</span><span>进程</span><span></span>
          </div>
          <div v-for="o in owned" :key="`${o.port}:${o.pid}`" class="port-row">
            <span class="port-num mono">
              <span class="port-plain">{{ o.port }}</span>
              <em v-for="sid in mine.get(o.port)" :key="sid" class="port-badge"
                  :title="`本项目服务 ${sid} 配置的端口`">{{ sid }}</em>
            </span>
            <span class="mono">{{ o.pid }}</span>
            <span class="port-name" :title="o.name">{{ o.name }}</span>
            <a-button size="mini" :title="`强制结束 ${o.name} (PID ${o.pid})，释放端口 ${o.port}`"
                      @click="confirmKill([o])">清理</a-button>
          </div>
          <div v-for="[p, sids] in freePorts" :key="p" class="port-row port-free">
            <span class="port-num mono">
              <span class="port-plain">{{ p }}</span>
              <em class="port-badge" :title="`本项目服务 ${sids.join('/')} 配置的端口`">{{ sids.join("/") }}</em>
            </span>
            <span>—</span>
            <span>空闲</span>
            <span></span>
          </div>
          <div v-if="mine.size && !owned.length && !freePorts.size" class="ph-empty">检测中…</div>
        </div>
        <div v-if="portResult.length" class="ph-port-result">
          <div v-for="(o, i) in portResult" :key="i" class="port-result-line" :class="o.ok ? 'ok' : 'fail'">
            {{ o.ok ? "✓" : "✗" }} {{ o.name }}（PID {{ o.pid }}）：{{ o.msg }}
          </div>
        </div>
      </div>

      <!-- 每服务日志卡 -->
      <div class="ph-logs">
        <div v-if="!svcCards.length" class="ph-empty">该项目还没有服务，可在左侧「＋ 服务」添加</div>
        <div v-for="card in svcCards" :ref="(el) => cardEls.set(card.key, el)" :key="card.key" class="ph-log-card"
             :data-key="card.key">
          <div class="ph-log-head">
            <span class="ph-log-name">{{ card.name }}</span>
            <span class="pill" :class="stateClsOf(card.row)">{{ stateText(card.row) }}</span>
            <span class="ph-log-spacer"></span>
            <a-button type="primary" status="success" size="mini" :disabled="card.row.state === 'running' || rowBusy(card.row)"
                      title="启动该服务" @click="doAction('svc_start', '启动', card.key)"><SpIcon name="play" :size="11" /> 启动</a-button>
            <a-button status="danger" size="mini" :disabled="card.row.state !== 'running' && !rowBusy(card.row)"
                      title="停止该服务" @click="doAction('svc_stop', '停止', card.key)"><SpIcon name="square" :size="11" /> 停止</a-button>
            <a-button status="warning" size="mini" :disabled="card.row.state !== 'running' || rowBusy(card.row)"
                      title="重启该服务" @click="doAction('svc_restart', '重启', card.key)"><SpIcon name="refresh" :size="11" /> 重启</a-button>
            <a-button size="mini" @click="card.buf.autoscroll = !card.buf.autoscroll"
                      :title="card.buf.autoscroll ? '暂停自动滚动（当前开启）' : '恢复自动滚动（当前暂停）'">
              <SpIcon :name="card.buf.autoscroll ? 'pause' : 'play'" :size="11" /> 滚动
            </a-button>
            <a-button size="mini" @click="clearCard(card)" title="清空当前显示（不影响日志文件）">清屏</a-button>
            <a-button size="mini" @click="zoomCardTo(cardEls.get(card.key))" title="放大 / 还原（Esc 也可还原）">⛶</a-button>
          </div>
          <LogView :buf="card.buf" placeholder="（暂无日志）" />
        </div>
      </div>
    </section>
  </div>
</template>

<script setup>
import { computed, inject, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { invoke } from "../lib/ipc.js";
import SpIcon from "./SpIcon.vue";
import {
  store, modals, openCtxMenu, toast, confirmBox, doAction, refresh, openVscode,
  stateText, stateClsOf, rowBusy, loadPhSvcTail, makeLogBuf, commitLog, openServiceTab, openProxyTab,
} from "../stores/store.js";
import { clearLogView } from "../lib/logbuffer.js";
import { chgActCls } from "../lib/format.js";
import { fmtDate } from "../lib/format.js";
import LogView from "./LogView.vue";

const props = defineProps({ tab: { type: Object, required: true } });

// ---------------- 页头 ----------------
const proj = computed(() => store.projects.find((p) => p.id === props.tab.pid));
const headTitle = computed(() => (proj.value ? `${proj.value.name} (${props.tab.pid})` : props.tab.pid));
const wsText = computed(() => (proj.value?.workdir ? `工作空间: ${proj.value.workdir}` : "未绑定工作空间"));
const wsFull = computed(() => proj.value?.workdir || "");
const vcsInfo = ref(null);

// 卡片放大（App.vue provide）
const zoomCtl = inject("zoom", { zoom: () => {}, restore: () => {} });
// 左栏三张卡的元素引用（模板 ref 必须在 setup 中声明，否则放大按钮拿到 undefined 静默失效）
const commitsCard = ref(null);
const changesCard = ref(null);
const portsCard = ref(null);
function zoomCardTo(el) {
  if (el) zoomCtl.zoom(el);
}

function openTerm() {
  openProjectTerminal(props.tab.pid);
}
import { openProjectTerminal } from "../stores/term.js";

// ---------------- 提交历史 ----------------
const commits = ref([]);
const commitsHint = ref("加载中…");

// 点击变更文件行：查看差异（rev 为 null → 待提交变更 vs 基线）
function openDiff(rev, f) {
  Object.assign(modals.vcsdiff, { pid: props.tab.pid, rev, path: f.path, action: f.action, visible: true });
}

const commitSig = (list) => (list || []).map((c) => `${c.revision}\u0000${c.message}`).join("\u0001");
const changeSig = (list) => (list || []).map((f) => `${f.path}\u0000${f.action}`).join("\u0001");

function applyCommits(list) {
  const next = Array.isArray(list) ? list : [];
  // 内容未变不替换数组：周期刷新零重渲染，提交文件的折叠状态也保持不变
  if (commitSig(commits.value) !== commitSig(next)) commits.value = next;
  commitsHint.value = next.length ? "" : "仓库还没有提交记录";
}

function applyChanges(list) {
  const next = Array.isArray(list) ? list : [];
  // 勾选状态保留：只剔除已提交 / 已消失的路径，不打断正在进行的勾选
  const alive = new Set(next.map((f) => f.path));
  for (const p of [...sel]) if (!alive.has(p)) sel.delete(p);
  if (changeSig(changes.value) !== changeSig(next)) changes.value = next;
  changesHint.value = next.length ? "" : "工作区干净，没有待提交的变更";
}

async function loadCommits(silent = false) {
  if (!silent) commitsHint.value = "加载中…";
  try {
    const info = await invoke("vcs_info", { proj: props.tab.pid });
    vcsInfo.value = info;
    if (!info.workdir) {
      commits.value = [];
      commitsHint.value = "项目未绑定工作空间，可在「编辑项目」中绑定后查看";
      return;
    }
    if (!info.vcs) {
      commits.value = [];
      commitsHint.value = "工作目录未检测到 Git/SVN 仓库（.git 或 .svn）";
      return;
    }
    applyCommits(await invoke("vcs_log", { proj: props.tab.pid, limit: 10 }));
  } catch (e) {
    if (silent) return; // 自动刷新失败静默，保留上次成功数据
    commits.value = [];
    commitsHint.value = String(e);
  }
}

// ---------------- 待提交变更 ----------------
const changes = ref([]);
const changesHint = ref("加载中…");
const sel = reactive(new Set());
// 变更视图模式（list / tree）持久化到本地，下次打开沿用上次选择
const CHG_VIEW_KEY = "sp-chg-view";
function readChgView() {
  try { return localStorage.getItem(CHG_VIEW_KEY) === "tree" ? "tree" : "list"; } catch (_) { return "list"; }
}
const chgView = ref(readChgView());
const collapsed = reactive(new Map());
const commitMsg = ref("");
const committing = ref(false);

const canCommit = computed(() => !!(vcsInfo.value?.workdir && vcsInfo.value?.vcs && changes.value.length));
const selCount = computed(() => sel.size);

// 变更路径 → 目录树（仅树形视图消费）
const tree = computed(() => {
  const root = { dirs: new Map(), files: [] };
  for (const f of changes.value) {
    const parts = f.path.replace(/\\/g, "/").split("/");
    let node = root;
    for (let i = 0; i < parts.length - 1; i++) {
      const seg = parts[i];
      if (!node.dirs.has(seg)) node.dirs.set(seg, { dirs: new Map(), files: [] });
      node = node.dirs.get(seg);
    }
    node.files.push({ name: parts[parts.length - 1], path: f.path, action: f.action });
  }
  return root;
});
function collectChgPaths(node, out) {
  for (const f of node.files) out.push(f.path);
  for (const d of node.dirs.values()) collectChgPaths(d, out);
  return out;
}

// 树形视图 → 展平渲染行（目录折叠状态按完整路径记忆；文件在目录展开时逐层下挂）
const flatRows = computed(() => {
  const rows = [];
  const walk = (node, prefix, depth) => {
    for (const [name, sub] of [...node.dirs.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
      const dirPath = prefix ? `${prefix}/${name}` : name;
      const all = collectChgPaths(sub, []);
      const selected = all.filter((p) => sel.has(p)).length;
      rows.push({
        type: "dir", path: dirPath, label: `${name}/`, depth,
        all,
        allSelected: all.length > 0 && selected === all.length,
        indeterminate: selected > 0 && selected < all.length,
      });
      if (!collapsed.get(dirPath)) walk(sub, dirPath, depth + 1);
    }
    for (const f of [...node.files].sort((a, b) => a.name.localeCompare(b.name))) {
      rows.push({ type: "file", f, depth });
    }
  };
  walk(tree.value, "", 0);
  return rows;
});

function svnUncommittable(f) {
  return vcsInfo.value?.vcs === "svn" && ["?", "!", "X", "~"].includes(f.action);
}
function onCheck(path, e) {
  e.target.checked ? sel.add(path) : sel.delete(path);
}
function toggleDir(path) {
  collapsed.set(path, !collapsed.get(path));
}
function onDirCheck(all, e) {
  for (const p of all) {
    e.target.checked ? sel.add(p) : sel.delete(p);
  }
  // 强制重渲染勾选态
  sel.add("__tick__");
  sel.delete("__tick__");
}
function toggleView() {
  chgView.value = chgView.value === "tree" ? "list" : "tree";
  try { localStorage.setItem(CHG_VIEW_KEY, chgView.value); } catch (_) {}
}

async function loadChanges(silent = false) {
  if (!silent) changesHint.value = "加载中…";
  try {
    const info = await invoke("vcs_info", { proj: props.tab.pid });
    vcsInfo.value = info;
    if (!info.workdir) {
      changes.value = [];
      sel.clear();
      changesHint.value = "项目未绑定工作空间，可在「编辑项目」中绑定后查看";
      return;
    }
    if (!info.vcs) {
      changes.value = [];
      sel.clear();
      changesHint.value = "工作目录未检测到 Git/SVN 仓库（.git 或 .svn）";
      return;
    }
    applyChanges(await invoke("vcs_status", { proj: props.tab.pid }));
  } catch (e) {
    if (silent) return; // 自动刷新失败静默，保留上次成功数据
    changes.value = [];
    sel.clear();
    changesHint.value = String(e);
  }
}

// ---------------- 自动刷新（提交历史 + 待提交变更） ----------------
const VCS_REFRESH_MS = 5000;
let vcsTimer = null;
let vcsRefreshing = false;

function vcsPageVisible() {
  return document.visibilityState === "visible" && store.activeTabId === props.tab.id;
}

// 周期静默刷新：一次 vcs_info 后并发拉取提交历史与待提交变更；
// 失败静默保留上次数据，勾选 / 提交信息 / 折叠状态均不打断
async function autoRefreshVcs() {
  if (vcsRefreshing || !vcsPageVisible()) return;
  vcsRefreshing = true;
  try {
    const info = await invoke("vcs_info", { proj: props.tab.pid });
    vcsInfo.value = info;
    if (!info.workdir) {
      commits.value = [];
      changes.value = [];
      sel.clear();
      commitsHint.value = "项目未绑定工作空间，可在「编辑项目」中绑定后查看";
      changesHint.value = commitsHint.value;
      return;
    }
    if (!info.vcs) {
      commits.value = [];
      changes.value = [];
      sel.clear();
      commitsHint.value = "工作目录未检测到 Git/SVN 仓库（.git 或 .svn）";
      changesHint.value = commitsHint.value;
      return;
    }
    const [log, st] = await Promise.all([
      invoke("vcs_log", { proj: props.tab.pid, limit: 10 }),
      invoke("vcs_status", { proj: props.tab.pid }),
    ]);
    applyCommits(log);
    applyChanges(st);
  } catch (_) {
    /* 自动刷新失败静默：保留上次成功数据，下个周期重试 */
  } finally {
    vcsRefreshing = false;
  }
}

function onVcsVisibility() {
  if (document.visibilityState === "visible") autoRefreshVcs();
}

async function doCommit(push) {
  const msg = commitMsg.value.trim();
  if (!msg) return toast("请先填写提交信息", true);
  if (!sel.size) return toast("请先勾选要提交的文件", true);
  committing.value = true;
  try {
    const summary = await invoke("vcs_commit", {
      proj: props.tab.pid, files: [...sel], message: msg, push,
    });
    toast(`提交完成：${summary}`, false);
    commitMsg.value = "";
    sel.clear();
    await Promise.all([loadChanges(), loadCommits()]);
  } catch (e) {
    toast(`提交失败: ${e}`, true);
  } finally {
    committing.value = false;
  }
}

// ---------------- 忽略规则 ----------------
async function openIgnore() {
  try {
    const dto = await invoke("vcs_ignore_read", { proj: props.tab.pid });
    modals.ignore.proj = props.tab.pid;
    modals.ignore.file = dto.file;
    modals.ignore.content = dto.content;
    modals.ignore.visible = true;
  } catch (e) {
    toast(String(e), true);
  }
}

// 变更行右键 → 排除菜单
function igMenu(e, path) {
  const norm = path.replace(/\\/g, "/");
  const segs = norm.split("/");
  const base = segs[segs.length - 1];
  const items = [{ key: "/" + norm, ico: "✕", label: "排除此文件（精确）" }];
  if (segs.length > 1) items.push({ key: base, ico: "≡", label: `排除同名「${base}」（任意层级）` });
  const dot = base.lastIndexOf(".");
  if (dot > 0) items.push({ key: "*." + base.slice(dot + 1), ico: "*", label: `排除 *.${base.slice(dot + 1)}（全部同类型）` });
  if (segs.length > 1) {
    const parent = segs.slice(0, -1).join("/");
    items.push({ key: "/" + parent + "/", ico: "▸", label: `排除所在目录 ${parent}/（其下全部）` });
  }
  openCtxMenu(e, items, async (pattern) => {
    try {
      toast(await invoke("vcs_ignore_exclude", { proj: props.tab.pid, pattern }), false);
      loadChanges();
    } catch (err) {
      toast(String(err), true);
    }
  });
}

// ---------------- 端口检测 ----------------
const owners = ref([]);
const portInput = ref("");
const portResult = ref([]);

function projectPortMap(pid) {
  const map = new Map();
  for (const r of store.rows) {
    if (r.proj_id === pid && r.port) {
      const p = Number(r.port);
      if (!map.has(p)) map.set(p, []);
      map.get(p).push(r.id);
    }
  }
  return map;
}
const mine = computed(() => projectPortMap(props.tab.pid));
const owned = computed(() => owners.value.filter((o) => mine.value.has(o.port)));
const freePorts = computed(() => {
  const busy = new Set(owned.value.map((o) => o.port));
  const out = new Map();
  for (const [p, sids] of [...mine.value].sort((a, b) => a[0] - b[0])) {
    if (!busy.has(p)) out.set(p, sids);
  }
  return out;
});

async function loadPorts() {
  try {
    owners.value = await invoke("list_ports");
  } catch (e) {
    owners.value = [];
    toast("检测失败：" + e, true);
  }
}

function confirmKill(targets) {
  const desc = [...new Map(targets.map((x) => [x.pid, x])).values()]
    .map((x) => `${x.name}（PID ${x.pid}${x.port ? "，端口 " + x.port : ""}）`)
    .join("、");
  confirmBox(`确定强制结束以下进程？\n${desc}\n\n进程内未保存的数据将丢失，被清理的服务需重新启动。`, async () => {
    await runKill([...new Set(targets.map((x) => x.pid))]);
  });
}

async function runKill(pids) {
  try {
    const outcomes = await invoke("kill_pids", { pids });
    portResult.value = outcomes;
    const okN = outcomes.filter((o) => o.ok).length;
    const failN = outcomes.length - okN;
    if (failN === 0) toast(`已结束 ${okN} 个进程`);
    else toast(`清理完成：${okN} 成功 / ${failN} 失败`, okN === 0);
    loadPorts();
  } catch (e) {
    toast(String(e), true);
  }
}

function killAll() {
  if (!owned.value.length) return toast("本项目没有占用中的端口", true);
  confirmKill(owned.value);
}

async function manualKill() {
  const raw = portInput.value.trim();
  if (!/^\d+$/.test(raw)) return toast("请输入数字端口号或 PID", true);
  const n = Number(raw);
  let all = [];
  try {
    all = await invoke("list_ports");
  } catch (e) {
    return toast(String(e), true);
  }
  const byPort = all.filter((o) => o.port === n);
  if (byPort.length) return confirmKill(byPort);
  const byPid = all.find((o) => o.pid === n);
  confirmKill([{ pid: n, name: byPid ? byPid.name : "未知进程", port: null }]);
}

// ---------------- 每服务日志卡（行引用随轮询刷新，缓冲只建一次） ----------------
const cardEls = new Map(); // key -> 卡片 DOM（放大用）
const svcCards = computed(() =>
  store.rows
    .filter((r) => r.proj_id === props.tab.pid)
    .map((r) => {
      const key = `${r.proj_id}/${r.id}`;
      let buf = props.tab.svcLogs.get(key);
      if (!buf) {
        buf = makeLogBuf(400);
        props.tab.svcLogs.set(key, buf);
        loadPhSvcTail(props.tab, key); // 首次出现：从尾部预热
      }
      return { key, row: r, buf, name: r.name ? `${r.name} (${r.id})` : r.id };
    }),
);
// 服务被删除：对应缓冲一并清理
watch(
  () => store.rows.map((r) => `${r.proj_id}/${r.id}`).join("|"),
  () => {
    const alive = new Set(store.rows.filter((r) => r.proj_id === props.tab.pid).map((r) => `${r.proj_id}/${r.id}`));
    for (const key of [...props.tab.svcLogs.keys()]) {
      if (!alive.has(key)) props.tab.svcLogs.delete(key);
    }
  },
);

function clearCard(card) {
  clearLogView(card.buf);
  commitLog(card.buf);
}

// 切回本项目标签页时立即刷新一次（不等下一个周期）
watch(
  () => store.activeTabId === props.tab.id,
  (active) => { if (active) autoRefreshVcs(); },
);

onMounted(() => {
  loadCommits();
  loadChanges();
  setTimeout(loadPorts, 400); // 错峰：避免冷启动瞬时并发突刺
  vcsTimer = setInterval(autoRefreshVcs, VCS_REFRESH_MS);
  document.addEventListener("visibilitychange", onVcsVisibility);
});

onUnmounted(() => {
  if (vcsTimer) clearInterval(vcsTimer);
  document.removeEventListener("visibilitychange", onVcsVisibility);
});
</script>
