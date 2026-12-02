<template>
  <div ref="bodyEl" class="log-body" @scroll.passive="onScroll">
    <div v-if="!buf.lines.length" class="log-placeholder">{{ placeholder }}</div>
    <div v-for="(l, i) in buf.lines" :key="i" :class="l.cls">{{ l.text }}</div>
  </div>
</template>

<script setup>
import { ref, watch } from "vue";

const props = defineProps({
  buf: { type: Object, required: true },   // makeLogBuf 产物（含 shallowRef）
  placeholder: { type: String, default: "（暂无日志）" },
});

const bodyEl = ref(null);
let userScrolledUp = false;

function onScroll() {
  // 用户向上翻阅时暂停贴底（回到底部恢复自动跟随）
  const el = bodyEl.value;
  if (!el) return;
  userScrolledUp = el.scrollTop + el.clientHeight < el.scrollHeight - 24;
}

watch(
  () => props.buf.ref.value.length,
  () => {
    const el = bodyEl.value;
    if (!el || userScrolledUp || !props.buf.autoscroll) return;
    el.scrollTop = el.scrollHeight;
  },
);
</script>
