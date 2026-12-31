<template>
  <div class="sp-shell">
    <!-- 环境光背景：静态一层（光晕 + 细网格 + 细颗粒），所有玻璃面板从它取色 -->
    <div class="sp-bg" aria-hidden="true">
      <div class="sp-bg-glow"></div>
      <div class="sp-bg-grid"></div>
      <div class="sp-bg-noise"></div>
    </div>
    <div class="sp-layout">
    <!-- 侧栏 -->
    <aside class="sp-side" :class="{ open: sideOpen }" @click="onSideClick">
      <div class="sp-brand" data-tauri-drag-region>
        <svg viewBox="0 0 24 24" aria-hidden="true" data-tauri-drag-region>
          <polygon points="12,1.5 2,6.5 12,11.5 22,6.5" fill="#3b63e0"></polygon>
          <polygon points="2,11.5 12,16.5 22,11.5 22,13.9 12,18.9 2,13.9" fill="#c9d6f5"></polygon>
          <polygon points="2,16.5 12,21.5 22,16.5 22,18.9 12,23.9 2,18.9" fill="#8fa8e8"></polygon>
        </svg>
        <div data-tauri-drag-region>
          <div class="sp-brand-name" data-tauri-drag-region>ServicePilot</div>
          <div class="sp-brand-sub" data-tauri-drag-region>项目管理与运维</div>
        </div>
      </div>
      <div class="sp-side-actions">
        <a-button size="small" class="sp-seg" title="新建项目（ID / 名称 / 工作空间）" @click="openAddProject"><span class="sp-seg-ico"><SpIcon name="folder-plus" :size="13" /></span><span class="sp-seg-txt">项目</span></a-button>
        <a-button size="small" class="sp-seg" title="新建服务（命令 / 目录 / 端口 / 依赖）" @click="openAddService"><span class="sp-seg-ico"><SpIcon name="layers" :size="13" /></span><span class="sp-seg-txt">服务</span></a-button>
        <span class="sp-side-sep" aria-hidden="true"></span>
        <a-button size="small" class="sp-seg" :class="{ 'sp-active': view === 'term' }" title="新建终端标签页会话（类型取设置中的默认终端）" @click="onNewTerm"><span class="sp-seg-ico"><SpIcon name="terminal" :size="13" /></span><span class="sp-seg-txt">终端</span></a-button>
        <a-button size="small" class="sp-seg" title="设置" @click="modals.settings.visible = true"><span class="sp-seg-ico"><SpIcon name="settings" :size="13" /></span><span class="sp-seg-txt">设置</span></a-button>
      </div>
      <SidebarTree />
      <transition name="fade">
        <div v-if="updPanel" class="upd-panel" :class="`upd-${updPanel.kind}`">
          <template v-if="updPanel.kind === 'downloading'">
            <div class="upd-head">
              <span class="upd-ico"><SpIcon name="arrow-up" :size="13" /></span>
              <span class="upd-title" :title="updPanel.title">{{ updPanel.title }}</span>
              <span v-if="updPanel.pct !== null" class="upd-pct">{{ updPanel.pct }}%</span>
            </div>
            <div class="upd-bar" :class="{ indet: updPanel.pct === null }">
              <div class="upd-bar-fill" :style="{ width: (updPanel.pct === null ? 35 : updPanel.pct) + '%' }"></div>
            </div>
            <div class="upd-sub">{{ updPanel.sub }}</div>
          </template>
          <template v-else-if="updPanel.kind === 'ready'">
            <div class="upd-head">
              <span class="upd-ico"><SpIcon name="arrow-up" :size="13" /></span>
              <span class="upd-title">{{ updPanel.title }}</span>
            </div>
            <div class="upd-sub">重启应用即可生效，运行中的服务不受影响；取消则下次启动时生效</div>
            <div class="upd-acts">
              <button class="upd-btn primary" @click="applyStagedClick">立即重启</button>
              <button class="upd-btn" @click="deferStagedUpdate">取消</button>
            </div>
          </template>
          <template v-else>
            <div class="upd-head upd-head-link" @click="applyStagedClick"
                 title="将在下次启动时生效；点击可立即重启">
              <span class="upd-ico"><SpIcon name="arrow-up" :size="13" /></span>
              <span class="upd-title" :title="updPanel.title">{{ updPanel.title }}</span>
            </div>
          </template>
        </div>
      </transition>
      <div class="sp-side-foot" title="版本信息">
        <span>ServicePilot v{{ store.version || "…" }}</span>
        <em v-if="hasUpdate && !store.stagedVer" class="upd-dot" title="发现新版本"></em>
        <span style="flex: 1"></span>
        <button class="upd-check" title="GitHub 仓库（源码 / 发布 / 问题反馈）" @click="openRepo"><SpIcon name="github" :size="13" /></button>
        <button class="upd-check" :class="{ loading: checking }" title="检查更新" @click="checkUpdate"><SpIcon name="refresh" :size="12" /></button>
      </div>
    </aside>

    <!-- 窄屏抽屉遮罩 -->
    <div v-if="sideOpen" class="sp-side-mask" @click="sideOpen = false"></div>

    <!-- 主区 -->
    <main class="sp-main">
      <div class="sp-topbar" data-tauri-drag-region>
        <button class="sp-nav-toggle" title="项目与服务列表" @click="sideOpen = !sideOpen"><SpIcon name="menu" :size="16" /></button>
        <TabBar data-tauri-drag-region />
        <!-- 窗口控制：Windows 原生风格，钉在顶栏右端，与标签条同行 -->
        <div class="sp-win-controls">
          <button class="sp-win-btn min" title="最小化" @mousedown.stop @click="winMin">&#x2500;</button>
          <button class="sp-win-btn max" title="最大化 / 还原" @mousedown.stop @click="winMax">&#x25A1;</button>
          <button class="sp-win-btn sp-win-close" title="关闭" @mousedown.stop @click="winClose">&#x2715;</button>
        </div>
      </div>
      <div class="sp-page-host">
        <div v-if="!store.tabs.length" class="main-empty">
          <div class="main-empty-inner">
            <div class="main-empty-ico"><SpIcon name="command" :size="34" /></div>
            <div>在左侧选择一个服务或项目即可打开标签页</div>
            <div class="main-empty-sub">多个标签页可同时保持打开，随时切换、互不干扰</div>
          </div>
        </div>

        <!-- 每个标签页一份持久组件实例，切换只切 v-show（状态/滚动/输入全保留） -->
        <ServicePage v-for="t in serviceTabs" :key="t.id" :tab="t" v-show="store.activeTabId === t.id" />
        <ProjectPage v-for="t in projectTabs" :key="t.id" :tab="t" v-show="store.activeTabId === t.id" />
        <ProxyPage v-for="t in proxyTabs" :key="t.id" :tab="t" v-show="store.activeTabId === t.id" />
        <TermPanel :visible="view === 'term'" v-show="view === 'term'" />

        <!-- 卡片放大遮罩 -->
        <div v-if="zoomActive" class="ph-zoom-overlay" @click="restoreZoom"></div>
      </div>
    </main>

    <!-- 全局浮层 -->
    <ContextMenu />
    <ConfirmHost />
    <ProjectModal />
    <ServiceModal />
    <SettingsModal />
    <UpgradeModal />
    <VcsLogModal />
    <VcsStatusModal />
    <VcsDiffModal />
    <PatchImportModal />
    <IgnoreModal />
    </div>
    <!-- 8 向边缘缩放：走 Tauri 原生拖拽，避免 JS 计算尺寸带来的抖动 -->
    <div
      v-for="e in resizeEdges"
      :key="e"
      class="sp-resize"
      :class="`sp-resize-${e}`"
      @mousedown.prevent="winResize(e)"
    ></div>
  </div>
