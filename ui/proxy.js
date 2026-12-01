// 反向代理 UI：监听器列表/编辑两视图 + 近期请求轮询 + 输入框历史补全。
// 依赖 app.js 的 $ / toast / invoke / state（本脚本加载于 app.js 之后）。

const proxyUI = {
  proj: null, // 当前打开弹窗的项目 id
  listeners: [],
  history: [],
  origId: null, // 编辑中的监听器原 id（null = 新增）
  editingEnabled: true, // 编辑时保留原启用状态（启停由列表开关负责，保存不隐式改动）
  pollTimer: null,
};

// ---------------- 弹窗开关与数据刷新 ----------------

function openProxyModal(pid) {
  proxyUI.proj = pid;
  $("proxy-title").textContent = `反向代理 · ${pid}`;
  $("modal-proxy").classList.remove("hidden");
  proxyShowListView();
  proxyRefresh().catch((e) => toast(`加载代理配置失败: ${e}`, true));
  clearInterval(proxyUI.pollTimer);
  proxyUI.pollTimer = setInterval(() => {
    if ($("modal-proxy").classList.contains("hidden")) {
      clearInterval(proxyUI.pollTimer);
      return;
    }
    // 编辑视图不刷列表（避免表单下方无历史区时白忙），仅列表视图轮询
    if (!$("proxy-list-view").hidden) proxyRefresh().catch(() => {});
  }, 2000);
}

async function proxyRefresh() {
  const [listeners, history] = await invoke("proxy_listeners", { proj: proxyUI.proj });
  proxyUI.listeners = listeners || [];
  proxyUI.history = history || [];
  renderProxyList();
  renderProxyHist();
}

// ---------------- 列表视图 ----------------

function proxyShowListView() {
  $("proxy-list-view").hidden = false;
  $("proxy-edit-view").hidden = true;
  $("btn-px-save").hidden = true;
  $("btn-px-cancel").hidden = true;
  renderProxyList();
  renderProxyHist();
}

function fbText(l) {
  return l.fallback.mode === "passthrough" ? `直通 ${l.fallback.target}` : "返回 404";
}

function renderProxyList() {
  const tb = $("proxy-tbody");
  tb.innerHTML = "";
  if (!proxyUI.listeners.length) {
    tb.innerHTML = `<tr><td colspan="7" class="ph-empty">（暂无监听器，点击「添加监听器」创建）</td></tr>`;
    return;
  }
  for (const l of proxyUI.listeners) {
    const tr = document.createElement("tr");
    tr.innerHTML = `
      <td class="mono">${l.listen_port}</td>
      <td>${escapeHtml(l.domain_hint || "—")}</td>
      <td class="proxy-rule-cell"></td>
      <td class="proxy-fb"></td>
      <td class="proxy-st"></td>
      <td><input type="checkbox" class="px-enabled" ${l.enabled ? "checked" : ""} /></td>
      <td class="proxy-ops">
        <button class="btn btn-ghost btn-sm px-edit">编辑</button>
        <button class="btn btn-danger btn-sm px-del">删除</button>
      </td>`;
    // 规则摘要：前缀 → 目标（剥离/改写标注），超 2 条折叠计数
    const cell = tr.querySelector(".proxy-rule-cell");
    const parts = l.rules.map((r) => `${r.prefix} → ${r.target}${r.rewrite_prefix ? ` (改写 ${r.rewrite_prefix})` : r.strip_prefix ? " (剥离)" : ""}`);
    cell.textContent = parts.length ? parts.slice(0, 2).join("；") + (parts.length > 2 ? ` 等 ${parts.length} 条` : "") : "（无规则，全部走兜底）";
    cell.title = parts.join("\n") || "无规则";
    const fb = tr.querySelector(".proxy-fb");
    fb.textContent = fbText(l);
    fb.title = fbText(l);
    const st = tr.querySelector(".proxy-st");
    if (!l.enabled) {
      st.innerHTML = `<span class="pill stopped">停用</span>`;
    } else if (l.running) {
      st.innerHTML = `<span class="pill running">监听中</span>`;
    } else {
      st.innerHTML = `<span class="pill exited" title="${escapeHtml(l.error || "未运行")}">异常</span>`;
    }
    tr.querySelector(".px-enabled").addEventListener("change", async (e) => {
      try {
        await invoke("proxy_listener_toggle", { proj: proxyUI.proj, id: l.id, enabled: e.target.checked });
        toast(e.target.checked ? `监听器 ${l.listen_port} 已启用` : `监听器 ${l.listen_port} 已停用`, false);
      } catch (err) {
        e.target.checked = !e.target.checked;
        toast(`启停失败: ${err}`, true);
      }
      proxyRefresh().catch(() => {});
    });
    tr.querySelector(".px-edit").addEventListener("click", () => proxyShowEditView(l));
    tr.querySelector(".px-del").addEventListener("click", () => {
      confirmBox(`删除监听器 ${l.listen_port}（${l.rules.length} 条规则）？`, async () => {
        await invoke("proxy_listener_delete", { proj: proxyUI.proj, id: l.id });
        toast("监听器已删除", false);
        proxyRefresh().catch(() => {});
      });
    });
    tb.appendChild(tr);
  }
}

