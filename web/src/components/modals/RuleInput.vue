<template>
  <span class="suggest-wrap">
    <input ref="inpEl" :value="modelValue" class="arco-input arco-input-size-small"
           :placeholder="placeholder" :style="{ width: width }"
           @input="onInput" @focus="update" @blur="onBlur" @keydown="onKey" />
    <div v-if="items.length" class="suggest-drop">
      <div v-for="(c, i) in items" :key="c.text + i" class="suggest-item" :class="{ active: i === idx }"
           @mousedown.prevent="accept(i)">
        <span class="mono">{{ c.text }}</span>
        <span class="suggest-label">{{ c.label }}</span>
      </div>
    </div>
  </span>
</template>

<script setup>
import { ref } from "vue";

const props = defineProps({
  modelValue: { type: String, default: "" },
  placeholder: { type: String, default: "" },
  candidates: { type: Function, required: true }, // () => [{text, label}]
  width: { type: String, default: "100%" },
});
const emit = defineEmits(["update:modelValue"]);

const inpEl = ref(null);
const items = ref([]);
const idx = ref(-1);

function hide() {
  items.value = [];
  idx.value = -1;
}
function accept(i) {
  if (i < 0 || i >= items.value.length) return;
  inpEl.value.value = items.value[i].text;
  inpEl.value.dispatchEvent(new Event("input", { bubbles: true }));
  hide();
}
function update() {
  const q = (inpEl.value.value || "").trim().toLowerCase();
  const all = props.candidates();
  const list = (q ? all.filter((c) => c.text.toLowerCase().includes(q) && c.text.toLowerCase() !== q) : all).slice(0, 8);
  if (!list.length) return hide();
  items.value = list;
  idx.value = -1;
}
function onInput(e) {
  emit("update:modelValue", e.target.value);
  update();
}
function onBlur() {
  setTimeout(hide, 120);
}
function onKey(e) {
  if (!items.value.length) return;
  if (e.key === "ArrowDown") { idx.value = Math.min(idx.value + 1, items.value.length - 1); e.preventDefault(); }
  else if (e.key === "ArrowUp") { idx.value = Math.max(idx.value - 1, -1); e.preventDefault(); }
  else if ((e.key === "Enter" || e.key === "Tab") && idx.value >= 0) { accept(idx.value); e.preventDefault(); }
  else if (e.key === "Escape") hide();
}
</script>
