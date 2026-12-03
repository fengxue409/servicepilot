<template>
  <a-modal v-model:visible="m.visible" :title="`反向代理 · ${m.pid || ''}`" :width="760" :footer="true" unmount-on-close>
    <!-- 列表视图 -->
    <div v-if="viewMode === 'list'">
      <div style="display: flex; align-items: center; gap: 10px; margin-bottom: 8px">
        <a-button type="primary" size="small" @click="showEdit(null)">＋ 添加监听器</a-button>
        <span class="ph-empty px-list-hint">
          请求按最长前缀优先匹配规则；未命中走兜底（直通原站或 404）
        </span>
      </div>
      <div class="px-table-scroll">
      <table class="proxy-table px-table-list">
        <thead>
          <tr><th>监听端口</th><th>伪装域名</th><th>转发规则</th><th>兜底</th><th>状态</th><th>启用</th><th>操作</th></tr>
        </thead>
        <tbody>
          <tr v-if="!listeners.length"><td colspan="7" class="ph-empty">（暂无监听器，点击「添加监听器」创建）</td></tr>
          <tr v-for="l in listeners" :key="l.id">
            <td class="mono" data-label="监听端口">{{ l.listen_port }}</td>
            <td data-label="伪装域名">{{ l.domain_hint || "—" }}</td>
            <td data-label="转发规则" :title="ruleSummary(l).join('\n') || '无规则'">
              {{ ruleSummary(l).slice(0, 2).join("；") + (ruleSummary(l).length > 2 ? ` 等 ${ruleSummary(l).length} 条` : "") || "（无规则，全部走兜底）" }}
            </td>
            <td data-label="兜底" :title="fbText(l)">{{ fbText(l) }}</td>
            <td data-label="状态">
              <span v-if="!l.enabled" class="pill stopped">停用</span>
              <span v-else-if="l.running" class="pill running">监听中</span>
              <span v-else class="pill exited" :title="l.error || '未运行'">异常</span>
            </td>
            <td data-label="启用"><a-checkbox :model-value="l.enabled" @change="(v) => toggle(l, v)" /></td>
            <td data-label="操作" style="white-space: nowrap">
              <a-button size="mini" @click="showEdit(l)">编辑</a-button>
              <a-button status="danger" size="mini" @click="del(l)">删除</a-button>
            </td>
          </tr>
        </tbody>
      </table>
      </div>
      <div style="display: flex; align-items: center; gap: 8px; margin-top: 12px">
        <span style="font-weight: 600">近期请求</span>
        <a-button size="mini" @click="clearHist" title="清空本项目的请求历史记录">清空</a-button>
      </div>
      <div style="max-height: 180px; overflow-y: auto">
        <div v-if="!history.length" class="ph-empty">（暂无请求）</div>
        <div v-for="(h, i) in history" :key="i" class="px-hist-row" :class="{ 'px-hist-err': h.status === 0 }" :title="h.error || ''">
          <span class="mono px-hist-ts">{{ fmtHistTs(h.ts) }}</span>
          <span class="mono px-hist-method">{{ h.method }}</span>
          <span class="mono px-hist-path">{{ h.path }}</span>
          <span class="pill" :class="h.status >= 200 && h.status < 400 ? 'running' : 'exited'">{{ h.status || "ERR" }}</span>
          <span class="px-hist-ms">{{ h.ms }}ms</span>
          <span class="px-hist-hit" :title="h.upstream || ''">{{ h.hit }}</span>
          <a-button v-if="h.method === 'GET' || h.method === 'HEAD'" v-show="h.status !== 101"
                    size="mini" type="text" title="按原路径重发该请求" @click="replay(h)">↻</a-button>
        </div>
      </div>
    </div>

    <!-- 编辑视图：按监听 → 规则 → 兜底 → TLS → 备注 分组 -->
    <div v-else class="px-edit">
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
            <div class="px-rule-main px-form-grid">
              <label class="px-field">
                <div class="px-route-head">
                  <span class="px-label">匹配</span>
                  <a-select :model-value="(r.kind === 'file' ? 'file' : 'proxy') + '-' + (r.match_type === 'exact' ? 'exact' : 'prefix')"
                            size="mini" class="px-kind" @change="(v) => onRuleTypeChange(r, v)"
                            title="转发 = 代理到上游服务；文件 = 返回本地文件下载；前缀 = 匹配该前缀下所有路径（最长优先）；精确 = 仅匹配该完整路径">
                    <a-option value="proxy-prefix">转发 · 前缀</a-option>
                    <a-option value="proxy-exact">转发 · 精确</a-option>
                    <a-option value="file-exact">文件 · 精确</a-option>
                  </a-select>
                </div>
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
                    <a-checkbox v-model="r.strip_prefix">剥离</a-checkbox>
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
            <div class="px-rule-ops">
              <a-button v-if="r.kind !== 'file'" size="mini" title="测试该规则目标地址可达性" @click="pxTest(r.target)">测试</a-button>
              <a-button status="danger" size="mini" title="删除该规则" @click="delRule(i)">删除</a-button>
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
          <label class="px-field">
            <span class="px-label">兜底目标 <em class="px-hint">原站真实地址，勿填伪装域名/本机地址</em></span>
            <RuleInput v-model="form.fbTarget" size="small" placeholder="https://原站IP:端口" :candidates="targetCandidates" />
          </label>
          <div class="px-field px-test">
            <span class="px-label">连通性测试</span>
            <div class="px-test-row">
              <a-button size="small" @click="pxTest(form.fbTarget)" title="对兜底目标发起真实 GET 探测（5 秒超时）">测试连接</a-button>
              <span class="px-test-result">{{ testResult }}</span>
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
          自签 CA 证书（首次使用请导入系统「受信任的根证书颁发机构」）：<span class="mono">{{ caInfo.path }}</span>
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

    <template #footer>
      <a-button v-if="viewMode === 'edit'" @click="viewMode = 'list'">取消</a-button>
      <a-button v-if="viewMode === 'edit'" type="primary" @click="save">保存</a-button>
      <a-button v-if="viewMode === 'list'" @click="m.visible = false">关闭</a-button>
    </template>
  </a-modal>