function renderProxyHist() {
  const box = $("proxy-hist");
  if (!proxyUI.history.length) {
    box.innerHTML = `<div class="ph-empty">（暂无请求）</div>`;
    return;
  }
  const rows = proxyUI.history
    .map((h, i) => {
      // GET/HEAD 可一键重放（重新走匹配规则，结果计入历史）；升级/POST 等不提供
      const replayable = (h.method === "GET" || h.method === "HEAD") && h.status !== 101;
      return `
      <div class="px-hist-row ${h.status === 0 ? "px-hist-err" : ""}" title="${escapeHtml(h.error || "")}">
        <span class="mono px-hist-ts">${fmtHistTs(h.ts)}</span>
        <span class="mono px-hist-method">${escapeHtml(h.method)}</span>
        <span class="mono px-hist-path">${escapeHtml(h.path)}</span>
        <span class="pill ${h.status >= 200 && h.status < 400 ? "running" : "exited"}">${h.status || "ERR"}</span>
        <span class="px-hist-ms">${h.ms}ms</span>
        <span class="px-hist-hit" title="${escapeHtml(h.upstream || "")}">${escapeHtml(h.hit)}</span>
        ${replayable ? `<button class="btn btn-ghost btn-sm px-hist-replay" data-i="${i}" title="按原路径重发该请求">↻</button>` : ""}
      </div>`;
    })
    .join("");
  box.innerHTML = rows;
  box.querySelectorAll(".px-hist-replay").forEach((btn) =>
    btn.addEventListener("click", async () => {
      const h = proxyUI.history[btn.dataset.i];
      try {
        const [st, ms] = await invoke("proxy_replay", { port: h.port, path: h.path });
        toast(`重放 ${h.path} → HTTP ${st}（${ms}ms）`, false);
      } catch (e) {
        toast(`重放失败: ${e}`, true);
      }
      proxyRefresh().catch(() => {});
    })
  );
}

function fmtHistTs(rfc3339) {
  const d = new Date(rfc3339);
  return isNaN(d) ? rfc3339 : d.toLocaleTimeString("zh-CN", { hour12: false });
}

$("btn-proxy-hist-clear").addEventListener("click", async () => {
  await invoke("proxy_history_clear", { proj: proxyUI.proj });
  proxyRefresh().catch(() => {});
});

// ---------------- 编辑视图 ----------------

