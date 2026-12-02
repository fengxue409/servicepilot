<template>
  <a-modal
    v-model:visible="modals.confirm.visible"
    title="确认操作"
    :width="420"
    :mask-closable="false"
    :footer="true"
  >
    <div class="confirm-text" style="white-space: pre-wrap; font-size: 13px">{{ modals.confirm.text }}</div>
    <template #footer>
      <a-button @click="modals.confirm.visible = false">取消</a-button>
      <a-button status="danger" type="primary" @click="ok">确认</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { modals } from "../stores/store.js";

async function ok() {
  modals.confirm.visible = false;
  const cb = modals.confirm.cb;
  modals.confirm.cb = null;
  if (cb) {
    try { await cb(); } catch (e) { /* 回调内自行 toast */ }
  }
}
</script>
