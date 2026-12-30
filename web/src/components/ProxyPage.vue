<template>
  <div class="page" data-kind="proxy">
    <header class="topbar px-topbar">
      <div class="sel-head">
        <span class="sel-title">反向代理</span>
        <span class="sel-meta">{{ projectName }}</span>
        <span class="sel-spacer"></span>
        <template v-if="viewMode === 'list'">
          <a-button size="small" type="primary" @click="showEdit(null)">＋ 添加监听器</a-button>
          <a-button size="small" @click="doExport" title="导出本项目监听器配置到桌面 ServicePilot导出 目录">导出配置</a-button>
          <a-button size="small" @click="pickImport" title="从导出的 JSON 配置导入监听器（默认停用，需手动启用）">导入配置</a-button>
          <a-button size="small" @click="refresh" title="刷新监听器状态与近期请求">刷新</a-button>
        </template>
        <template v-else>
          <a-button size="small" @click="cancelEdit">取消</a-button>
          <a-button size="small" type="primary" @click="save">保存</a-button>
        </template>
      </div>
      <div class="px-head-sub">
        <template v-if="viewMode === 'list'">
          本地端口监听 + 最长前缀匹配转发，未命中走兜底；请求按最长前缀优先匹配，与顺序无关
        </template>
        <template v-else>{{ editingTitle }}</template>
      </div>
      <input ref="fileEl" type="file" accept=".json,application/json" style="display: none" @change="onImportFile" />
    </header>

    <div class="px-page-body" :class="{ 'px-list-body': viewMode === 'list' }">
      <!-- 列表视图：左监听器 / 右近期请求，中间分隔条可拖动调宽 -->
      <template v-if="viewMode === 'list'">
        <div ref="splitEl" class="px-list-split" :class="{ dragging: splitDragging }" :style="splitStyle">
          <section class="ph-card px-card px-pane px-pane-left">
            <div class="ph-card-head px-pane-head">
              <span>监听器</span>
              <span class="px-count">{{ listenerSummary }}</span>
            </div>
            <div class="px-pane-tools">
              <a-input v-model="listenerQuery" size="mini" allow-clear class="px-search"
                       placeholder="搜索端口 / 域名 / 备注 / 规则 / 兜底" />
              <a-select v-model="listenerFilter" size="mini" class="px-filter">
                <a-option value="all">全部状态</a-option>
                <a-option value="running">监听中</a-option>
                <a-option value="error">异常</a-option>
                <a-option value="disabled">已停用</a-option>
              </a-select>
            </div>
            <div class="ph-body px-card-body px-pane-body">
              <div v-if="!listeners.length" class="ph-empty">（暂无监听器，点击右上角「添加监听器」创建）</div>
              <div v-else-if="!visibleListeners.length" class="ph-empty">（没有匹配的监听器，试试调整搜索或筛选条件）</div>
              <div v-for="l in visibleListeners" :key="l.id" class="px-listener" :class="{ off: !l.enabled }">
                <div class="px-listener-head">
                  <span class="mono px-port">{{ l.listen_port }}</span>
                  <em v-if="l.tls_mode && l.tls_mode !== 'off'" class="px-tls-tag"
                      :title="l.tls_mode === 'auto' ? 'HTTPS（自签 CA）' : 'HTTPS（自定义证书）'">HTTPS</em>
                  <span v-if="!l.enabled" class="pill stopped">停用</span>
                  <span v-else-if="l.running" class="pill running">监听中</span>
                  <span v-else class="pill exited" :title="l.error || '未运行'">异常</span>
                  <span class="px-listener-remark" :title="l.remark">{{ l.remark || "未填备注" }}</span>
                  <span class="px-spacer"></span>
                  <a-checkbox :model-value="l.enabled" :disabled="toggling.has(l.id)"
                              :title="l.enabled ? '点击停用（释放端口）' : '点击启用'" @change="(v) => toggle(l, v)" />
                  <a-button size="mini" @click="showEdit(l)">编辑</a-button>
                  <a-button size="mini" title="以该配置为模板新增监听器（需另填端口）" @click="copyListener(l)">复制</a-button>
                  <a-button status="danger" size="mini" @click="del(l)">删除</a-button>
                </div>
                <div class="px-listener-meta">
                  <span class="px-meta-item"><em>域名</em>{{ l.domain_hint || "—" }}</span>
                  <span class="px-meta-item px-meta-rules" :title="ruleSummary(l).join('\n') || '无规则'">
                    <em>规则</em>{{ ruleSummary(l).slice(0, 2).join("；") + (ruleSummary(l).length > 2 ? ` 等 ${ruleSummary(l).length} 条` : "") || "无（全部走兜底）" }}
                  </span>
                  <span class="px-meta-item px-meta-fb" :title="fbText(l)"><em>兜底</em>{{ fbText(l) }}</span>
                </div>
                <div v-if="l.enabled && !l.running && l.error" class="px-err" :title="l.error">{{ l.error }}</div>
              </div>
            </div>
          </section>

          <div class="px-split-handle" :class="{ dragging: splitDragging }" title="拖动调整左右宽度（双击恢复默认）"
               @pointerdown="startSplitDrag" @dblclick="resetSplit">
            <span class="px-split-grip"></span>
          </div>

          <section class="ph-card px-card px-pane px-pane-right">
            <div class="ph-card-head px-pane-head">
              <span>近期请求</span>
              <span class="px-count">{{ visibleHistory.length === history.length ? history.length : `${visibleHistory.length}/${history.length}` }}{{ history.length ? " 条" : "" }}</span>
              <span class="ph-spacer"></span>
              <a-button size="mini" :disabled="!history.length" title="清空本项目的请求历史记录" @click="clearHist">清空</a-button>
            </div>
            <div class="px-pane-tools">
              <a-input v-model="histQuery" size="mini" allow-clear class="px-search"
                       placeholder="搜索路径 / 方法 / 状态 / 命中 / 上游" />
              <a-select v-model="histFilter" size="mini" class="px-filter">
                <a-option value="all">全部请求</a-option>
                <a-option value="fail">仅失败</a-option>
                <a-option value="ok">成功 2xx/3xx</a-option>
              </a-select>
            </div>
            <div class="ph-body px-card-body px-pane-body">
              <div v-if="!history.length" class="ph-empty">（暂无请求）</div>
              <div v-else-if="!visibleHistory.length" class="ph-empty">（没有匹配的请求，试试调整搜索或筛选条件）</div>
              <div v-for="(h, i) in visibleHistory" :key="i" class="px-hist-row" :class="{ 'px-hist-err': h.status === 0 }" :title="h.error || ''">
                <div class="px-hist-top">
                  <span class="pill" :class="h.status >= 200 && h.status < 400 ? 'running' : 'exited'">{{ h.status || "ERR" }}</span>
                  <span class="mono px-hist-method">{{ h.method }}</span>
                  <span class="mono px-hist-path">{{ h.path }}</span>
                  <span class="px-hist-ms">{{ h.ms }}ms</span>
                  <a-button v-if="h.method === 'GET' || h.method === 'HEAD'" v-show="h.status !== 101"
                            size="mini" type="text" :disabled="!canReplay(h)"
                            :title="canReplay(h) ? '按原路径重发该请求' : '监听器未运行或已删除，无法重放'" @click="replay(h)">↻</a-button>
                </div>
                <div class="px-hist-sub">
                  <span class="mono px-hist-ts">{{ fmtHistTs(h.ts) }}</span>
                  <span class="px-hist-hit" :title="h.hit">{{ h.hit }}</span>
                  <span class="px-hist-up" :title="h.upstream || h.error || ''">{{ h.error || h.upstream || "" }}</span>
                </div>
              </div>
            </div>
          </section>
        </div>
      </template>

      <!-- 编辑视图：按监听 → 规则 → 兜底 → TLS → 备注 分组 -->
      <section v-else class="ph-card px-card px-edit-card">
        <div class="ph-body px-card-body px-edit-scroll px-edit">
          <section class="px-section">
            <div class="px-sec-head">
              <span class="px-sec-index">1</span>
              <span class="px-sec-title">监听设置</span>
              <span class="px-sec-note">本地监听端口与访问方式</span>
            </div>
            <div class="px-form-grid px-grid-3">
              <label class="px-field">
                <span class="px-label">监听端口</span>
                <a-input v-model="form.port" placeholder="30003" size="small" />
              </label>
              <label class="px-field">
                <span class="px-label">监听地址</span>
                <a-input v-model="form.host" placeholder="127.0.0.1" size="small" />
              </label>
              <label class="px-field">
                <span class="px-label">伪装域名 <em class="px-hint">可选，仅提示与证书用</em></span>
                <a-input v-model="form.domain" placeholder="www.example.com" size="small" />
              </label>
            </div>
          </section>

          <section class="px-section">
            <div class="px-sec-head">
              <span class="px-sec-index">2</span>
              <span class="px-sec-title">转发规则</span>
              <span class="px-sec-note">按最长前缀优先匹配，与顺序无关</span>
            </div>
            <div class="px-rule-list">
              <div v-for="(r, i) in form.rules" :key="i" class="px-rule">
                <div class="px-rule-head">
                  <span class="px-rule-idx">规则 {{ i + 1 }}</span>
                  <a-select :model-value="(r.kind === 'file' ? 'file' : 'proxy') + '-' + (r.match_type === 'exact' ? 'exact' : 'prefix')"
                            size="small" class="px-kind" @change="(v) => onRuleTypeChange(r, v)"
                            title="转发 = 代理到上游服务；文件 = 返回本地文件下载；前缀 = 匹配该前缀下所有路径（最长优先）；精确 = 仅匹配该完整路径">
                    <a-option value="proxy-prefix">转发 · 前缀</a-option>
                    <a-option value="proxy-exact">转发 · 精确</a-option>
                    <a-option value="file-exact">文件 · 精确</a-option>
                  </a-select>
                  <span class="px-rule-desc">{{ ruleKindHint(r) }}</span>
                  <span class="px-rule-spacer"></span>
                  <a-button v-if="r.kind !== 'file'" size="small" class="px-rule-btn" title="测试该规则目标地址可达性" @click="pxTest(r.target)">测试</a-button>
                  <a-button status="danger" size="small" class="px-rule-btn" title="删除该规则" @click="delRule(i)">删除</a-button>
                </div>
                <div class="px-rule-body" :class="{ 'px-rule-file': r.kind === 'file' }">
                  <label class="px-field">
                    <span class="px-label">匹配路径</span>
                    <RuleInput v-model="r.prefix" size="small" placeholder="/vmock" :candidates="pathCandidates" />
                  </label>
                  <template v-if="r.kind !== 'file'">
                    <label class="px-field">
                      <span class="px-label">目标地址</span>
                      <RuleInput v-model="r.target" size="small" placeholder="https://localhost:8080" :candidates="targetCandidates" />
                    </label>
                    <div class="px-field">
                      <span class="px-label">路径处理 <em class="px-hint">改写优先于剥离</em></span>
                      <div class="px-path">
                        <a-checkbox v-model="r.strip_prefix">剥离前缀</a-checkbox>
                        <a-input v-model="r.rewrite_prefix" size="small" placeholder="改写为 /api" />
                      </div>
                    </div>
                  </template>
                  <template v-else>
                    <label class="px-field">
                      <span class="px-label">本地文件</span>
                      <a-input v-model="r.file_path" size="small" placeholder="F:\path\to\setup.exe" />
                    </label>
                    <label class="px-field">
                      <span class="px-label">下载文件名 <em class="px-hint">空 = 原文件名</em></span>
                      <a-input v-model="r.download_name" size="small" placeholder="setup.exe" />
                    </label>
                  </template>
                </div>
              </div>
            </div>
            <a-button size="small" class="px-add" @click="addRule">＋ 添加规则</a-button>
          </section>

          <section class="px-section">
            <div class="px-sec-head">
              <span class="px-sec-index">3</span>
              <span class="px-sec-title">兜底策略</span>
              <span class="px-sec-note">未命中任何规则时的行为</span>
            </div>
            <div class="px-form-grid px-grid-fallback">
              <label class="px-field">
                <span class="px-label">兜底模式</span>
                <a-select v-model="form.fbMode" size="small">
                  <a-option value="passthrough">未命中 → 直通原站</a-option>
                  <a-option value="reject404">未命中 → 返回 404</a-option>
                </a-select>
              </label>
              <label class="px-field" :class="{ 'px-field-disabled': form.fbMode !== 'passthrough' }">
                <span class="px-label">兜底目标 <em class="px-hint">原站真实地址，勿填伪装域名/本机地址</em></span>
                <RuleInput v-model="form.fbTarget" size="small" :disabled="form.fbMode !== 'passthrough'"
                           :placeholder="form.fbMode === 'passthrough' ? 'https://原站IP:端口' : '返回 404 时无需填写'" :candidates="targetCandidates" />
              </label>
              <div class="px-field px-test">
                <span class="px-label">连通性测试</span>
                <div class="px-test-row">
                  <a-button size="small" :disabled="form.fbMode !== 'passthrough'" @click="pxTest(form.fbTarget)" title="对兜底目标发起真实 GET 探测（5 秒超时）">测试连接</a-button>
                  <span class="px-test-result" :title="testResult">{{ testResult }}</span>
                </div>
              </div>
            </div>
          </section>

          <section class="px-section">
            <div class="px-sec-head">
              <span class="px-sec-index">4</span>
              <span class="px-sec-title">TLS / HTTPS</span>
              <span class="px-sec-note">监听协议与上游证书策略</span>
            </div>
            <div class="px-form-grid px-grid-3">
              <label class="px-field">
                <span class="px-label">监听模式</span>
                <a-select v-model="form.tlsMode" size="small" @change="onTlsChange">
                  <a-option value="off">HTTP（明文监听）</a-option>
                  <a-option value="auto">HTTPS（内置自签 CA 自动签发）</a-option>
                  <a-option value="custom">HTTPS（自定义证书）</a-option>
                </a-select>
              </label>
              <label v-if="form.tlsMode === 'custom'" class="px-field">
                <span class="px-label">证书链 PEM</span>
                <a-input v-model="form.tlsCert" size="small" placeholder="C:\path\fullchain.pem" />
              </label>
              <label v-if="form.tlsMode === 'custom'" class="px-field">
                <span class="px-label">私钥 PEM</span>
                <a-input v-model="form.tlsKey" size="small" placeholder="C:\path\privkey.pem" />
              </label>
            </div>
            <div v-if="form.tlsMode === 'auto' && caInfo" class="px-ca-hint">
              自签 CA 证书（首次使用请导入系统「受信任的根证书颁发机构」）：
              <span class="mono">{{ caInfo.path }}</span>
              <span v-if="!caInfo.exists">（尚未生成，首次启用监听时自动签发）</span>
              <a-button size="mini" type="text" @click="invoke('proxy_ca_open_dir')">打开目录</a-button>
            </div>
            <div class="px-options">
              <a-checkbox v-model="form.invalidCert">忽略上游 HTTPS 证书错误 <em class="px-hint">仅自签开发环境</em></a-checkbox>
              <a-checkbox v-model="form.forceCors">强制允许跨域 <em class="px-hint">覆盖上游 CORS 头</em></a-checkbox>
            </div>
          </section>

          <section class="px-section px-section-last">
            <div class="px-sec-head">
              <span class="px-sec-index">5</span>
              <span class="px-sec-title">备注</span>
              <span class="px-sec-note">可选，便于识别该监听器</span>
            </div>
            <a-input v-model="form.remark" size="small" placeholder="例如：本地 mock 服务代理" />
          </section>
        </div>
      </section>
    </div>
  </div>