// 新增默认值：兜底直通是常见形态（伪装域名场景），便于用户只填端口与规则
function defaultListener() {
  return {
    id: "",
    enabled: true,
    listen_port: null,
    listen_host: "127.0.0.1",
    domain_hint: "",
    rules: [{ prefix: "/vmock", target: "http://127.0.0.1:8080", strip_prefix: true, rewrite_prefix: "" }],
    fallback: { mode: "passthrough", target: "" },
    allow_invalid_upstream_cert: false,
    force_cors: false,
    remark: "",
  };
}

function proxyShowEditView(l) {
  proxyUI.origId = l ? l.id : null;
  proxyUI.editingEnabled = l ? l.enabled : true;
  $("proxy-list-view").hidden = true;
  $("proxy-edit-view").hidden = false;
  $("btn-px-save").hidden = false;
  $("btn-px-cancel").hidden = false;
  $("px-port").value = l ? l.listen_port : "";
  $("px-host").value = l ? l.listen_host : "127.0.0.1";
  $("px-domain").value = l ? l.domain_hint : "";
  $("px-fb-mode").value = l ? l.fallback.mode : "passthrough";
  $("px-fb-target").value = l ? l.fallback.target : "";
  $("px-invalid-cert").checked = l ? l.allow_invalid_upstream_cert : false;
  $("px-force-cors").checked = l ? l.force_cors : false;
  $("px-remark").value = l ? l.remark : "";
  setTlsMode(l ? l.tls_mode || "off" : "off");
  $("px-tls-cert").value = l ? l.tls_cert : "";
  $("px-tls-key").value = l ? l.tls_key : "";
  $("px-test-result").textContent = "";
  renderRuleRows(l ? l.rules : [defaultListener().rules[0]]);
  bindRuleSuggests();
}

// TLS 模式切换：custom 显示证书路径，auto 显示 CA 导出引导
function setTlsMode(mode) {
  $("px-tls-mode").value = mode;
  $("px-tls-cert-row").hidden = mode !== "custom";
  $("px-tls-key-row").hidden = mode !== "custom";
  const hint = $("px-tls-hint");
  if (mode === "auto") {
    invoke("proxy_ca_info").then((info) => {
      hint.innerHTML = `自签 CA 证书（首次使用请导入系统「受信任的根证书颁发机构」）：<span class="mono">${escapeHtml(info.path)}</span>
        <button class="btn btn-ghost btn-sm" id="btn-px-ca-dir">打开目录</button>`;
      $("btn-px-ca-dir").addEventListener("click", () => invoke("proxy_ca_open_dir"));
      hint.hidden = false;
    });
  } else {
    hint.hidden = true;
  }
}

$("px-tls-mode").addEventListener("change", (e) => setTlsMode(e.target.value));

function renderRuleRows(rules) {
  const tb = $("px-rules");
  tb.innerHTML = "";
  for (const r of rules) {
    const tr = document.createElement("tr");
    tr.innerHTML = `
      <td><input class="px-r-prefix" placeholder="/vmock" value="${escapeHtml(r.prefix)}" /></td>
      <td><input class="px-r-target" placeholder="https://localhost:8080" value="${escapeHtml(r.target)}" /></td>
      <td class="tcenter"><input type="checkbox" class="px-r-strip" ${r.strip_prefix ? "checked" : ""} /></td>
      <td><input class="px-r-rewrite" placeholder="如 /api" value="${escapeHtml(r.rewrite_prefix)}" /></td>
      <td class="tcenter">
        <button class="btn btn-ghost btn-sm px-r-test" title="测试该规则目标地址可达性">测</button>
        <button class="btn btn-danger btn-sm px-r-del" title="删除该规则">✕</button>
      </td>`;
    tr.querySelector(".px-r-del").addEventListener("click", () => {
      tr.remove();
      if (!$("px-rules").rows.length) {
        renderRuleRows([{ prefix: "", target: "", strip_prefix: true, rewrite_prefix: "" }]);
        bindRuleSuggests();
      }
    });
    tr.querySelector(".px-r-test").addEventListener("click", () => pxTest(tr.querySelector(".px-r-target").value));
    tb.appendChild(tr);
  }
}

