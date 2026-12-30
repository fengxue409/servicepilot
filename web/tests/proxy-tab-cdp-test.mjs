/* 反向代理标签页 UI 场景 CDP 测试：node tests/proxy-tab-cdp-test.mjs [cdpPort]
   前置：vite dev 已启动（mock-tauri 生效），headless Chrome/Edge 已带 --remote-debugging-port 打开。
   覆盖：项目页按钮打开反向代理标签页 → 列表渲染 → 编辑/复制/取消脏确认 → 保存校验 → 历史过滤。 */

import { writeFileSync } from "node:fs";

const PORT = process.argv[2] || "19234";
const results = [];
function check(name, cond, detail) {
  results.push({ name, ok: !!cond, detail: detail ?? "" });
  console.log((cond ? "✓ " : "✗ ") + name + (cond ? "" : `  [${detail ?? ""}]`));
}

async function main() {
  const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
  const page = list.find((t) => t.type === "page" && t.url.includes("5173")) || list.find((t) => t.type === "page");
  if (!page) { console.log("NO_PAGE"); process.exit(1); }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let id = 0;
  const res = new Map();
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); }
  };
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  const send = (method, params = {}) =>
    new Promise((r) => { res.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
  const evalJs = async (expr) => {
    const p = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
    if (p.result?.exceptionDetails) throw new Error("EVAL_FAIL: " + JSON.stringify(p.result.exceptionDetails).slice(0, 400));
    return p.result?.result?.value;
  };
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  await send("Page.enable");
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url: "http://127.0.0.1:5173/" });
  await sleep(2800);

  // 打开反向代理标签页
  const opened = await evalJs(`(async () => {
    for (let i = 0; i < 60 && !document.querySelector(".ph-head"); i++) await new Promise(r => setTimeout(r, 200));
    const btn = [...document.querySelectorAll(".ph-head .arco-btn")].find((b) => b.textContent.includes("反向代理"));
    if (!btn) return "NO_BTN";
    btn.click();
    await new Promise(r => setTimeout(r, 400));
    return "OK";
  })()`);
  check("项目页按钮打开反向代理", opened === "OK", opened);

  const tabInfo = await evalJs(`(() => {
    const tabs = [...document.querySelectorAll(".app-tab")];
    const t = tabs.find((x) => x.textContent.includes("反向代理"));
    return t ? { active: t.classList.contains("active"), title: t.querySelector(".app-tab-title")?.textContent } : null;
  })()`);
  check("标签栏出现并激活反向代理标签", !!tabInfo && tabInfo.active && /反向代理/.test(tabInfo.title || ""), JSON.stringify(tabInfo));

  const listInfo = await evalJs(`(() => {
    const page = document.querySelector('.page[data-kind="proxy"]');
    if (!page) return null;
    const rows = [...page.querySelectorAll(".px-listener")];
    const left = page.querySelector(".px-pane-left")?.getBoundingClientRect();
    const right = page.querySelector(".px-pane-right")?.getBoundingClientRect();
    return {
      visible: getComputedStyle(page).display !== "none",
      rows: rows.length,
      firstRow: rows[0]?.innerText.replace(/\\s+/g, " ").slice(0, 160) || "",
      hist: page.querySelectorAll(".px-hist-row").length,
      summary: page.querySelector(".px-count")?.textContent || "",
      split: !!left && !!right && right.left >= left.right && left.width > 300 && right.width > 250,
      widths: left && right ? [Math.round(left.width), Math.round(right.width)] : null,
    };
  })()`);
  check("列表页左右分栏渲染监听器与近期请求", listInfo?.visible && listInfo.rows >= 1 && listInfo.hist >= 1 && listInfo.split, JSON.stringify(listInfo));
  check("列表展示备注与规则信息", /本地 mock 服务代理/.test(listInfo?.firstRow || "") && /规则/.test(listInfo?.firstRow || ""), listInfo?.firstRow || "");

  // 拖动分隔条自由调宽（比例落 localStorage）
  const dragBefore = await evalJs(`(() => {
    const h = document.querySelector(".px-split-handle");
    const r = h.getBoundingClientRect();
    const x = r.left + r.width / 2, y = r.top + 60;
    h.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0 }));
    window.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, clientX: x + 140, clientY: y }));
    window.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, clientX: x + 140, clientY: y }));
    return { left: Math.round(document.querySelector(".px-pane-left").getBoundingClientRect().width), saved: localStorage.getItem("sp-proxy-split") };
  })()`);
  await sleep(150);
  const dragAfter = await evalJs(`Math.round(document.querySelector(".px-pane-left").getBoundingClientRect().width)`);
  check("拖动分隔条调整左右宽度并持久化", dragAfter > (listInfo?.widths?.[0] || 0) + 80 && !!dragBefore.saved, JSON.stringify({ before: listInfo?.widths?.[0], after: dragAfter, saved: dragBefore.saved }));
  await evalJs(`(() => { document.querySelector(".px-split-handle").dispatchEvent(new MouseEvent("dblclick", { bubbles: true })); return true; })()`);
  await sleep(150);
  const resetWidth = await evalJs(`Math.round(document.querySelector(".px-pane-left").getBoundingClientRect().width)`);
  check("双击分隔条恢复默认宽度", Math.abs(resetWidth - (listInfo?.widths?.[0] || 0)) <= 2, `${resetWidth} vs ${listInfo?.widths?.[0]}`);

  // 监听器搜索 / 筛选
  const searchRes = await evalJs(`(async () => {
    const setVal = (el, v) => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
      setter.call(el, v);
      el.dispatchEvent(new Event("input", { bubbles: true }));
    };
    const inp = document.querySelector(".px-pane-left .px-search input");
    setVal(inp, "不存在的关键词");
    await new Promise(r => setTimeout(r, 150));
    const zero = document.querySelectorAll(".px-listener").length;
    const hint = document.querySelector(".px-pane-left .ph-empty")?.textContent || "";
    setVal(inp, "30003");
    await new Promise(r => setTimeout(r, 150));
    const hit = document.querySelectorAll(".px-listener").length;
    setVal(inp, "192.168");
    await new Promise(r => setTimeout(r, 150));
    const byTarget = document.querySelectorAll(".px-listener").length;
    setVal(inp, "");
    await new Promise(r => setTimeout(r, 150));
    return { zero, hint, hit, byTarget, restored: document.querySelectorAll(".px-listener").length };
  })()`);
  check("监听器搜索（端口/兜底目标）与空态提示", searchRes.zero === 0 && /没有匹配/.test(searchRes.hint) && searchRes.hit === 1 && searchRes.byTarget === 1 && searchRes.restored === 1, JSON.stringify(searchRes));

  // 监听器状态筛选（下拉选「已停用」→ 0 条）
  await evalJs(`(() => { document.querySelector(".px-pane-left .px-filter").click(); return true; })()`);
  await sleep(250);
  const filterRes = await evalJs(`(async () => {
    const opt = [...document.querySelectorAll(".arco-select-option")].find((x) => x.textContent.trim() === "已停用");
    if (!opt) return { opt: false };
    opt.click();
    await new Promise(r => setTimeout(r, 200));
    const zero = document.querySelectorAll(".px-listener").length;
    document.querySelector(".px-pane-left .px-filter").click();
    await new Promise(r => setTimeout(r, 200));
    const all = [...document.querySelectorAll(".arco-select-option")].find((x) => x.textContent.trim() === "全部状态");
    all?.click();
    await new Promise(r => setTimeout(r, 200));
    return { opt: true, zero, restored: document.querySelectorAll(".px-listener").length };
  })()`);
  check("监听器状态筛选（已停用→0 / 恢复全部）", filterRes.opt && filterRes.zero === 0 && filterRes.restored === 1, JSON.stringify(filterRes));

  // 历史搜索 / 筛选
  const histRes = await evalJs(`(async () => {
    const setVal = (el, v) => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
      setter.call(el, v);
      el.dispatchEvent(new Event("input", { bubbles: true }));
    };
    const inp = document.querySelector(".px-pane-right .px-search input");
    setVal(inp, "login");
    await new Promise(r => setTimeout(r, 150));
    const one = document.querySelectorAll(".px-hist-row").length;
    setVal(inp, "ECONNREFUSED");
    await new Promise(r => setTimeout(r, 150));
    const errHit = document.querySelectorAll(".px-hist-row").length;
    setVal(inp, "");
    await new Promise(r => setTimeout(r, 150));
    return { one, errHit, restored: document.querySelectorAll(".px-hist-row").length };
  })()`);
  check("近期请求搜索（路径/错误信息）", histRes.one === 1 && histRes.errHit === 1 && histRes.restored === 2, JSON.stringify(histRes));
  await evalJs(`(() => { document.querySelector(".px-pane-right .px-filter").click(); return true; })()`);
  await sleep(250);
  const histFilterRes = await evalJs(`(async () => {
    const opt = [...document.querySelectorAll(".arco-select-option")].find((x) => x.textContent.trim() === "仅失败");
    if (!opt) return { opt: false };
    opt.click();
    await new Promise(r => setTimeout(r, 200));
    const one = document.querySelectorAll(".px-hist-row").length;
    document.querySelector(".px-pane-right .px-filter").click();
    await new Promise(r => setTimeout(r, 200));
    const all = [...document.querySelectorAll(".arco-select-option")].find((x) => x.textContent.trim() === "全部请求");
    all?.click();
    await new Promise(r => setTimeout(r, 200));
    return { opt: true, one, restored: document.querySelectorAll(".px-hist-row").length };
  })()`);
  check("近期请求筛选（仅失败→1 / 恢复全部→2）", histFilterRes.opt && histFilterRes.one === 1 && histFilterRes.restored === 2, JSON.stringify(histFilterRes));

  // 复制 → 编辑视图（端口清空、备注带副本）→ 取消（无改动不弹确认）
  await evalJs(`(() => {
    const btn = [...document.querySelectorAll('.page[data-kind="proxy"] .px-listener:first-child .arco-btn')].find((b) => b.textContent.trim() === "复制");
    btn.click();
    return true;
  })()`);
  await sleep(300);
  const copyInfo = await evalJs(`(() => {
    const page = document.querySelector('.page[data-kind="proxy"]');
    const inputs = [...page.querySelectorAll(".px-edit input")];
    const port = inputs[0]?.value ?? "";
    const remark = [...page.querySelectorAll(".px-section-last input")][0]?.value ?? "";
    return { edit: !!page.querySelector(".px-edit"), port, remark, title: page.querySelector(".px-head-sub")?.textContent.trim() };
  })()`);
  check("复制监听器进入新增编辑态（端口清空/备注副本）", copyInfo.edit && copyInfo.port === "" && /副本/.test(copyInfo.remark) && copyInfo.title === "新增监听器", JSON.stringify(copyInfo));

  // 直接保存：端口为空 → 客户端校验 toast，不落库
  await evalJs(`(() => { [...document.querySelectorAll('.page[data-kind="proxy"] .topbar .arco-btn')].find((b) => b.textContent.trim() === "保存").click(); return true; })()`);
  await sleep(300);
  const toastText = await evalJs(`(() => [...document.querySelectorAll(".arco-message")].map((x) => x.textContent.trim()).join(" | "))()`);
  check("空端口保存被校验拦截", /监听端口/.test(toastText), toastText);
  check("校验失败仍停留在编辑视图", await evalJs(`!!document.querySelector('.page[data-kind="proxy"] .px-edit')`), "");

  // 修改备注后取消 → 脏检查弹确认
  await evalJs(`(() => {
    const inp = [...document.querySelectorAll('.page[data-kind="proxy"] .px-section-last input')][0];
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    setter.call(inp, inp.value + " 改");
    inp.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  })()`);
  await sleep(150);
  await evalJs(`(() => { [...document.querySelectorAll('.page[data-kind="proxy"] .topbar .arco-btn')].find((b) => b.textContent.trim() === "取消").click(); return true; })()`);
  await sleep(300);
  const confirmText = await evalJs(`(() => document.querySelector(".arco-modal")?.innerText.replace(/\\s+/g, " ").slice(0, 80) || "")()`);
  check("有改动取消弹出确认", /未保存/.test(confirmText), confirmText);
  // 确认放弃
  await evalJs(`(() => {
    const modals = [...document.querySelectorAll(".arco-modal")].filter((m) => m.offsetParent !== null && m.innerText.includes("未保存"));
    const b = [...(modals[modals.length - 1]?.querySelectorAll(".arco-btn") || [])].find((x) => x.textContent.trim() === "确认");
    b?.click();
    return !!b;
  })()`);
  await sleep(400);
  check("确认放弃回到列表视图", await evalJs(`!document.querySelector('.page[data-kind="proxy"] .px-edit') && !!document.querySelector('.page[data-kind="proxy"] .px-list-split')`), "");

  // 编辑现有监听器：表单回填
  await evalJs(`(() => {
    const btn = [...document.querySelectorAll('.page[data-kind="proxy"] .px-listener:first-child .arco-btn')].find((b) => b.textContent.trim() === "编辑");
    btn.click();
    return true;
  })()`);
  await sleep(300);
  const editInfo = await evalJs(`(() => {
    const page = document.querySelector('.page[data-kind="proxy"]');
    const inputs = [...page.querySelectorAll(".px-edit input")];
    return { port: inputs[0]?.value, rules: page.querySelectorAll(".px-rule").length, title: page.querySelector(".px-head-sub")?.textContent.trim() };
  })()`);
  check("编辑现有监听器回填端口与规则", editInfo.port === "30003" && editInfo.rules === 3 && editInfo.title === "编辑监听器", JSON.stringify(editInfo));

  // 截图（列表视图）
  await evalJs(`(() => { [...document.querySelectorAll('.page[data-kind="proxy"] .topbar .arco-btn')].find((b) => b.textContent.trim() === "取消").click(); return true; })()`);
  await sleep(400);
  const shot = await send("Page.captureScreenshot", { format: "png" });
  if (shot.result?.data) writeFileSync(new URL("./proxy-tab-check.png", import.meta.url), Buffer.from(shot.result.data, "base64"));

  const fails = results.filter((r) => !r.ok).length;
  console.log(`\n${results.length - fails} passed, ${fails} failed`);
  process.exit(fails ? 1 : 0);
}

main().catch((e) => { console.error(e); process.exit(1); });