</template>

<script setup>
import { computed, onBeforeUnmount, reactive, ref, watch } from "vue";
import { invoke } from "../lib/ipc.js";
import { store, toast, confirmBox } from "../stores/store.js";
import { fmtHistTs } from "../lib/format.js";
import RuleInput from "./modals/RuleInput.vue";

const props = defineProps({ tab: { type: Object, required: true } });

const viewMode = ref("list");
const listeners = ref([]);
const history = ref([]);
const listenerQuery = ref("");
const listenerFilter = ref("all");
const histQuery = ref("");
const histFilter = ref("all");
const caInfo = ref(null);
const testResult = ref("");
const toggling = reactive(new Set());
const fileEl = ref(null);
const editingId = ref(null);
const editingEnabled = ref(true);
const baseSnapshot = ref("");
let pollTimer = null;

// 左右分栏比例（拖动分隔条调整，持久化到 localStorage；双击恢复默认）
const SPLIT_KEY = "sp-proxy-split";
const splitEl = ref(null);
const splitDragging = ref(false);
const leftRatio = ref(loadSplitRatio());
function loadSplitRatio() {
  try {
    const v = Number(localStorage.getItem(SPLIT_KEY));
    if (Number.isFinite(v) && v >= 0.2 && v <= 0.8) return v;
  } catch (_) {}
  return 0.56;
}
const splitStyle = computed(() => ({ "--px-left": `${(leftRatio.value * 100).toFixed(2)}%` }));
function startSplitDrag(e) {
  if (e.button !== undefined && e.button !== 0) return;
  const el = splitEl.value;
  if (!el) return;
  e.preventDefault();
  const rect = el.getBoundingClientRect();
  const startX = e.clientX;
  const startRatio = leftRatio.value;
  splitDragging.value = true;
  const onMove = (ev) => {
    const minL = Math.min(0.45, 360 / Math.max(rect.width, 1));
    const maxL = Math.max(0.55, 1 - 320 / Math.max(rect.width, 1));
    const ratio = startRatio + (ev.clientX - startX) / Math.max(rect.width, 1);
    leftRatio.value = Math.min(maxL, Math.max(minL, ratio));
  };
  const onUp = () => {
    splitDragging.value = false;
    window.removeEventListener("pointermove", onMove);
    window.removeEventListener("pointerup", onUp);
    try { localStorage.setItem(SPLIT_KEY, leftRatio.value.toFixed(4)); } catch (_) {}
  };
  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onUp);
}
function resetSplit() {
  leftRatio.value = 0.56;
  try { localStorage.setItem(SPLIT_KEY, "0.56"); } catch (_) {}
}

