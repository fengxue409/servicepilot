// 双主题现状截图：暗色 + 亮色
const PORT = process.argv[2] || "9226";
const OUT_DARK = process.argv[3] || "cur-dark.png";
const OUT_LIGHT = process.argv[4] || "cur-light.png";

async function waitPage() {
  const t0 = Date.now();
  while (Date.now() - t0 < 20000) {
    try {
      const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
      const page = list.find((t) => t.type === "page" && t.webSocketDebuggerUrl && /localhost|127\.0\.0\.1/.test(t.url));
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
send("Runtime.enable", {});
send("Page.enable", {});
await new Promise((r) => setTimeout(r, 8000));

async function shot(out, theme) {
  await send("Runtime.evaluate", { expression: `document.documentElement.dataset.theme='${theme}'; 'ok'` });
  await new Promise((r) => setTimeout(r, 900));
  const r = await send("Page.captureScreenshot", { format: "png" });
  if (r?.data) {
    const { writeFileSync } = await import("fs");
    writeFileSync(out, Buffer.from(r.data, "base64"));
    console.log("SAVED:", out);
  } else console.log("FAIL:", out);
}
await shot(OUT_DARK, "dark");
await shot(OUT_LIGHT, "light");
process.exit(0);