</template>

<script setup>
import { computed, reactive, ref, watch } from "vue";
import { invoke } from "../../lib/ipc.js";
import { store, modals, toast, confirmBox } from "../../stores/store.js";
import { fmtHistTs } from "../../lib/format.js";
import RuleInput from "./RuleInput.vue";

const m = modals.proxy;
const viewMode = ref("list");
const listeners = ref([]);
const history = ref([]);
const caInfo = ref(null);
const testResult = ref("");
let origId = null;
let editingEnabled = true;
let pollTimer = null;

const form = reactive({
  port: "", host: "127.0.0.1", domain: "",
  rules: [], fbMode: "passthrough", fbTarget: "",
  invalidCert: false, forceCors: false,
  tlsMode: "off", tlsCert: "", tlsKey: "", remark: "",
});

watch(
  () => m.visible,
  (v) => {
    if (v) {
      showList();
      refresh().catch((e) => toast(`加载代理配置失败: ${e}`, true));
      clearInterval(pollTimer);
      pollTimer = setInterval(() => {
        if (!m.visible) return clearInterval(pollTimer);
        if (viewMode.value === "list") refresh().catch(() => {}); // 编辑视图不刷列表
      }, 2000);
    } else {
      clearInterval(pollTimer);
    }
  },
);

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

async function refresh() {
  const [ls, hist] = await invoke("proxy_listeners", { proj: m.pid });
  listeners.value = ls || [];
  history.value = hist || [];
}

function showList() {
  viewMode.value = "list";
}

// ---------------- 编辑视图 ----------------
function defaultListener() {
  return {
    id: "", enabled: true, listen_port: null, listen_host: "127.0.0.1", domain_hint: "",
    rules: [{ prefix: "/vmock", target: "http://127.0.0.1:8080", strip_prefix: true, rewrite_prefix: "" }],
    fallback: { mode: "passthrough", target: "" },
    allow_invalid_upstream_cert: false, force_cors: false, remark: "",
  };
}

