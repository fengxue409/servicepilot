<template>
  <div ref="barEl" class="sp-tabbar" :class="{ 'can-left': canLeft, 'can-right': canRight }">
    <div
      v-for="t in store.tabs"
      :key="t.id"
      class="app-tab"
      :class="{ active: store.activeTabId === t.id }"
      :data-tab-id="t.id"
      :title="`${title(t)}（中键或 ✕ 关闭）`"
      @click="onTabClick($event, t)"
      @auxclick="onAuxClick($event, t)"
    >
      <span class="app-tab-ico">{{ icoOf[t.kind] || "▪" }}</span>
      <span class="app-tab-title">{{ title(t) }}</span>
      <button class="app-tab-x" title="关闭标签页" @click.stop="closeTab(t)">✕</button>
    </div>
  </div>
</template>

<script setup>
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { store, tabTitle, activateTab, closeTab } from "../stores/store.js";

const icoOf = { service: "▤", project: "⌂", term: "⌨" };
const title = tabTitle;

function onTabClick(e, t) {
  activateTab(t);
}
function onAuxClick(e, t) {
  if (e.button === 1) closeTab(t);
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

onMounted(() => {
  barEl.value?.addEventListener("scroll", syncOverflow, { passive: true });
  window.addEventListener("resize", syncOverflow);
  scrollToActive();
});
onBeforeUnmount(() => {
  barEl.value?.removeEventListener("scroll", syncOverflow);
  window.removeEventListener("resize", syncOverflow);
});
</script>
