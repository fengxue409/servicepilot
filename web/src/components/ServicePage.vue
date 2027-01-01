<template>
  <div class="page" data-kind="service">
    <header class="topbar">
      <template v-if="row">
        <div class="sel-head">
          <span class="sel-title">{{ tab.key }}</span>
          <span class="pill" :class="stateClsOf(row)">{{ stateText(row) }}</span>
          <span class="sel-meta">{{ meta }}</span>
          <span class="sel-spacer"></span>
          <a-button type="primary" status="success" size="small" :loading="btnBusy('start')" :disabled="disStart"
                    title="启动 (Ctrl+Alt+S)" @click="doAction('svc_start', '启动', tab.key)">
            <SpIcon v-if="!btnBusy('start')" name="play" :size="12" />
            {{ btnBusy("start") ? btnBusy("start").label + "中…" : "启动" }}
          </a-button>
          <a-button status="danger" size="small" :disabled="disStop" :loading="btnBusy('stop')"
                    :title="stopTitle" @click="doAction('svc_stop', '停止', tab.key)"><SpIcon v-if="!btnBusy('stop')" name="square" :size="12" /> 停止</a-button>
          <a-button status="warning" size="small" :disabled="disRestart" :loading="btnBusy('restart')"
                    title="重启 (Ctrl+Alt+R)" @click="doAction('svc_restart', '重启', tab.key)">
            <SpIcon v-if="!btnBusy('restart')" name="refresh" :size="12" />
            {{ btnBusy("restart") ? btnBusy("restart").label + "中…" : "重启" }}
          </a-button>
          <a-button size="small" :disabled="!vscodeDir" @click="openVscode(vscodeDir)"
                    :title="vscodeDir ? `在 VS Code 中打开服务目录：${vscodeDir}` : '服务与项目均未配置工作目录'">
            <SpIcon name="code" :size="12" /> VSCode
          </a-button>
          <a-button size="small" title="编辑 (Ctrl+Alt+E)" @click="editServiceFlow(tab.key)">编辑</a-button>
          <a-button size="small" title="克隆为副本（命令/目录/环境/端口/依赖全保留）(Ctrl+Alt+C)"
                    @click="cloneServiceFlow(tab.key)">克隆</a-button>
          <a-button size="small" :disabled="running || busy" title="删除 (Ctrl+Alt+D)"
                    @click="deleteServiceFlow(tab.key)">删除</a-button>
        </div>
        <div class="sel-cmd" :title="row.command">{{ row.command }}</div>
      </template>
      <div v-else class="topbar-empty">服务不存在或已被删除</div>
    </header>

    <section class="log-card">
      <div class="log-head">
        <span class="log-title">运行日志</span>
        <a-checkbox v-model="tab.log.autoscroll" size="small">自动滚动</a-checkbox>
        <span class="font-ctl" title="日志字号（10~24px，全局生效）">
          <a-button size="mini" type="text" @click="adjustLogFont(-1)">A−</a-button>
          <span>{{ fontVal }}</span>
          <a-button size="mini" type="text" @click="adjustLogFont(1)">A＋</a-button>
        </span>
        <a-button size="mini" @click="clearView" title="清屏（仅影响当前显示）">清屏</a-button>
        <span class="log-path">{{ logPath }}</span>
      </div>
      <LogView :buf="tab.log" placeholder="（暂无日志）" />
    </section>
  </div>
</template>

<script setup>
import { computed, ref, watch } from "vue";
import {
  store, doAction, editServiceFlow, cloneServiceFlow, deleteServiceFlow,
  stateText, stateClsOf, rowBusy, adjustLogFont, clampLogFont, commitLog, openVscode,
} from "../stores/store.js";
import { clearLogView } from "../lib/logbuffer.js";
import { fmtUptime, isStartCmd } from "../lib/format.js";
import LogView from "./LogView.vue";
import SpIcon from "./SpIcon.vue";

const props = defineProps({ tab: { type: Object, required: true } });

const row = computed(() => store.rows.find((r) => `${r.proj_id}/${r.id}` === props.tab.key) || null);
const busy = computed(() => rowBusy(row.value));
const running = computed(() => row.value?.state === "running");
// VSCode 打开目录：优先服务工作目录，未配置则回退所属项目工作空间
const vscodeDir = computed(() => {
  const own = (row.value?.workdir || "").trim();
  if (own) return own;
  const proj = store.projects.find((p) => p.id === row.value?.proj_id);
  return (proj?.workdir || "").trim();
});

const meta = computed(() => {
  const m = [];
  const r = row.value;
  if (!r) return "";
  if (r.state === "running" && r.pid) m.push(`PID ${r.pid}`);
  if (r.state === "running" && r.uptime != null) m.push(`已运行 ${fmtUptime(r.uptime)}`);
  if (busy.value) m.push(`${stateText(r)}，可点「停止」终止`);
  return m.join(" · ");
});

const logPath = computed(() =>
  row.value ? `data/logs/${row.value.proj_id}/${row.value.id}/svc.log` : "",
);
const fontVal = computed(() => clampLogFont(store.settings?.log_font_size));

// 顶栏按钮进行中态：触发键转 spinner + 「xx中…」，「停止」保持可用以便终止
const BUSY_BTN = {
  svc_start: "start", svc_start_nobuild: "start",
  svc_restart: "restart", svc_restart_nobuild: "restart",
  svc_build_full: "restart", svc_stop: "stop",
};
function btnBusy(which) {
  if (!store.busy || store.busy.key !== props.tab.key) return null;
  if (BUSY_BTN[store.busy.cmd] !== which) return null;
  return { label: store.busy.label };
}
const disStart = computed(() => running.value || busy.value || !!(store.busy && store.busy.key === props.tab.key));
const disStop = computed(() => !running.value && !busy.value);
const disRestart = computed(() => !running.value || busy.value);
const stopTitle = computed(() => {
  const b = store.busy;
  if (b && b.key === props.tab.key && isStartCmd(b.cmd))
    return "停止 (Ctrl+Alt+X)：终止正在进行的构建/启动";
  return "停止 (Ctrl+Alt+X)";
});

function clearView() {
  clearLogView(props.tab.log);
  commitLog(props.tab.log);
}
</script>