const form = reactive({
  port: "", host: "127.0.0.1", domain: "",
  rules: [], fbMode: "passthrough", fbTarget: "",
  invalidCert: false, forceCors: false,
  tlsMode: "off", tlsCert: "", tlsKey: "", remark: "",
});

const projectName = computed(() => {
  const p = store.projects.find((x) => x.id === props.tab.pid);
  return p ? `${p.name} (${p.id})` : props.tab.pid;
});
const editingTitle = computed(() => (editingId.value ? "编辑监听器" : "新增监听器"));
const runningCount = computed(() => listeners.value.filter((l) => l.enabled && l.running).length);
const disabledCount = computed(() => listeners.value.filter((l) => !l.enabled).length);
const listenerSummary = computed(() => {
  if (!listeners.value.length) return "";
  const filtered = listenerQuery.value.trim() || listenerFilter.value !== "all";
  if (filtered) return `${visibleListeners.value.length}/${listeners.value.length} 个匹配`;
  return `${listeners.value.length} 个 · ${runningCount.value} 监听中 · ${disabledCount.value} 停用`;
});
const visibleListeners = computed(() => {
  const q = listenerQuery.value.trim().toLowerCase();
  return listeners.value.filter((l) => {
    if (listenerFilter.value === "running" && !(l.enabled && l.running)) return false;
    if (listenerFilter.value === "error" && !(l.enabled && !l.running)) return false;
    if (listenerFilter.value === "disabled" && l.enabled) return false;
    if (!q) return true;
    const hay = [
      l.listen_port, l.listen_host, l.domain_hint, l.remark, l.tls_mode,
      l.fallback?.target, l.fallback?.mode, ...ruleSummary(l),
      ...(l.rules || []).map((r) => `${r.kind || ""} ${r.match_type || ""} ${r.target || ""} ${r.file_path || ""} ${r.download_name || ""}`),
    ].join(" ").toLowerCase();
    return hay.includes(q);
  });
});
const visibleHistory = computed(() => {
  const q = histQuery.value.trim().toLowerCase();
  return history.value.filter((h) => {
    if (histFilter.value === "fail" && !(h.status === 0 || h.status >= 400)) return false;
    if (histFilter.value === "ok" && !(h.status >= 200 && h.status < 400)) return false;
    if (!q) return true;
    const hay = [h.method, h.path, h.status || "ERR", h.hit, h.upstream, h.error].join(" ").toLowerCase();
    return hay.includes(q);
  });
});
const isDirty = computed(() => viewMode.value === "edit" && formState() !== baseSnapshot.value);