</template>

<script setup>
import { computed, onMounted, ref, provide } from "vue";
import { invoke } from "./lib/ipc.js";
import {
  store, modals, refresh, setupHotkeys, setupWebViewWatchdog, pollLog,
  applyTheme, applyLogFont, openServiceTab, openProjectTab, onVersionClick,
  startBgPrepare, showReadyBar, confirmBox, bindTermHooks, bindCloseTermSession,
  bindUpgradeProgress, toast, deferStagedUpdate,
} from "./stores/store.js";
import { updPanelState } from "./lib/format.js";
import {
  pollTerm, newSession, openProjectTerminal, closeTermSessionFor,
  selectTermSession, bindTabLookup,
} from "./stores/term.js";
import SidebarTree from "./components/SidebarTree.vue";
import SpIcon from "./components/SpIcon.vue";
import TabBar from "./components/TabBar.vue";
import ContextMenu from "./components/ContextMenu.vue";
import ConfirmHost from "./components/ConfirmHost.vue";

// 全局禁用浏览器默认右键菜单（右键操作统一走自绘菜单）；
// 可编辑区域（输入框/文本域/终端）保留原生菜单以便复制粘贴
document.addEventListener("contextmenu", (e) => {
  if (!e.target.closest?.("input, textarea, [contenteditable], .xterm")) e.preventDefault();
}, false);
import ServicePage from "./components/ServicePage.vue";
import ProjectPage from "./components/ProjectPage.vue";
import ProxyPage from "./components/ProxyPage.vue";
import TermPanel from "./components/TermPanel.vue";
import ProjectModal from "./components/modals/ProjectModal.vue";
import ServiceModal from "./components/modals/ServiceModal.vue";
import SettingsModal from "./components/modals/SettingsModal.vue";
import UpgradeModal from "./components/modals/UpgradeModal.vue";
import VcsLogModal from "./components/modals/VcsLogModal.vue";
import VcsStatusModal from "./components/modals/VcsStatusModal.vue";
import VcsDiffModal from "./components/modals/VcsDiffModal.vue";
import PatchImportModal from "./components/modals/PatchImportModal.vue";
import IgnoreModal from "./components/modals/IgnoreModal.vue";

