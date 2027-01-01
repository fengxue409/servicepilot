// VS Code 快捷打开按钮 实测（mock 预览）
// 前置：vite dev 已启动（mock-tauri 生效），headless Chrome 已带 --remote-debugging-port 打开 about:blank
// 用法: node tests/vscode-button-cdp-test.mjs <cdp-port>
const port = process.argv[2] || "9231";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const list = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json());
const page = list.find((t) => t.type === "page");
if (!page) { console.error("NO_PAGE"); process.exit(1); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0; const res = new Map();
ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  if (m.id && res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); }
};
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
const send = (method, params = {}) => new Promise((r) => { res.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
const ev = async (e) => {
  const p = await send("Runtime.evaluate", { expression: e, awaitPromise: true, returnByValue: true });
  if (p.result?.exceptionDetails) console.log("EXC", p.result.exceptionDetails.exception?.description?.slice(0, 300));
  return p.result?.result?.value;
};

let pass = 0, fail = 0;
const check = (name, cond, detail = "") => {
  if (cond) { pass++; console.log("PASS", name); }
  else { fail++; console.log("FAIL", name, typeof detail === "string" ? detail : JSON.stringify(detail)); }
};

await send("Page.enable");
await send("Runtime.enable");
await send("Page.navigate", { url: "http://localhost:5173/" });

// 等首页项目页挂载完成
for (let i = 0; i < 40; i++) {
  await sleep(250);
  if (await ev(`!!document.querySelector(".ph-head") && !!document.querySelector(".proj-head")`)) break;
}

// 包装 invoke 记录 open_vscode 调用（ipc.js 每次动态读取 window.__TAURI__）
await ev(`(() => {
  window.__spVscodeCalls = [];
  const core = window.__TAURI__.core;
  const orig = core.invoke.bind(core);
  core.invoke = (cmd, args) => {
    if (cmd === "open_vscode") { window.__spVscodeCalls.push(args && args.dir); return Promise.resolve(null); }
    return orig(cmd, args);
  };
})()`);
const calls = () => ev(`window.__spVscodeCalls.slice()`);

// ---- 1. 项目首页页头按钮 ----
const headBtn = await ev(`(() => {
  const b = [...document.querySelectorAll(".ph-head button")].find((x) => x.textContent.includes("VSCode"));
  return b ? { disabled: b.disabled, title: b.title } : null;
})()`);
check("项目页头存在 VSCode 按钮", !!headBtn, headBtn);
check("有工作空间时按钮可用", headBtn && !headBtn.disabled, headBtn);
await ev(`[...document.querySelectorAll(".ph-head button")].find((x) => x.textContent.includes("VSCode")).click()`);
await sleep(150);
check("页头点击传项目工作空间", (await calls()).at(-1) === "F:\\works\\demo\\rust-client", await calls());

// ---- 2. 侧栏项目行快捷图标 ----
const sideBtn = await ev(`(() => {
  const b = document.querySelector(".proj-head .p-btn[title*='VS Code']");
  return b ? { disabled: b.disabled, title: b.title } : null;
})()`);
check("侧栏项目行存在 VSCode 快捷图标", !!sideBtn && !sideBtn.disabled, sideBtn);
const before = (await calls()).length;
await ev(`document.querySelector(".proj-head .p-btn[title*='VS Code']").click()`);
await sleep(150);
check("侧栏图标点击传项目工作空间", (await calls()).length === before + 1 && (await calls()).at(-1) === "F:\\works\\demo\\rust-client", await calls());

// ---- 3. 项目右键菜单 ----
await ev(`(() => {
  const el = document.querySelector(".proj-head");
  const r = el.getBoundingClientRect();
  el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: r.left + 10, clientY: r.top + 10 }));
})()`);
await sleep(150);
const menu = await ev(`(() => {
  const items = [...document.querySelectorAll("#sp-ctx-menu .sp-ctx-item")];
  const it = items.find((x) => x.textContent.includes("在 VS Code 中打开"));
  return it ? { text: it.textContent.trim(), disabled: it.classList.contains("disabled") } : null;
})()`);
check("项目右键菜单含「在 VS Code 中打开」", !!menu && !menu.disabled, menu);
const before2 = (await calls()).length;
await ev(`(() => {
  const it = [...document.querySelectorAll("#sp-ctx-menu .sp-ctx-item")].find((x) => x.textContent.includes("在 VS Code 中打开"));
  it.click();
})()`);
await sleep(150);
check("右键菜单点击传项目工作空间", (await calls()).length === before2 + 1 && (await calls()).at(-1) === "F:\\works\\demo\\rust-client", await calls());

// ---- 4. 服务页顶栏按钮（服务未配工作目录 → 回退项目工作空间）----
await ev(`document.querySelector(".svc-row").click()`);
await sleep(400);
const svcBtn = await ev(`(() => {
  const b = [...document.querySelectorAll(".page[data-kind='service'] .sel-head button")].find((x) => x.textContent.includes("VSCode"));
  return b ? { disabled: b.disabled, title: b.title } : null;
})()`);
check("服务页顶栏存在 VSCode 按钮", !!svcBtn && !svcBtn.disabled, svcBtn);
const before3 = (await calls()).length;
await ev(`[...document.querySelectorAll(".page[data-kind='service'] .sel-head button")].find((x) => x.textContent.includes("VSCode")).click()`);
await sleep(150);
check("服务页点击传服务/项目工作空间", (await calls()).length === before3 + 1 && (await calls()).at(-1) === "F:\\works\\demo\\rust-client", await calls());

// ---- 5. 未绑定工作空间的项目：按钮禁用 ----
await ev(`(() => {
  const h = [...document.querySelectorAll(".proj-head")].find((x) => x.textContent.includes("头条V站"));
  if (h) h.click();
})()`);
await sleep(400);
const unbound = await ev(`(() => {
  // 多个项目标签页同时挂载（v-show 切换），只取当前可见的那一页
  const visPage = [...document.querySelectorAll(".page[data-kind='project']")].find((p) => p.offsetParent !== null);
  const b = visPage ? [...visPage.querySelectorAll(".ph-head button")].find((x) => x.textContent.includes("VSCode")) : null;
  const h = [...document.querySelectorAll(".proj-head")].find((x) => x.textContent.includes("头条V站"));
  const sb = h ? [...h.querySelectorAll(".p-btn")].find((x) => x.title.includes("VS Code") || x.title.includes("未绑定")) : null;
  return { headDisabled: b ? b.disabled : null, sideDisabled: sb ? sb.disabled : null, headTitle: b?.title };
})()`);
check("未绑定工作空间：页头按钮禁用", unbound.headDisabled === true, unbound);
check("未绑定工作空间：侧栏图标禁用", unbound.sideDisabled === true, unbound);

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
