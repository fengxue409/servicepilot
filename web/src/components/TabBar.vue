<template>
  <div ref="barEl" class="sp-tabbar" :class="{ 'can-left': canLeft, 'can-right': canRight }">
    <div
      v-for="t in store.tabs"
      :key="t.id"
      class="app-tab"
      :class="{ active: store.activeTabId === t.id }"
      :data-tab-id="t.id"
      :title="`${title(t)}（中键或 ✕ 关闭，右键更多操作）`"
      @click="onTabClick($event, t)"
      @auxclick="onAuxClick($event, t)"
      @contextmenu.prevent="tabMenu($event, t)"
    >
      <span class="app-tab-ico"><SpIcon :name="icoOf[t.kind] || 'square'" :size="12" /></span>
      <span class="app-tab-title">{{ title(t) }}</span>
      <button class="app-tab-x" title="关闭标签页" @click.stop="closeTab(t)"><SpIcon name="x" :size="10" /></button>
    </div>
  </div>
</template>

<script setup>
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { store, tabTitle, activateTab, closeTab, openCtxMenu } from "../stores/store.js";
import SpIcon from "./SpIcon.vue";

const icoOf = { service: "layers", project: "folder", term: "terminal", proxy: "shuffle" };
const title = tabTitle;

function onTabClick(e, t) {
  activateTab(t);
}
function onAuxClick(e, t) {
  if (e.button === 1) closeTab(t);
}

// ---------------- 标签右键菜单：关闭 / 关闭其他 / 关闭右侧 / 关闭全部 ----------------
function tabMenu(e, t) {
  const others = store.tabs.filter((x) => x !== t);
  const right = store.tabs.slice(store.tabs.indexOf(t) + 1);
  openCtxMenu(e, [
    { key: "close", label: "关闭", ico: "✕" },
    { key: "close-others", label: "关闭其他标签页", ico: "⧉", disabled: others.length === 0 },
    { key: "close-right", label: "关闭右侧标签页", ico: "⇥", disabled: right.length === 0 },
    { sep: true },
    { key: "close-all", label: "关闭全部标签页", ico: "✕", danger: true, disabled: store.tabs.length === 0 },
  ], (key) => {
    if (key === "close") closeTab(t);
    else if (key === "close-others") for (const x of others) closeTab(x);
    else if (key === "close-right") for (const x of right) closeTab(x);
    else if (key === "close-all") for (const x of [...store.tabs]) closeTab(x);
  });
}

// ---------------- 溢出体验：两侧渐隐 + 激活标签自动滚入视野 ----------------
const barEl = ref(null);
const canLeft = ref(false);
const canRight = ref(false);

function syncOverflow() {
  const el = barEl.value;
  if (!el) return;
  canLeft.value = el.scrollLeft > 2;
  canRight.value = el.scrollLeft + el.clientWidth < el.scrollWidth - 2;
}

function scrollToActive() {
  nextTick(() => {
    const el = barEl.value;
    if (!el) return;
    const tab = el.querySelector(".app-tab.active");
    if (tab) {
      const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
      tab.scrollIntoView({ block: "nearest", inline: "nearest", behavior: reduced ? "auto" : "smooth" });
    }
    syncOverflow();
  });
}

watch(() => [store.activeTabId, store.tabs.length, store.tabs.map((t) => t.id).join("|")], scrollToActive);

// 滚轮横向滚动：纵向滚轮增量映射到标签条 scrollLeft（触控板 deltaX 天然生效）
function onWheel(e) {
  const el = barEl.value;
  if (!el) return;
  const delta = Math.abs(e.deltaY) >= Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
  if (!delta) return;
  if (el.scrollWidth <= el.clientWidth) return; // 无溢出时不拦截，放行页面缩放等默认行为
  e.preventDefault();
  el.scrollLeft += delta;
  syncOverflow();
}

onMounted(() => {
  barEl.value?.addEventListener("scroll", syncOverflow, { passive: true });
  barEl.value?.addEventListener("wheel", onWheel, { passive: false });
  window.addEventListener("resize", syncOverflow);
  scrollToActive();
});
onBeforeUnmount(() => {
  barEl.value?.removeEventListener("scroll", syncOverflow);
  barEl.value?.removeEventListener("wheel", onWheel);
  window.removeEventListener("resize", syncOverflow);
});
</script>