const serviceTabs = computed(() => store.tabs.filter((t) => t.kind === "service"));
const projectTabs = computed(() => store.tabs.filter((t) => t.kind === "project"));
const proxyTabs = computed(() => store.tabs.filter((t) => t.kind === "proxy"));

// 窄屏侧栏抽屉：仅 <=900px 生效，点击项目/服务行后自动收起
const sideOpen = ref(false);
function onSideClick(e) {
  if (window.innerWidth > 900) return;
  if (e.target?.closest?.(".proj-head, .svc-row")) sideOpen.value = false;
}
const view = computed(() => {
  const t = store.tabs.find((x) => x.id === store.activeTabId);
  return t ? t.kind : "none";
});
const hasUpdate = computed(() => !!store.latestUpdate?.has_update);
const checking = ref(false);

// 自绘标题栏的窗口控制（原生 decorations 已关闭）
const resizeEdges = ["top", "bottom", "left", "right", "top-left", "top-right", "bottom-left", "bottom-right"];
function winMin() {
  invoke("window_minimize").catch(() => {});
}
function winMax() {
  invoke("window_toggle_maximize").catch(() => {});
}
function winClose() {
  // 必须走后端 window_close 触发 CloseRequested（保留 close_to_tray 托盘行为）；
  // DOM window.close() 在 WebView2 下会被 wry 直接 DestroyWindow，绕过关闭流程导致进程残留
  if (window.__TAURI__ && !window.__SP_MOCK__) invoke("window_close").catch(() => window.close());
}
function winResize(edge) {
  invoke("window_start_resize", { edge }).catch(() => {});
}

