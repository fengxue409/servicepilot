// 打开指定 URL 截图
const PORT = process.argv[2] || "9226";
const URL_ = process.argv[3];
const OUT = process.argv[4];
const WAIT = Number(process.argv[5] || 6000);
async function waitPage() {
  const t0 = Date.now();
  while (Date.now() - t0 < 15000) {
    try {
      const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
      const page = list.find((t) => t.type === "page" && t.webSocketDebuggerUrl);
      if (page) return page;
    } catch {}
    await new Promise((r) => setTimeout(r, 400));
  }
  return null;
}
const page = await waitPage();
if (!page) { console.log("NO_PAGE"); process.exit(1); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0;
const pending = new Map();
const send = (method, params = {}) =>
  new Promise((res) => { pending.set(++id, res); ws.send(JSON.stringify({ id, method, params })); });
ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  if (pending.has(m.id)) { pending.get(m.id)(m.result); pending.delete(m.id); }
};
await new Promise((r) => (ws.onopen = r));
send("Page.enable", {});
await send("Page.navigate", { url: URL_ });
await new Promise((r) => setTimeout(r, WAIT));
const r = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: true });
if (r?.data) {
  const { writeFileSync } = await import("fs");
  writeFileSync(OUT, Buffer.from(r.data, "base64"));
  console.log("SAVED:", OUT);
} else console.log("FAIL");
process.exit(0);
