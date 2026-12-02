// CDP 页面截图 + 顺带抓一次 console
const PORT = process.argv[2] || "9226";
const OUT = process.argv[3] || "shot.png";
const WAIT = Number(process.argv[4] || 5000);

async function waitPage() {
  const t0 = Date.now();
  while (Date.now() - t0 < 20000) {
    try {
      const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
      const page = list.find((t) => t.type === "page" && t.webSocketDebuggerUrl && t.url !== "about:blank");
      if (page) return page;
    } catch { /* 未就绪 */ }
    await new Promise((r) => setTimeout(r, 400));
  }
  return null;
}

const page = await waitPage();
if (!page) { console.log("NO_PAGE"); process.exit(1); }
console.log("TARGET:", page.url);
const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0;
const pending = new Map();
const send = (method, params = {}) =>
  new Promise((res) => { pending.set(++id, res); ws.send(JSON.stringify({ id, method, params })); });

const errs = [];
ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  if (m.error) console.log("CDP_ERROR:", JSON.stringify(m.error));
  if (pending.has(m.id)) { pending.get(m.id)(m.result); pending.delete(m.id); }
  else if (m.method === "Runtime.consoleAPICalled" && ["error", "warning"].includes(m.params.type)) {
    errs.push(`[${m.params.type}] ` + (m.params.args || []).map((a) => a.value ?? a.description ?? "").join(" "));
  } else if (m.method === "Runtime.exceptionThrown") {
    errs.push("[EXCEPTION] " + (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text));
  }
};
await new Promise((r) => (ws.onopen = r));
ws.send(JSON.stringify({ id: ++id, method: "Runtime.enable", params: {} }));
ws.send(JSON.stringify({ id: ++id, method: "Page.enable", params: {} }));

await new Promise((r) => setTimeout(r, WAIT));
// 强制窗口重渲染：最小化→还原，再请求一帧
const { windowId } = await send("Browser.getWindowForTarget");
await send("Browser.setWindowBounds", { windowId, bounds: { windowState: "minimized" } });
await new Promise((r) => setTimeout(r, 400));
await send("Browser.setWindowBounds", { windowId, bounds: { windowState: "normal" } });
await new Promise((r) => setTimeout(r, 800));
send("Page.captureScreenshot", { format: "png" }).then(async (r) => {
  if (r?.data) {
    const { writeFileSync } = await import("fs");
    writeFileSync(OUT, Buffer.from(r.data, "base64"));
    console.log("SCREENSHOT_SAVED:", OUT);
  } else console.log("SHOT_AGAIN_FAIL");
});
await new Promise((r) => setTimeout(r, 1500));
for (const e of errs) console.log(e.slice(0, 600));
// 页面结构快照：关键节点是否存在
const probe = await send("Runtime.evaluate", {
  expression: `JSON.stringify({
    tabs: document.querySelectorAll('.app-tab').length,
    tabbarH: document.querySelector('.sp-tabbar')?.offsetHeight ?? -1,
    pages: document.querySelectorAll('.page').length,
    projectHome: !!document.querySelector('.project-home'),
    phTitle: document.querySelector('.ph-title')?.textContent ?? null,
    mainEmpty: !!document.querySelector('.main-empty'),
    pageHostH: document.querySelector('.sp-page-host')?.offsetHeight ?? -1,
    projHeadCount: document.querySelectorAll('.proj-head').length,
  })`,
  returnByValue: true,
});
console.log("PROBE:", probe.result?.value);
process.exit(0);