function collectRules() {
  return [...$("px-rules").rows].map((tr) => ({
    prefix: tr.querySelector(".px-r-prefix").value.trim(),
    target: tr.querySelector(".px-r-target").value.trim(),
    strip_prefix: tr.querySelector(".px-r-strip").checked,
    rewrite_prefix: tr.querySelector(".px-r-rewrite").value.trim(),
  })).filter((r) => r.prefix || r.target);
}

function collectListener() {
  return {
    id: proxyUI.origId || "",
    enabled: proxyUI.editingEnabled,
    listen_port: parseInt($("px-port").value, 10) || 0,
    listen_host: $("px-host").value.trim() || "127.0.0.1",
    domain_hint: $("px-domain").value.trim(),
    rules: collectRules(),
    fallback: { mode: $("px-fb-mode").value, target: $("px-fb-target").value.trim() },
    allow_invalid_upstream_cert: $("px-invalid-cert").checked,
    force_cors: $("px-force-cors").checked,
    tls_mode: $("px-tls-mode").value,
    tls_cert: $("px-tls-cert").value.trim(),
    tls_key: $("px-tls-key").value.trim(),
    remark: $("px-remark").value.trim(),
  };
}

$("btn-px-add-rule").addEventListener("click", () => {
  renderRuleRows([...collectRules(), { prefix: "", target: "", strip_prefix: true, rewrite_prefix: "" }]);
  bindRuleSuggests();
});

$("btn-px-cancel").addEventListener("click", proxyShowListView);

$("btn-px-save").addEventListener("click", async () => {
  const listener = collectListener();
  if (!listener.listen_port) return toast("请填写监听端口", true);
  if (!listener.rules.length && listener.fallback.mode !== "passthrough") {
    return toast("无转发规则且兜底为 404 时，监听器无任何作用", true);
  }
  try {
    await invoke("proxy_listener_save", { proj: proxyUI.proj, listener, origId: proxyUI.origId });
    toast(`监听器 ${listener.listen_port} 已保存并生效`, false);
  } catch (e) {
    return toast(`保存失败: ${e}`, true);
  }
  proxyShowListView();
  proxyRefresh().catch(() => {});
});

$("btn-proxy-add").addEventListener("click", () => proxyShowEditView(null));

async function pxTest(target) {
  const out = $("px-test-result");
  if (!target) return (out.textContent = "请先填写目标地址");
  out.textContent = "测试中…";
  try {
    const [status, ms] = await invoke("proxy_test_connect", {
      target,
      allowInvalidCert: $("px-invalid-cert").checked,
    });
    out.textContent = `HTTP ${status}（${ms}ms）`;
  } catch (e) {
    out.textContent = `失败: ${e}`;
  }
}

$("btn-px-test").addEventListener("click", () => pxTest($("px-fb-target").value.trim()));

// ---------------- 输入补全（历史路径 / 历史目标 / 本项目服务端口） ----------------

