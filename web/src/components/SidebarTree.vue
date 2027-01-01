<template>
  <nav class="sp-tree">
    <div v-if="!store.projects.length" class="empty-hint">还没有项目<br />点上方「＋ 项目」创建</div>
    <div v-for="p in store.projects" :key="p.id" class="proj-group">
      <div
        class="proj-head"
        :class="{ active: (store.view === 'project' || store.view === 'proxy') && store.projectHome === p.id, dragging: drag.kind === 'proj' && drag.key === p.id }"
        draggable="true"
        @click="openProjectTab(p.id)"
        @contextmenu.prevent="projMenu($event, p.id)"
        @dragstart="dragStart($event, 'proj', p.id)"
        @dragend="dragEnd"
        @dragover="dragOver($event, 'proj', p.id, $event.currentTarget)"
        @drop="drop($event)"
      >
        <div class="p-row1">
          <button class="p-tw" :class="{ collapsed: isCollapsed(p.id) }"
                  :title="isCollapsed(p.id) ? '展开服务列表' : '收起服务列表'"
                  @click.stop="toggleCollapse(p.id)"><SpIcon name="chevron-down" :size="11" /></button>
          <span class="p-name" :title="p.name">{{ p.name }}</span>
          <span class="p-id" :title="p.id">({{ p.id }})</span>
          <span class="p-actions" @click.stop>
            <button class="p-btn" :class="{ loading: pBusy(p, 'start') }" :disabled="pLocked(p)"
                    title="一键启动全部服务（按依赖顺序）" @click="projAction(p.id, 'proj_start')"><SpIcon name="play" :size="11" /></button>
            <button class="p-btn" :class="{ loading: pBusy(p, 'stop') }" :disabled="pLocked(p)"
                    title="一键停止全部服务（按依赖逆序）" @click="projAction(p.id, 'proj_stop')"><SpIcon name="square" :size="11" /></button>
            <button class="p-btn" title="克隆项目（含全部服务）" @click="projMenuAct('clone', p.id)"><SpIcon name="copy" :size="11" /></button>
            <button class="p-btn" title="编辑项目（ID/名称/备注/工作空间）" @click="projMenuAct('edit', p.id)"><SpIcon name="pencil" :size="11" /></button>
            <button class="p-btn" title="打开终端（以项目工作空间为起始目录）" @click="projMenuAct('term', p.id)"><SpIcon name="terminal" :size="11" /></button>
            <button class="p-btn" :disabled="!p.workdir" :title="p.workdir ? '在 VS Code 中打开项目工作空间' : '未绑定工作空间，请先编辑项目配置工作目录'" @click="projMenuAct('vscode', p.id)"><SpIcon name="code" :size="11" /></button>
          </span>
        </div>
        <div v-if="p.workdir && !isCollapsed(p.id)" class="p-ws" :title="`工作空间: ${p.workdir}`"><SpIcon name="git" :size="11" /> {{ baseName(p.workdir) }}</div>
        <div v-else-if="isCollapsed(p.id) && itemsOf(p).length" class="p-ws">{{ itemsOf(p).length }} 个服务</div>
      </div>
      <template v-if="!isCollapsed(p.id)">
        <div v-if="!itemsOf(p).length" class="tree-empty-hint">
          （暂无服务，点上方「＋ 服务」添加）
        </div>
        <div
          v-for="r in itemsOf(p)"
          :key="`${r.proj_id}/${r.id}`"
          class="svc-row"
          :class="{ active: store.selected === `${r.proj_id}/${r.id}`, dragging: drag.kind === 'svc' && drag.key === `${r.proj_id}/${r.id}` }"
          draggable="true"
          :title="`${r.proj_id}/${r.id} · ${r.name}\n${r.command}`"
          @click="openServiceTab(`${r.proj_id}/${r.id}`)"
          @contextmenu.prevent="svcMenu($event, `${r.proj_id}/${r.id}`)"
          @dragstart="dragStart($event, 'svc', `${r.proj_id}/${r.id}`)"
          @dragend="dragEnd"
          @dragover="dragOver($event, 'svc', `${r.proj_id}/${r.id}`, $event.currentTarget)"
          @drop="drop($event)"
        >
          <span class="dot" :class="stateClsOf(r)"></span>
          <span class="s-row-main">
            <span class="s-id">{{ r.id }}</span>
            <span class="s-state" :class="stateClsOf(r)">{{ stateText(r) }}</span>
          </span>
          <span class="s-name">{{ r.name }}</span>
        </div>
      </template>
    </div>
  </nav>
