<template>
  <teleport to="body">
    <div
      v-if="ctxMenu.visible"
      id="sp-ctx-menu"
      class="sp-ctx-menu"
      :style="{ left: ctxMenu.x + 'px', top: ctxMenu.y + 'px' }"
      @click.stop
      @contextmenu.prevent
    >
      <template v-for="(it, i) in ctxMenu.items" :key="i">
        <div v-if="it.sep" class="sp-ctx-sep"></div>
        <div
          v-else
          class="sp-ctx-item"
          :class="{ danger: it.danger, disabled: it.disabled }"
          @click="!it.disabled && ctxMenu.onPick(it.key)"
        >
          <span class="ico">{{ it.ico }}</span>
          <span class="lbl">{{ it.label }}</span>
          <span v-if="it.kbd" class="kbd">{{ it.kbd }}</span>
        </div>
      </template>
    </div>
  </teleport>
</template>

<script setup>
import { ctxMenu, closeMenus } from "../stores/store.js";

// 点击空白 / 右键空白 / Esc 关闭（Esc 由 store.setupHotkeys 统一处理）
// 必须用捕获阶段：触发菜单的那次右键事件会继续冒泡到 document，
// 冒泡监听会在菜单刚打开的同一事件里把它关掉（表现为右键菜单永远弹不出来）
document.addEventListener("click", (e) => {
  if (!e.target.closest("#sp-ctx-menu")) closeMenus();
}, true);
document.addEventListener("contextmenu", (e) => {
  if (!e.target.closest("#sp-ctx-menu")) closeMenus();
}, true);
window.addEventListener("blur", closeMenus);
</script>

<style>
.sp-ctx-menu {
  position: fixed; z-index: 400; min-width: 180px;
  background: var(--sp-bg-card); border: 1px solid var(--sp-border);
  border-radius: var(--sp-radius-md); box-shadow: var(--sp-shadow);
  padding: 4px; user-select: none;
}
.sp-ctx-item {
  display: flex; align-items: center; gap: 8px; padding: 6px 10px;
  border-radius: var(--sp-radius-sm); cursor: pointer; font-size: 13px; color: var(--sp-text-1);
}
.sp-ctx-item:hover { background: var(--sp-bg-hover); }
.sp-ctx-item.danger { color: var(--sp-halt); }
.sp-ctx-item.disabled { color: var(--sp-text-3); cursor: not-allowed; }
.sp-ctx-item.disabled:hover { background: transparent; }
.sp-ctx-item .ico { width: 14px; text-align: center; flex: none; }
.sp-ctx-item .lbl { flex: 1; white-space: nowrap; }
.sp-ctx-item .kbd { color: var(--sp-text-3); font-size: 10px; flex: none; }
.sp-ctx-sep { height: 1px; background: var(--sp-border-weak); margin: 4px 6px; }
</style>
