<template>
  <span class="suggest-wrap">
    <a-input :model-value="modelValue" :placeholder="placeholder" :size="size" :disabled="disabled"
             :style="{ width: width }"
             @input="onInput" @focus="onFocus" @blur="onBlur" @keydown="onKey" />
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
  size: { type: String, default: "small" },
  disabled: { type: Boolean, default: false },
});
const emit = defineEmits(["update:modelValue"]);

const items = ref([]);
const idx = ref(-1);

function hide() {
  items.value = [];
  idx.value = -1;
}
function update(query) {
  const q = (query ?? props.modelValue ?? "").trim().toLowerCase();
  const all = props.candidates();
  const list = (q ? all.filter((c) => c.text.toLowerCase().includes(q) && c.text.toLowerCase() !== q) : all).slice(0, 8);
  if (!list.length) return hide();
  items.value = list;
  idx.value = -1;
}
function onFocus() {
  if (props.disabled) return;
  update();
}
function onInput(v) {
  emit("update:modelValue", v);
  update(v);
}
function accept(i) {
  if (i < 0 || i >= items.value.length) return;
  emit("update:modelValue", items.value[i].text);
  hide();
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
