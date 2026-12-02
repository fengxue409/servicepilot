<template>
  <a-modal v-model:visible="m.visible" :title="`忽略规则 ${m.file || ''}`" :width="520" :footer="true">
    <div class="set-desc" style="margin-bottom: 8px">
      每行一条规则：`*.log` 通配、`node_modules/` 仅目录、`/build` 锚定根、`#` 注释；只影响「未纳管（?）」条目，
      已纳管改动始终显示。保存后立即生效。
    </div>
    <a-textarea v-model="content" spellcheck="false" :auto-size="{ minRows: 14, maxRows: 22 }" />
    <template #footer>
      <a-button @click="m.visible = false">取消</a-button>
      <a-button type="primary" @click="save">保存</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { modals, toast } from "../../stores/store.js";

const m = modals.ignore;
const content = computed({
  get: () => m.content,
  set: (v) => (m.content = v),
});

watch(
  () => m.visible,
  (v) => {
    if (!v) return;
    invoke("vcs_ignore_read", { proj: m.proj })
      .then((dto) => {
        m.file = dto.file;
        m.content = dto.content;
      })
      .catch((e) => toast(String(e), true));
  },
);

async function save() {
  try {
    await invoke("vcs_ignore_save", { proj: m.proj, content: m.content });
    m.visible = false;
    toast("忽略规则已保存并生效", false);
    // 立即按新规则刷新对应项目页：变更列表由 ProjectPage 轮询/手动刷新；
    // 此处触发一次全局刷新即可，打开的项目页刷新按钮也可即时重载
  } catch (e) {
    toast(`保存失败: ${e}`, true);
  }
}
</script>