function pathCandidates() {
  const out = new Map(); // text -> {text, label}
  for (const h of proxyUI.history) {
    const seg = "/" + h.path.replace(/^\//, "").split(/[?#]/)[0].split("/")[0];
    const full = h.path.split("?")[0];
    if (seg.length > 1 && !out.has(seg)) out.set(seg, { text: seg, label: "前缀" });
    if (!out.has(full)) out.set(full, { text: full, label: `${h.status || "ERR"} · ${fmtHistTs(h.ts)}` });
  }
  return [...out.values()];
}

function targetCandidates() {
  const out = new Map();
  for (const h of proxyUI.history) {
    if (h.upstream) {
      // 上游完整 URL 收敛到 scheme://host:port 级别做候选
      const m = h.upstream.match(/^(https?:\/\/[^/]+)/);
      if (m && !out.has(m[1])) out.set(m[1], { text: m[1], label: "历史目标" });
    }
  }
  for (const l of proxyUI.listeners) {
    for (const r of l.rules) {
      const m = r.target.match(/^(https?:\/\/[^/]+)/);
      if (m && !out.has(m[1])) out.set(m[1], { text: m[1], label: "已配置规则" });
    }
    if (l.fallback.target && !out.has(l.fallback.target)) out.set(l.fallback.target, { text: l.fallback.target, label: "兜底目标" });
  }
  // 本项目已配置端口的服务 → http://127.0.0.1:<port>
  for (const row of state.rows || []) {
    if (row.proj_id === proxyUI.proj && row.port) {
      const t = `http://127.0.0.1:${row.port}`;
      if (!out.has(t)) out.set(t, { text: t, label: `服务 ${row.id}` });
    }
  }
  return [...out.values()];
}

// 输入框聚焦/输入时按子串过滤历史，键入 ↑↓ 选择、Enter/Tab 补全
function bindRuleSuggests() {
  document.querySelectorAll("#px-rules .px-r-prefix").forEach((el) => {
    if (!el.dataset.suggest) {
      el.dataset.suggest = "1";
      attachSuggest(el, pathCandidates);
    }
  });
  document.querySelectorAll("#px-rules .px-r-target").forEach((el) => {
    if (!el.dataset.suggest) {
      el.dataset.suggest = "1";
      attachSuggest(el, targetCandidates);
    }
  });
  if (!$("px-fb-target").dataset.suggest) {
    $("px-fb-target").dataset.suggest = "1";
    attachSuggest($("px-fb-target"), targetCandidates);
  }
}

function attachSuggest(input, getCandidates) {
  const wrap = document.createElement("span");
  wrap.className = "suggest-wrap";
  input.parentNode.insertBefore(wrap, input);
  wrap.appendChild(input);
  const drop = document.createElement("div");
  drop.className = "suggest-drop hidden";
  wrap.appendChild(drop);
  let items = [];
  let idx = -1;

  const hide = () => {
    drop.classList.add("hidden");
    idx = -1;
  };
  const accept = (i) => {
    if (i < 0 || i >= items.length) return;
    input.value = items[i].text;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    hide();
  };
  const paint = () => {
    [...drop.children].forEach((c, i) => c.classList.toggle("active", i === idx));
  };

  const update = () => {
    const q = input.value.trim().toLowerCase();
    const all = getCandidates();
    items = (q ? all.filter((c) => c.text.toLowerCase().includes(q) && c.text.toLowerCase() !== q) : all).slice(0, 8);
    if (!items.length) return hide();
    idx = -1;
    drop.innerHTML = items
      .map((c) => `<div class="suggest-item"><span class="mono">${escapeHtml(c.text)}</span><span class="suggest-label">${escapeHtml(c.label)}</span></div>`)
      .join("");
    [...drop.children].forEach((c, i) => c.addEventListener("mousedown", (e) => { e.preventDefault(); accept(i); }));
    drop.classList.remove("hidden");
  };

  input.addEventListener("input", update);
  input.addEventListener("focus", update);
  input.addEventListener("blur", () => setTimeout(hide, 120));
  input.addEventListener("keydown", (e) => {
    if (drop.classList.contains("hidden")) return;
    if (e.key === "ArrowDown") { idx = Math.min(idx + 1, items.length - 1); paint(); e.preventDefault(); }
    else if (e.key === "ArrowUp") { idx = Math.max(idx - 1, -1); paint(); e.preventDefault(); }
    else if ((e.key === "Enter" || e.key === "Tab") && idx >= 0) { accept(idx); e.preventDefault(); }
    else if (e.key === "Escape") hide();
  });
}

// HTML 转义（历史/配置内容直接插 innerHTML，防注入）
function escapeHtml(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}
