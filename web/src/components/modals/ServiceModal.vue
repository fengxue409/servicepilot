<template>
  <a-modal v-model:visible="m.visible" :title="m.editing ? '编辑服务' : '添加服务'" :width="640" unmount-on-close>
    <a-form layout="vertical" size="small">
      <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 0 16px">
        <a-form-item label="所属项目">
          <a-select v-model="form.proj" placeholder="项目">
            <a-option v-for="pid in projIds" :key="pid" :value="pid">{{ pid }}</a-option>
          </a-select>
        </a-form-item>
        <a-form-item label="服务 ID" required>
          <a-input v-model="form.id" placeholder="如 backend" :disabled="!!m.editing" />
        </a-form-item>
        <a-form-item label="名称">
          <a-input v-model="form.name" placeholder="如 Spring Boot 后端" />
        </a-form-item>
        <a-form-item label="启动顺序">
          <a-input v-model="form.order" placeholder="整数，小者先启（默认 0）" />
        </a-form-item>
      </div>
      <a-form-item label="启动命令" required>
        <a-input v-model="form.command" placeholder="如 java -jar D:/x/app.jar --server.port=9575" />
      </a-form-item>
      <a-form-item label="启动前构建">
        <a-input v-model="form.build" placeholder="可选，如 mvn clean package -DskipTests；启动前自动执行，失败或超时则不启动" />
      </a-form-item>
      <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 0 16px">
        <a-form-item label="构建超时">
          <a-input v-model="form.buildTo" placeholder="秒（默认 600）" />
        </a-form-item>
        <a-form-item label="工作目录">
          <a-input v-model="form.workdir" placeholder="可选，如 D:/apps/demo；构建与 classpath 扫描都在此执行" />
        </a-form-item>
        <a-form-item label="就绪端口">
          <a-input v-model="form.port" placeholder="可选，如 9575；一键启动时等待就绪" />
        </a-form-item>
        <a-form-item label="就绪等待">
          <a-input v-model="form.wait" placeholder="秒（默认 30，仅配置端口时生效）" />
        </a-form-item>
      </div>
      <a-form-item label="依赖服务">
        <a-input v-model="form.deps" placeholder="可选，逗号分隔，如 db,cache（一键启动时先启）" />
      </a-form-item>
      <a-form-item label="环境变量">
        <div v-for="(row, i) in envRows" :key="i" class="kv-row">
          <a-input v-model="row.k" size="small" placeholder="变量名，如 JAVA_HOME" />
          <!-- CLASSPATH 值单元格只读化：点击唤起二级窗口 -->
          <a-input v-if="isClasspath(row)" :model-value="row.v" size="small" readonly class="cp-env-value"
                   title="点击管理 Classpath 条目" @click="openCpModal" />
          <a-input v-else v-model="row.v" size="small" placeholder="值（可为空）" />
          <button class="kv-x" title="删除此变量" @click="envRows.splice(i, 1)">×</button>
        </div>
        <a-button size="mini" @click="envRows.push({ k: '', v: '' })">＋ 添加变量</a-button>
      </a-form-item>
    </a-form>
    <template #footer>
      <a-button @click="m.visible = false">取消</a-button>
      <a-button type="primary" @click="save">保存</a-button>
    </template>
  </a-modal>

  <!-- Classpath 二级窗口 -->
  <CpModal ref="cpModal" v-model:visible="cpVisible" :workdir="form.workdir" @confirm="onCpConfirm" />
</template>