// ---------------- 轮询：仅标签激活且处于列表视图时刷新 ----------------
const active = computed(() => store.activeTabId === props.tab.id);
watch(
  active,
  (v) => {
    if (v) {
      refresh().catch((e) => toast(`加载代理配置失败: ${e}`, true));
      startPoll();
    } else {
      stopPoll();
    }
  },
  { immediate: true },
);
function startPoll() {
  stopPoll();
  pollTimer = setInterval(() => {
    if (viewMode.value === "list") refresh().catch(() => {});
  }, 2000);
}
function stopPoll() {
  if (pollTimer) clearInterval(pollTimer);
  pollTimer = null;
}
onBeforeUnmount(stopPoll);

async function refresh() {
  const [ls, hist] = await invoke("proxy_listeners", { proj: props.tab.pid });
  listeners.value = ls || [];
  history.value = hist || [];
}

function ruleSummary(l) {
  return l.rules.map((r) => {
    if (r.kind === "file") {
      const name = (r.download_name || "").trim() || String(r.file_path || "").split(/[\\/]/).pop() || "?";
      return `${r.prefix} → 文件 ${name}`;
    }
    return `${r.prefix} → ${r.target}${r.rewrite_prefix ? ` (改写 ${r.rewrite_prefix})` : r.strip_prefix ? " (剥离)" : ""}`;
  });
}
function fbText(l) {
  return l.fallback.mode === "passthrough" ? `直通 ${l.fallback.target}` : "返回 404";
}
function ruleKindHint(r) {
  if (r.kind === "file") return "命中后返回本地文件下载";
  return r.match_type === "exact" ? "精确匹配完整路径" : "前缀匹配该路径下全部请求（最长优先）";
}

