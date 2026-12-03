<template>
  <a-modal v-model:visible="m.visible" :title="m.editing ? '编辑项目' : '添加项目'" :width="460" unmount-on-close>
    <a-form layout="vertical" size="small">
      <a-form-item label="项目 ID" required>
        <a-input v-model="form.id" placeholder="如 demo-app（字母/数字/_/-）" :disabled="false" />
      </a-form-item>
      <a-form-item label="名称">
        <a-input v-model="form.name" placeholder="如 演示项目" />
      </a-form-item>
      <a-form-item label="备注">
        <a-input v-model="form.remark" placeholder="可选" />
      </a-form-item>
      <a-form-item label="工作空间（本地工作目录，用于版本历史/待提交变更）">
        <div class="ws-box">
          <a-input v-model="form.workdir" placeholder="如 D:/apps/demo" @change="onWorkdirChange" />
          <div class="ws-row">
            <div class="ws-status" :class="wsClass">{{ wsStatus }}</div>
            <span v-if="m.editing" class="ws-ops">
              <a-button size="mini" @click="bindWs">绑定</a-button>
              <a-button size="mini" @click="unbindWs">解除</a-button>
            </span>
          </div>
        </div>
      </a-form-item>
    </a-form>
    <template #footer>
      <a-button @click="m.visible = false">取消</a-button>
      <a-button type="primary" @click="save">保存</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, reactive, ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { store, modals, toast, refresh } from "../../stores/store.js";

const m = modals.project;
const form = reactive({ id: "", name: "", remark: "", workdir: "" });
const wsStatus = ref("未绑定");
const wsClass = ref("off");

watch(
  () => m.visible,
  (v) => {
    if (!v) return;
    const proj = m.editing;
    form.id = proj ? proj.id : "";
    form.name = proj ? proj.name : "";
    form.remark = proj ? proj.remark : "";
    form.workdir = proj ? proj.workdir || "" : "";
    if (proj) refreshWsStatusLine(proj.id);
    else {
      wsStatus.value = "未绑定（填写目录路径，保存项目时绑定）";
      wsClass.value = "off";
    }
  },
);

// 新建模式：目录输入后即时预览版本控制类型
async function onWorkdirChange() {
  if (m.editing) return;
  const dir = form.workdir.trim();
  if (!dir) {
    wsStatus.value = "未绑定（填写目录路径，保存项目时绑定）";
    wsClass.value = "off";
    return;
  }
  try {
    const vcs = await invoke("vcs_detect", { path: dir });
    wsStatus.value = `${dir}（${vcs ? "检测到 " + vcs.toUpperCase() : "未检测到 Git/SVN"}）`;
    wsClass.value = vcs ? "on" : "warn";
  } catch (_) { /* 检测失败保持原样 */ }
}

async function refreshWsStatusLine(pid) {
  try {
    const info = await invoke("vcs_info", { proj: pid });
    if (!info.workdir) {
      wsStatus.value = "未绑定（绑定后可用「提交历史 / 待提交变更」）";
      wsClass.value = "off";
    } else {
      const vcs = info.vcs ? `检测到 ${info.vcs.toUpperCase()}` : "未检测到 Git/SVN 仓库";
      wsStatus.value = `已绑定: ${info.workdir}（${vcs}）`;
      wsClass.value = info.vcs ? "on" : "warn";
    }
  } catch (e) {
    wsStatus.value = `状态获取失败: ${e}`;
  }
}

async function bindWs() {
  if (!m.editing) return;
  const dir = form.workdir.trim();
  if (!dir) return toast("请先填写工作目录路径", true);
  try {
    const info = await invoke("bind_workspace", { proj: m.editing.id, path: dir });
    wsStatus.value = info.vcs
      ? `已绑定: ${info.workdir}（检测到 ${info.vcs.toUpperCase()}）`
      : `已绑定: ${info.workdir}（未检测到 Git/SVN 仓库）`;
    wsClass.value = info.vcs ? "on" : "warn";
    toast(info.vcs ? `工作空间已绑定（${info.vcs.toUpperCase()}）` : "工作空间已绑定，但目录未检测到 Git/SVN 仓库", !info.vcs);
    await refresh();
  } catch (e) {
    toast(String(e), true);
  }
}

async function unbindWs() {
  if (!m.editing) return;
  const pid = m.editing.id;
  const { confirmBox } = await import("../../stores/store.js");
  confirmBox(`解除项目 "${pid}" 的工作空间绑定？`, async () => {
    try {
      const info = await invoke("unbind_workspace", { proj: pid });
      form.workdir = "";
      wsStatus.value = "未绑定（绑定后可用「提交历史 / 待提交变更」）";
      wsClass.value = "off";
      toast("已解除工作空间绑定", false);
      await refresh();
    } catch (e) {
      toast(String(e), true);
    }
  });
}

async function save() {
  const { name, remark } = form;
  const wd = form.workdir.trim();
  try {
    if (m.editing) {
      const newId = form.id.trim();
      const renamed = !!newId && newId !== m.editing.id;
      await invoke("edit_project", { id: m.editing.id, newId: renamed ? newId : null, name, remark });
      toast(renamed ? `项目 "${m.editing.id}" 已改名为 "${newId}"` : `项目 "${m.editing.id}" 已更新`, false);
    } else {
      const id = form.id;
      const info = await invoke("add_project", { id, name, remark, workdir: wd || null });
      toast(
        wd
          ? `项目 "${id.trim()}" 已添加，工作空间已绑定${info.vcs ? `（${info.vcs.toUpperCase()}）` : "（未检测到 Git/SVN）"}`
          : `项目 "${id.trim()}" 已添加`,
        false,
      );
    }
    m.visible = false;
    await refresh();
  } catch (e) {
    toast(String(e), true); // 失败弹窗保持打开，便于修正（如目录不存在）
  }
}
</script>
