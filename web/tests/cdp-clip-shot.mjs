// 对指定 URL 按选择器元素裁切截图（1:1）
const PORT = process.argv[2];
const URL_ = process.argv[3];
const SEL = process.argv[4];
const OUT = process.argv[5];
const WAIT = Number(process.argv[6] || 7000);

const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
const page = list.find((t) => t.type === "page" && t.webSocketDebuggerUrl);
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
await send("Emulation.setDeviceMetricsOverride", { width: 1560, height: 1000, deviceScaleFactor: 1, mobile: false });
await send("Page.enable", {});
await send("Page.navigate", { url: URL_ });
await new Promise((r) => setTimeout(r, WAIT));
const evalRes = await send("Runtime.evaluate", {
  expression: `(() => { const el = document.querySelectorAll('${SEL}')[${process.argv[7] || 0}]; const r = el.getBoundingClientRect(); return JSON.stringify({x: r.x + scrollX, y: r.y + scrollY, w: r.width, h: r.height}); })()`,
  returnByValue: true,
});
const rect = JSON.parse(evalRes.result.value);
const shot = await send("Page.captureScreenshot", {
  format: "png",
  captureBeyondViewport: true,
  clip: { x: rect.x, y: rect.y, width: rect.w, height: rect.h, scale: 1 },
});
const { writeFileSync } = await import("fs");
writeFileSync(OUT, Buffer.from(shot.data, "base64"));
console.log("SAVED:", OUT, JSON.stringify(rect));
process.exit(0);