// ---------------- 列表动作 ----------------
async function toggle(l, enabled) {
  toggling.add(l.id);
  try {
    await invoke("proxy_listener_toggle", { proj: props.tab.pid, id: l.id, enabled });
    toast(enabled ? `监听器 ${l.listen_port} 已启用` : `监听器 ${l.listen_port} 已停用`, false);
  } catch (err) {
    toast(`启停失败: ${err}`, true);
  } finally {
    toggling.delete(l.id);
  }
  refresh().catch(() => {});
}
function del(l) {
  confirmBox(`删除监听器 ${l.listen_port}（${l.rules.length} 条规则）？`, async () => {
    try {
      await invoke("proxy_listener_delete", { proj: props.tab.pid, id: l.id });
      toast("监听器已删除", false);
    } catch (e) {
      toast(`删除失败: ${e}`, true);
    }
    refresh().catch(() => {});
  });
}
async function clearHist() {
  try {
    await invoke("proxy_history_clear", { proj: props.tab.pid });
  } catch (e) {
    toast(`清空失败: ${e}`, true);
  }
  refresh().catch(() => {});
}
function canReplay(h) {
  const l = listeners.value.find((x) => x.listen_port === h.port);
  return !!l && l.running;
}
async function replay(h) {
  try {
    const [st, ms] = await invoke("proxy_replay", { port: h.port, path: h.path });
    toast(`重放 ${h.path} → HTTP ${st}（${ms}ms）`, false);
  } catch (e) {
    toast(`重放失败: ${e}`, true);
  }
  refresh().catch(() => {});
}