</template>

<script setup>
import { reactive } from "vue";
import { invoke } from "../lib/ipc.js";
import SpIcon from "./SpIcon.vue";
import {
  store, openServiceTab, openProjectTab, projAction, projMenuAct,
  doAction, stateText, stateClsOf, rowBusy, openCtxMenu, toast, refresh,
} from "../stores/store.js";

function itemsOf(p) {
  return store.rows.filter((r) => r.proj_id === p.id);
}
function baseName(wd) {
  return wd.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
}
function pLocked(p) {
  return store.projLock.has(p.id);
}
function pBusy(p, act) {
  return store.projBusyAct.get(p.id) === act;
}

// ---------------- 分组折叠（纯显示层状态，记忆在 localStorage，不改服务数据） ----------------
const COLLAPSED_KEY = "sp-tree-collapsed";
const collapsedSet = reactive(new Set());
try {
  for (const id of JSON.parse(localStorage.getItem(COLLAPSED_KEY) || "[]")) collapsedSet.add(String(id));
} catch (_) {}
function isCollapsed(id) {
  return collapsedSet.has(id);
}
function toggleCollapse(id) {
  collapsedSet.has(id) ? collapsedSet.delete(id) : collapsedSet.add(id);
  try { localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...collapsedSet])); } catch (_) {}
}

// ---------------- 右键菜单 ----------------
function projMenu(e, pid) {
  const proj = store.projects.find((p) => p.id === pid);
  const bound = !!(proj && proj.workdir);
  openCtxMenu(
    e,
    [
      { key: "start", ico: "▶", label: "一键启动全部" },
      { key: "stop", ico: "■", label: "一键停止全部" },
      { sep: true },
      { key: "clone", ico: "⧉", label: "克隆项目" },
      { key: "edit", ico: "✎", label: "编辑项目" },
      { key: "term", ico: "⌨", label: "打开终端", disabled: !bound },
      { key: "vscode", ico: "</>", label: "在 VS Code 中打开", disabled: !bound },
      { key: "proxy", ico: "⇄", label: "反向代理" },
      { sep: true },
      { key: "vcslog", ico: "⎇", label: "提交历史", disabled: !bound },
      { key: "vcsstatus", ico: "❑", label: "待提交变更", disabled: !bound },
      { key: "patchimport", ico: "⤓", label: "导入补丁包", disabled: !bound },
      { sep: true },
      { key: "del", ico: "✕", label: "删除项目", danger: true },
    ],
    (act) => projMenuAct(act, pid),
  );
}

const SVC_ACTS = [
  { key: "start", ico: "▶", label: "启动", kbd: "Ctrl+Alt+S", cmd: "svc_start", labelAct: "启动" },
  { key: "stop", ico: "■", label: "停止", kbd: "Ctrl+Alt+X", cmd: "svc_stop", labelAct: "停止" },
  { key: "restart", ico: "⟳", label: "重启", kbd: "Ctrl+Alt+R", cmd: "svc_restart", labelAct: "重启" },
  { key: "start-nobuild", ico: "▶", label: "仅启动（跳过构建）", kbd: "先 svc build", cmd: "svc_start_nobuild", labelAct: "仅启动" },
  { key: "restart-nobuild", ico: "⟳", label: "仅重启（跳过构建）", kbd: "产物已就位", cmd: "svc_restart_nobuild", labelAct: "仅重启" },
  { key: "build-full", ico: "⟳", label: "强制全量构建", kbd: "忽略增量缓存", cmd: "svc_build_full", labelAct: "全量构建" },
  { sep: true },
  { key: "mvup", ico: "↑", label: "上移", kbd: "调整顺序" },
  { key: "mvdown", ico: "↓", label: "下移", kbd: "调整顺序" },
  { sep: true },
  { key: "edit", ico: "✎", label: "编辑", kbd: "Ctrl+Alt+E" },
  { key: "clone", ico: "⧉", label: "克隆", kbd: "Ctrl+Alt+C" },
  { sep: true },
  { key: "del", ico: "✕", label: "删除", kbd: "Ctrl+Alt+D", danger: true },
];

