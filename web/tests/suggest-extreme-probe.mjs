/* 极端场景探针：输出很长 → 输入行贴近视口底部；面板项多 → 面板很高。
   验证：不遮挡输入行、不越出视口、不同尺寸下稳定。 */
const PORT = process.argv[2] || "9229";
const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
const page = list.find((t) => t.type === "page" && t.url.includes("5173"));
if (!page) { console.log("NO_PAGE"); process.exit(1); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0; const res = new Map();
ws.onmessage = (e) => { const m = JSON.parse(e.data); if (res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); } };
await new Promise((r) => (ws.onopen = r));
const send = (method, params = {}) => new Promise((r) => { res.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
const ev = async (x) => {
  const p = await send("Runtime.evaluate", { expression: x, awaitPromise: true, returnByValue: true });
  if (p.result?.exceptionDetails) throw new Error("EVAL_FAIL " + JSON.stringify(p.result.exceptionDetails).slice(0, 300));
  return p.result?.result?.value;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const MEASURE = `(() => {
  const ps = [...document.querySelectorAll('.term-suggest')];
  const line = document.querySelector('.term-input-line');
  const lr = line?.getBoundingClientRect();
  return JSON.stringify({
    n: ps.length,
    panel: ps[0] ? (r => [Math.round(r.left), Math.round(r.top), Math.round(r.right), Math.round(r.bottom), Math.round(r.height)])(ps[0].getBoundingClientRect()) : null,
    line: lr ? [Math.round(lr.left), Math.round(lr.top), Math.round(lr.right), Math.round(lr.bottom)] : null,
    vw: innerWidth, vh: innerHeight,
  });
})()`;
function judge(tag, m) {
  const o = JSON.parse(m); const issues = [];
  if (o.n !== 1) issues.push(`实例数=${o.n}`);
  if (!o.panel) { console.log(`✗ ${tag} 面板未渲染 ${JSON.stringify(o)}`); return false; }
  const [pl, pt, pr, pb] = o.panel;
  if (pl < 0 || pt < 0 || pr > o.vw + 0.5 || pb > o.vh + 0.5) issues.push(`越界 panel=[${pl},${pt},${pr},${pb}] vp=${o.vw}x${o.vh}`);
  if (o.line) {
    const [ll, lt, lrr, lb] = o.line;
    const oy = Math.min(pb, lb) - Math.max(pt, lt), ox = Math.min(pr, lrr) - Math.max(pl, ll);
    if (oy > 1 && ox > 1) issues.push(`遮挡输入行 ${ox.toFixed(0)}x${oy.toFixed(0)}`);
  }
  console.log(`${issues.length ? "✗" : "✓"} ${tag} panel=[${pl},${pt},${pr},${pb}] h=${o.panel[4]} line=${o.line} vp=${o.vw}x${o.vh}`);
  if (issues.length) console.log("   → " + issues.join("; "));
  return issues.length === 0;
}

await send("Runtime.enable");
await send("Page.enable");
const lines = [];
for (let i = 0; i < 60; i++) lines.push("Ethernet adapter Local Area Connection " + i + ":");
await send("Page.addScriptToEvaluateOnNewDocument", {
  source: `globalThis.__spTermLines = ${JSON.stringify(lines)}; globalThis.__spLastCmd = "ipconfig";`,
});
await send("Emulation.setDeviceMetricsOverride", { width: 1014, height: 700, deviceScaleFactor: 1, mobile: false });
await send("Page.navigate", { url: "http://localhost:5173/" });
await sleep(8000);
await ev(`(() => { const b = [...document.querySelectorAll('button')].find(x => (x.title || '').includes('新建终端标签页')); if (b) b.click(); return !!b; })()`);
await sleep(2500);
// 滚到底：输入行贴近视口底部
await ev(`(() => { const o = document.querySelector('.term-out'); o.scrollTop = o.scrollHeight; return [o.scrollTop, o.scrollHeight, o.clientHeight]; })()`);
await sleep(500);
const setInput = (v) => ev(`(() => { const i = document.querySelector('.term-ghost-input'); i.focus({preventScroll:true}); const s = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set; s.call(i, ${JSON.stringify(v)}); i.dispatchEvent(new Event('input',{bubbles:true})); return 1; })()`);
await setInput("c");
await sleep(900);
let ok = judge("G 长输出+贴底+多候选", await ev(MEASURE));
await send("Emulation.setDeviceMetricsOverride", { width: 700, height: 420, deviceScaleFactor: 1, mobile: false });
await sleep(900);
ok = judge("H 700x420 贴底", await ev(MEASURE)) && ok;
await send("Emulation.setDeviceMetricsOverride", { width: 520, height: 340, deviceScaleFactor: 1, mobile: false });
await sleep(900);
// 把输入行摆到可视区中部：上下空间都不足，面板必须限高+内部滚动，且不能压住输入行
await ev(`(() => {
  const o = document.querySelector('.term-out'); const l = document.querySelector('.term-input-line');
  for (let k = 0; k < 4; k++) { const t = l.getBoundingClientRect().top; o.scrollTop += (t - innerHeight * 0.45); }
  return o.scrollTop;
})()`);
await sleep(700);
const capped = await ev(`(() => {
  const p = document.querySelector('.term-suggest');
  return p ? JSON.stringify({ mh: getComputedStyle(p).maxHeight, ch: p.clientHeight, sh: p.scrollHeight }) : "null";
})()`);
console.log("  限高情况:", capped);
ok = judge("K 520x340 输入行居中（两侧都不够）", await ev(MEASURE)) && ok;
ok = judge("I 520x340 贴底", await ev(MEASURE)) && ok;
// 打开状态下滑动输出（输入行随内容移动）
await ev(`(() => { const o = document.querySelector('.term-out'); o.scrollTop = o.scrollHeight - 120; return o.scrollTop; })()`);
await sleep(600);
ok = judge("J 打开状态滚动输出", await ev(MEASURE)) && ok;
await send("Emulation.clearDeviceMetricsOverride");
console.log(ok ? "ALL_OK" : "HAS_ISSUE");
process.exit(0);