// ---------------- 配置导入 / 导出 ----------------
async function doExport() {
  try {
    const path = await invoke("proxy_export_config", { proj: props.tab.pid });
    toast(`配置已导出：${path}`, false);
  } catch (e) {
    toast(`导出失败: ${e}`, true);
  }
}
function pickImport() {
  fileEl.value?.click();
}
async function onImportFile(e) {
  const f = e.target.files?.[0];
  e.target.value = "";
  if (!f) return;
  let text = "";
  try {
    text = await f.text();
  } catch (err) {
    return toast(`读取文件失败: ${err}`, true);
  }
  try {
    const res = await invoke("proxy_import_config", { proj: props.tab.pid, json: text });
    if (res.imported) toast(`已导入 ${res.imported} 个监听器（默认停用，请按需启用）`, false);
    else toast("未导入任何监听器", true);
    if (res.skipped?.length) {
      toast(`跳过 ${res.skipped.length} 项：${res.skipped[0]}${res.skipped.length > 1 ? " 等" : ""}`, true);
    }
  } catch (err) {
    toast(`导入失败: ${err}`, true);
  }
  refresh().catch(() => {});
}

// ---------------- 编辑视图 ----------------
function ruleDefaults(r = {}) {
  return {
    prefix: r.prefix || "",
    kind: r.kind === "file" ? "file" : "proxy",
    match_type: r.match_type === "exact" ? "exact" : "prefix",
    target: r.target || "",
    file_path: r.file_path || "",
    download_name: r.download_name || "",
    strip_prefix: r.strip_prefix !== false,
    rewrite_prefix: r.rewrite_prefix || "",
  };
}