function showEdit(l) {
  origId = l ? l.id : null;
  editingEnabled = l ? l.enabled : true;
  viewMode.value = "edit";
  form.port = l ? l.listen_port : "";
  form.host = l ? l.listen_host : "127.0.0.1";
  form.domain = l ? l.domain_hint : "";
  form.fbMode = l ? l.fallback.mode : "passthrough";
  form.fbTarget = l ? l.fallback.target : "";
  form.invalidCert = l ? l.allow_invalid_upstream_cert : false;
  form.forceCors = l ? l.force_cors : false;
  form.remark = l ? l.remark : "";
  form.tlsMode = l ? l.tls_mode || "off" : "off";
  form.tlsCert = l ? l.tls_cert : "";
  form.tlsKey = l ? l.tls_key : "";
  form.rules = (l ? l.rules : [defaultListener().rules[0]]).map((r) => ({ ...r }));
  testResult.value = "";
  if (form.tlsMode === "auto") {
    invoke("proxy_ca_info").then((info) => (caInfo.value = info));
  }
}
function onTlsChange(v) {
  if (v === "auto") invoke("proxy_ca_info").then((info) => (caInfo.value = info));
}
function addRule() {
  form.rules.push({ prefix: "", target: "", strip_prefix: true, rewrite_prefix: "", kind: "proxy", match_type: "prefix", file_path: "", download_name: "" });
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

// ---------------- 列表动作 ----------------
async function toggle(l, enabled) {
  try {
    await invoke("proxy_listener_toggle", { proj: m.pid, id: l.id, enabled });
    toast(enabled ? `监听器 ${l.listen_port} 已启用` : `监听器 ${l.listen_port} 已停用`, false);
  } catch (err) {
    toast(`启停失败: ${err}`, true);
  }
  refresh().catch(() => {});
}
function del(l) {
  confirmBox(`删除监听器 ${l.listen_port}（${l.rules.length} 条规则）？`, async () => {
    await invoke("proxy_listener_delete", { proj: m.pid, id: l.id });
    toast("监听器已删除", false);
    refresh().catch(() => {});
  });
}
async function clearHist() {
  await invoke("proxy_history_clear", { proj: m.pid });
  refresh().catch(() => {});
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

async function save() {
  const listener = {
    id: origId || "",
    enabled: editingEnabled,
    listen_port: parseInt(form.port, 10) || 0,
    listen_host: form.host.trim() || "127.0.0.1",
    domain_hint: form.domain.trim(),
    rules: form.rules
      .map((r) => ({
        prefix: r.prefix.trim(),
        target: r.target.trim(),
        strip_prefix: !!r.strip_prefix,
        rewrite_prefix: r.rewrite_prefix.trim(),
        kind: r.kind === "file" ? "file" : "proxy",
        match_type: r.match_type === "exact" ? "exact" : "prefix",
        file_path: r.file_path.trim(),
        download_name: r.download_name.trim(),
      }))
      .filter((r) => r.prefix),
    fallback: { mode: form.fbMode, target: form.fbTarget.trim() },
    allow_invalid_upstream_cert: form.invalidCert,
    force_cors: form.forceCors,
    tls_mode: form.tlsMode,
    tls_cert: form.tlsCert.trim(),
    tls_key: form.tlsKey.trim(),
    remark: form.remark.trim(),
  };
  if (!listener.listen_port) return toast("请填写监听端口", true);
  if (!listener.rules.length && listener.fallback.mode !== "passthrough") {
    return toast("无转发规则且兜底为 404 时，监听器无任何作用", true);
  }
  try {
    await invoke("proxy_listener_save", { proj: m.pid, listener, origId });
    toast(`监听器 ${listener.listen_port} 已保存并生效`, false);
  } catch (e) {
    return toast(`保存失败: ${e}`, true);
  }
  showList();
  refresh().catch(() => {});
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
      const mt = r.target.match(/^(https?:\/\/[^/]+)/);
      if (mt && !out.has(mt[1])) out.set(mt[1], { text: mt[1], label: "已配置规则" });
    }
    if (l.fallback.target && !out.has(l.fallback.target)) {
      out.set(l.fallback.target, { text: l.fallback.target, label: "兜底目标" });
    }
  }
  for (const row of store.rows || []) {
    if (row.proj_id === m.pid && row.port) {
      const t = `http://127.0.0.1:${row.port}`;
      if (!out.has(t)) out.set(t, { text: t, label: `服务 ${row.id}` });
    }
  }
  return [...out.values()];
}
</script>