<script setup>
import { computed, reactive, ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { store, modals, toast, refresh } from "../../stores/store.js";
import CpModal from "./CpModal.vue";

const m = modals.service;
const cpVisible = ref(false);
const cpModal = ref(null);

const form = reactive({
  proj: "", id: "", name: "", command: "", build: "", buildTo: "",
  workdir: "", port: "", deps: "", order: "", wait: "",
});
const envRows = reactive([]);

const projIds = computed(() => {
  const ids = store.projects.map((p) => p.id);
  return ids.length ? ids : [form.proj || ""];
});

function isClasspath(row) {
  return row.k.trim().toUpperCase() === "CLASSPATH";
}

watch(
  () => m.visible,
  (v) => {
    if (!v) return;
    const row = m.editing;
    form.proj = row ? row.proj_id : store.selected?.split("/")[0] || store.projects[0]?.id || "";
    form.id = row ? row.id : "";
    form.name = row ? row.name : "";
    form.command = row ? row.command : "";
    form.build = row && row.build_command ? row.build_command : "";
    form.buildTo = row && row.build_timeout_secs != null ? row.build_timeout_secs : "";
    form.workdir = row ? row.workdir : "";
    form.port = row && row.port != null ? row.port : "";
    form.deps = row && row.depends_on ? row.depends_on.join(",") : "";
    form.order = row && row.order ? row.order : "";
    form.wait = row && row.wait_secs != null ? row.wait_secs : "";
    envRows.length = 0;
    if (row) {
      for (const [k, v] of Object.entries(row.env || {})) envRows.push({ k, v });
      // 存量迁移：独立 classpath 字段已废弃，单一来源 = 环境变量 CLASSPATH
      const hasCpEnv = Object.keys(row.env || {}).some((k) => k.trim().toUpperCase() === "CLASSPATH");
      if (!hasCpEnv && (row.classpath || []).length > 0) {
        envRows.push({ k: "CLASSPATH", v: row.classpath.join(";") });
      }
    }
  },
);

// ---------------- Classpath 二级窗口 ----------------
function openCpModal() {
  const row = envRows.find((r) => isClasspath(r));
  const vals = (row?.v || "").split(";").map((s) => s.trim()).filter(Boolean);
  cpModal.value?.open(vals);
}
function onCpConfirm(vals) {
  const joined = vals.join(";");
  const row = envRows.find((r) => isClasspath(r));
  if (row) row.v = joined;
  else envRows.push({ k: "CLASSPATH", v: joined });
  cpVisible.value = false;
}

// ---------------- 保存 ----------------
async function save() {
  const env = {};
  for (const r of envRows) {
    const k = r.k.trim();
    if (!k) return toast("环境变量名不能为空", true);
    if (k in env) return toast(`环境变量 "${k}" 重复，请合并或删除`, true);
    env[k] = r.v;
  }
  const classpath = []; // 单一来源 = 环境变量 CLASSPATH，旧独立字段恒传空数组
  const num = (v, what) => {
    const s = String(v).trim();
    if (!s) return { ok: true, val: null };
    const n = Number(s);
    const min = what === "port" || what === "wait" || what === "bto" ? 1 : -2147483648;
    const max = what === "port" ? 65535 : what === "wait" ? 600 : what === "bto" ? 86400 : 2147483647;
    if (!Number.isInteger(n) || n < min || n > max) {
      return { ok: false, msg: `${what === "bto" ? "构建超时" : what} 应为有效整数（端口 1~65535，等待 1~600，构建超时 1~86400），收到 "${s}"` };
    }
    return { ok: true, val: n };
  };
  const p = num(form.port, "port");
  if (!p.ok) return toast(p.msg, true);
  const o = num(form.order, "order");
  if (!o.ok) return toast(o.msg, true);
  const w = num(form.wait, "wait");
  if (!w.ok) return toast(w.msg, true);
  if (w.val != null && p.val == null) return toast("「就绪等待」仅在配置了「就绪端口」时生效", true);
  const bt = num(form.buildTo, "bto");
  if (!bt.ok) return toast(bt.msg, true);
  if (bt.val != null && !form.build.trim()) return toast("「构建超时」仅在配置了「启动前构建」时生效", true);
  try {
    await invoke("save_service", {
      proj: form.proj,
      id: form.id,
      name: form.name,
      command: form.command,
      buildCommand: form.build,
      buildTo: bt.val,
      workdir: form.workdir,
      env,
      classpath,
      orig: m.editing ? m.editing.id : null,
      port: p.val,
      deps: form.deps.trim(),
      order: o.val,
      wait: w.val,
    });
    m.visible = false;
    toast("服务已保存", false);
    await refresh();
  } catch (e) {
    toast(String(e), true);
  }
}
</script>