function formState() {
  return JSON.stringify({
    port: form.port, host: form.host, domain: form.domain, rules: form.rules,
    fbMode: form.fbMode, fbTarget: form.fbTarget,
    invalidCert: form.invalidCert, forceCors: form.forceCors,
    tlsMode: form.tlsMode, tlsCert: form.tlsCert, tlsKey: form.tlsKey, remark: form.remark,
  });
}

function showList() {
  viewMode.value = "list";
  baseSnapshot.value = "";
}
function showEdit(l, copy = false) {
  editingId.value = l && !copy ? l.id : null;
  editingEnabled.value = l ? (copy ? false : !!l.enabled) : true;
  form.port = l && !copy ? l.listen_port : "";
  form.host = l ? l.listen_host || "127.0.0.1" : "127.0.0.1";
  form.domain = l ? l.domain_hint || "" : "";
  form.fbMode = l ? l.fallback?.mode || "passthrough" : "passthrough";
  form.fbTarget = l ? l.fallback?.target || "" : "";
  form.invalidCert = !!(l && l.allow_invalid_upstream_cert);
  form.forceCors = !!(l && l.force_cors);
  form.remark = l ? (copy ? `${l.remark ? l.remark + " " : ""}副本` : l.remark || "") : "";
  form.tlsMode = l ? l.tls_mode || "off" : "off";
  form.tlsCert = l ? l.tls_cert || "" : "";
  form.tlsKey = l ? l.tls_key || "" : "";
  form.rules = l && l.rules?.length
    ? l.rules.map(ruleDefaults)
    : [ruleDefaults({ prefix: "/vmock", target: "http://127.0.0.1:8080", strip_prefix: true })];
  testResult.value = "";
  caInfo.value = null;
  if (form.tlsMode === "auto") loadCaInfo();
  viewMode.value = "edit";
  baseSnapshot.value = formState();
}
function copyListener(l) {
  showEdit(l, true);
}
function cancelEdit() {
  if (isDirty.value) {
    confirmBox("当前监听器有未保存的修改，确定放弃？", showList);
    return;
  }
  showList();
}
function loadCaInfo() {
  invoke("proxy_ca_info").then((info) => (caInfo.value = info)).catch(() => {});
}
function onTlsChange(v) {
  if (v === "auto") loadCaInfo();
}
function addRule() {
  form.rules.push(ruleDefaults({ strip_prefix: true }));
}
function onRuleTypeChange(r, v) {
  const [kind, matchType] = String(v).split("-");
  r.kind = kind === "file" ? "file" : "proxy";
  r.match_type = matchType === "exact" ? "exact" : "prefix";
}
function delRule(i) {
  form.rules.splice(i, 1);
  if (!form.rules.length) addRule();
}

function buildListener() {
  return {
    id: editingId.value || "",
    enabled: editingEnabled.value,
    listen_port: Number.parseInt(String(form.port).trim(), 10) || 0,
    listen_host: String(form.host || "").trim() || "127.0.0.1",
    domain_hint: String(form.domain || "").trim(),
    rules: form.rules
      .map((r) => ({
        prefix: String(r.prefix || "").trim(),
        target: String(r.target || "").trim(),
        strip_prefix: !!r.strip_prefix,
        rewrite_prefix: String(r.rewrite_prefix || "").trim(),
        kind: r.kind === "file" ? "file" : "proxy",
        match_type: r.match_type === "exact" ? "exact" : "prefix",
        file_path: String(r.file_path || "").trim(),
        download_name: String(r.download_name || "").trim(),
      }))
      .filter((r) => r.prefix),
    fallback: { mode: form.fbMode, target: String(form.fbTarget || "").trim() },
    allow_invalid_upstream_cert: !!form.invalidCert,
    force_cors: !!form.forceCors,
    tls_mode: form.tlsMode,
    tls_cert: String(form.tlsCert || "").trim(),
    tls_key: String(form.tlsKey || "").trim(),
    remark: String(form.remark || "").trim(),
  };
}