// 左下角更新面板：下载进度 / 下载完成重启提示 / 已取消（下次启动生效）提示
const updPanel = computed(() =>
  updPanelState({
    stagedVer: store.stagedVer,
    deferred: store.upgradeDeferred,
    busy: store.upgradeBusy,
    latest: store.latestUpdate?.latest,
    progress: store.upgradeProgress,
  }),
);

// 卡片放大（ZoomHost 逻辑并入 App：provide 注册放大的卡片 el）
const zoomActive = ref(false);
provide("zoom", {
  zoom: (el) => {
    el.classList.add("zoomed");
    zoomActive.value = true;
    const body = el.querySelector(".log-body");
    if (body) body.scrollTop = body.scrollHeight;
  },
  restore: restoreZoom,
});
function restoreZoom() {
  document.querySelectorAll(".zoomed").forEach((el) => el.classList.remove("zoomed"));
  zoomActive.value = false;
}
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && zoomActive.value) restoreZoom();
});

function openAddProject() {
  modals.project.editing = null;
  modals.project.visible = true;
}
function openAddService() {
  if (store.projects.length === 0) {
    toast("请先添加项目", true);
    return;
  }
  modals.service.editing = null;
  modals.service.visible = true;
}
function onNewTerm() {
  newSession();
}
async function checkUpdate() {
  checking.value = true;
  try {
    await onVersionClick();
  } finally {
    checking.value = false;
  }
}
// 左下角 GitHub 图标：后端取 Cargo.toml repository 打系统浏览器；mock/浏览器预览直接 window.open
const REPO_URL = "https://github.com/fengxue409/servicepilot";
function openRepo() {
  if (window.__SP_MOCK__) {
    window.open(REPO_URL, "_blank");
    return;
  }
  invoke("open_repo_url").catch(() => window.open(REPO_URL, "_blank"));
}
function applyStagedClick() {
  if (!store.stagedVer) return;
  invoke("apply_update").catch((e) => toast(`重启替换失败: ${e}`, true));
}

onMounted(async () => {
  // 终端粘合：term.js 不反向依赖 store.js，此处注入
  bindTabLookup((id) => store.tabs.find((t) => t.id === id) || null);
  bindTermHooks({
    onTabActivated: (tab) => {
      selectTermSession(tab.sid);
      pollTerm();
    },
    onNewSession: (pid) => openProjectTerminal(pid),
  });
  bindCloseTermSession(closeTermSessionFor);
  bindUpgradeProgress(() => {}); // 升级进度展示在 UpgradeModal 内部轮询，这里兜底

  try {
    store.settings = await invoke("get_settings");
  } catch (_) {
    store.settings = { auto_start: false, notify: true, close_to_tray: true, theme: "dark", update_auto_apply: true, update_custom_mirror: "" };
  }
  applyTheme(store.settings.theme);
  applyLogFont(store.settings.log_font_size);
  await refresh();
  invoke("app_version").then((v) => (store.version = v)).catch(() => {});

  // 默认打开首页标签页：有项目则打开第一个项目的首页，否则回退到第一个服务页
  if (store.projects.length > 0) {
    openProjectTab(store.projects[0].id);
  } else if (store.rows.length > 0) {
    openServiceTab(`${store.rows[0].proj_id}/${store.rows[0].id}`);
  }

  setInterval(refresh, 1200);
  setInterval(pollLog, 500);
  setInterval(pollTerm, 1000);
  setupWebViewWatchdog();
  setupHotkeys();

  // 启动静默检查更新：已暂存 → 恢复提醒条；新版本 → 自动后台预下载
  invoke("update_staged").then((v) => { if (v) showReadyBar(v); }).catch(() => {});
  invoke("check_update")
    .then((u) => {
      store.latestUpdate = u;
      if (u.has_update) {
        toast(`发现新版本 v${u.latest}，正在自动下载…`, false);
        startBgPrepare();
      }
    })
    .catch(() => {});
  pollTerm();
});
</script>

<style>
.fade-enter-active, .fade-leave-active { transition: opacity 0.2s; }
.fade-enter-from, .fade-leave-to { opacity: 0; }
</style>