function svcMenu(e, key) {
  const row = store.rows.find((r) => `${r.proj_id}/${r.id}` === key);
  const running = row?.state === "running";
  const busy = rowBusy(row);
  const dis = (act) => {
    if (act === "start" || act === "start-nobuild" || act === "build-full" || act === "del") return running || busy;
    if (act === "stop") return !running && !busy;
    if (act === "restart" || act === "restart-nobuild") return !running || busy;
    if (act === "mvup" || act === "mvdown") {
      const pid = key.split("/")[0];
      const siblings = store.rows.filter((r) => r.proj_id === pid);
      const i = siblings.findIndex((r) => `${r.proj_id}/${r.id}` === key);
      return act === "mvup" ? i <= 0 : i < 0 || i >= siblings.length - 1;
    }
    return false;
  };
  openCtxMenu(
    e,
    SVC_ACTS.map((it) => (it.sep ? it : { ...it, disabled: dis(it.key) })),
    (act) => {
      if (act === "edit") return editSvc(key);
      if (act === "clone") return cloneSvc(key);
      if (act === "del") return delSvc(key);
      if (act === "mvup" || act === "mvdown") return moveSvc(key, act === "mvup" ? "up" : "down");
      const def = SVC_ACTS.find((x) => x.key === act);
      if (def?.cmd) doAction(def.cmd, def.labelAct, key);
    },
  );
}

import { editServiceFlow, cloneServiceFlow, deleteServiceFlow, moveServiceFlow, modals } from "../stores/store.js";
function editSvc(key) { editServiceFlow(key); }
function cloneSvc(key) { cloneServiceFlow(key); }
function delSvc(key) { deleteServiceFlow(key); }
function moveSvc(key, dir) { moveServiceFlow(key, dir); }

// ---------------- 拖动排序（服务限同项目内，项目全局） ----------------
const drag = reactive({ kind: null, key: null, marker: null });

function dragStart(e, kind, key) {
  drag.kind = kind;
  drag.key = key;
  e.dataTransfer.effectAllowed = "move";
  e.dataTransfer.setData("text/plain", key);
}
function dragEnd() {
  drag.kind = null;
  drag.key = null;
  clearMarkers();
}
function clearMarkers() {
  document.querySelectorAll(".drop-above, .drop-below").forEach((el) => el.classList.remove("drop-above", "drop-below"));
}
function dragOver(e, kind, key, el) {
  if (!drag.kind || !el) return;
  clearMarkers();
  if (kind !== drag.kind) return;
  if (drag.kind === "svc" && key.split("/")[0] !== drag.key.split("/")[0]) return;
  if (key === drag.key) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = "move";
  const r = el.getBoundingClientRect();
  const above = e.clientY < r.top + r.height / 2;
  el.classList.add(above ? "drop-above" : "drop-below");
  drag.marker = { el, above, key };
}
async function drop(e) {
  if (!drag.kind || !drag.marker) return;
  const t = drag.marker;
  e.preventDefault();
  const above = t.above;
  if (drag.kind === "svc") {
    const pid = drag.key.split("/")[0];
    const siblings = store.rows.filter((r) => r.proj_id === pid).map((r) => `${pid}/${r.id}`);
    const i = siblings.indexOf(drag.key);
    const ti = siblings.indexOf(t.key);
    if (i < 0 || ti < 0) return end();
    let ni = above ? ti : ti + 1;
    if (i < ni) ni -= 1;
    invoke("move_service_index", { key: drag.key, index: ni }).then(refresh).catch((err) => toast(`排序失败: ${err}`, true));
  } else {
    const ids = store.projects.map((p) => p.id);
    const i = ids.indexOf(drag.key);
    const ti = ids.indexOf(t.key);
    if (i < 0 || ti < 0) return end();
    let ni = above ? ti : ti + 1;
    if (i < ni) ni -= 1;
    invoke("move_project_index", { id: drag.key, index: ni }).then(refresh).catch((err) => toast(`排序失败: ${err}`, true));
  }
  end();
}
function end() {
  drag.kind = null;
  drag.key = null;
  drag.marker = null;
  clearMarkers();
}
</script>