function validateForm(l) {
  if (!Number.isInteger(l.listen_port) || l.listen_port < 1 || l.listen_port > 65535) {
    return "请填写有效的监听端口（1~65535）";
  }
  if (!l.listen_host) return "请填写监听地址";
  const seen = new Set();
  for (const [i, r] of l.rules.entries()) {
    const n = i + 1;
    if (!r.prefix.startsWith("/")) return `第 ${n} 条规则：匹配路径必须以 / 开头`;
    const key = `${r.match_type}:${r.prefix}`;
    if (seen.has(key)) return `第 ${n} 条规则：与前面的规则重复（${r.prefix}）`;
    seen.add(key);
    if (r.rewrite_prefix && !r.rewrite_prefix.startsWith("/")) return `第 ${n} 条规则：改写前缀必须以 / 开头`;
    if (r.kind === "file") {
      if (!r.file_path) return `第 ${n} 条规则：文件规则必须填写本地文件路径`;
    } else {
      if (!r.target) return `第 ${n} 条规则：请填写目标地址`;
      if (!/^https?:\/\//i.test(r.target)) return `第 ${n} 条规则：目标地址必须以 http:// 或 https:// 开头`;
    }
  }
  if (!l.rules.length && l.fallback.mode !== "passthrough") {
    return "无转发规则且兜底为 404 时，监听器无任何作用";
  }
  if (l.fallback.mode === "passthrough") {
    if (!l.fallback.target) return "兜底模式为直通原站时，必须填写原站真实地址";
    if (!/^https?:\/\//i.test(l.fallback.target)) return "兜底目标必须以 http:// 或 https:// 开头";
  }
  if (l.tls_mode === "custom") {
    if (!l.tls_cert) return "自定义证书模式必须填写证书链 PEM 路径";
    if (!l.tls_key) return "自定义证书模式必须填写私钥 PEM 路径";
  }
  return "";
}

async function save() {
  const listener = buildListener();
  const err = validateForm(listener);
  if (err) return toast(err, true);
  try {
    await invoke("proxy_listener_save", { proj: props.tab.pid, listener, origId: editingId.value || null });
    toast(`监听器 ${listener.listen_port} 已保存并生效`, false);
  } catch (e) {
    return toast(`保存失败: ${e}`, true);
  }
  showList();
  refresh().catch(() => {});
}

async function pxTest(target) {
  if (!target) return (testResult.value = "请先填写目标地址");
  testResult.value = "测试中…";
  try {
    const [status, ms] = await invoke("proxy_test_connect", {
      target,
      allowInvalidCert: form.invalidCert,
    });
    testResult.value = `HTTP ${status}（${ms}ms）`;
  } catch (e) {
    testResult.value = `失败: ${e}`;
  }
}

// ---------------- 输入补全候选（历史路径 / 历史目标 / 本项目服务端口） ----------------
function pathCandidates() {
  const out = new Map();
  for (const h of history.value) {
    const seg = "/" + h.path.replace(/^\//, "").split(/[?#]/)[0].split("/")[0];
    const full = h.path.split("?")[0];
    if (seg.length > 1 && !out.has(seg)) out.set(seg, { text: seg, label: "前缀" });
    if (!out.has(full)) out.set(full, { text: full, label: `${h.status || "ERR"} · ${fmtHistTs(h.ts)}` });
  }
  return [...out.values()];
}
function targetCandidates() {
  const out = new Map();
  for (const h of history.value) {
    if (h.upstream) {
      const mt = h.upstream.match(/^(https?:\/\/[^/]+)/);
      if (mt && !out.has(mt[1])) out.set(mt[1], { text: mt[1], label: "历史目标" });
    }
  }
  for (const l of listeners.value) {
    for (const r of l.rules) {
      const mt = (r.target || "").match(/^(https?:\/\/[^/]+)/);
      if (mt && !out.has(mt[1])) out.set(mt[1], { text: mt[1], label: "已配置规则" });
    }
    if (l.fallback.target && !out.has(l.fallback.target)) {
      out.set(l.fallback.target, { text: l.fallback.target, label: "兜底目标" });
    }
  }
  for (const row of store.rows || []) {
    if (row.proj_id === props.tab.pid && row.port) {
      const t = `http://127.0.0.1:${row.port}`;
      if (!out.has(t)) out.set(t, { text: t, label: `服务 ${row.id}` });
    }
  }
  return [...out.values()];
}
</script>
