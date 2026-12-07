/* 建议面板定位探针：node tests/suggest-pos-probe.mjs [cdpPort]
   检查：单实例、是否遮挡输入行、是否越出视口、滚动后是否跟随、小视口下是否错位 */
const PORT = process.argv[2] || "9229";

const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
const page = list.find((t) => t.type === "page" && ["127.0.0.1", "localhost"].includes(new URL(t.url).hostname));
if (!page) { console.log("NO_PAGE"); process.exit(1); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0; const res = new Map();
ws.onmessage = (e) => { const m = JSON.parse(e.data); if (res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); } };
await new Promise((r) => (ws.onopen = r));
const send = async (method, params = {}) => {
  const reply = await new Promise((r) => { res.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
  if (reply.error) throw new Error(`${method}: ${reply.error.message}`);
  return reply;
};
const ev = async (x) => {
  const p = await send("Runtime.evaluate", { expression: x, awaitPromise: true, returnByValue: true });
  if (p.result?.exceptionDetails) throw new Error(p.result.exceptionDetails.exception?.description || p.result.exceptionDetails.text);
  return p.result?.result?.value;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const MEASURE = `(() => {
  const ps = [...document.querySelectorAll('.term-suggest')];
  const line = document.querySelector('.term-input-line');
  const lr = line?.getBoundingClientRect();
  const out = document.querySelector('.term-out');
  return JSON.stringify({
    n: ps.length,
    panel: ps[0] ? (r => [Math.round(r.left), Math.round(r.top), Math.round(r.right), Math.round(r.bottom)])(ps[0].getBoundingClientRect()) : null,
    vis: ps[0] ? getComputedStyle(ps[0]).visibility : null,
    line: lr ? [Math.round(lr.left), Math.round(lr.top), Math.round(lr.right), Math.round(lr.bottom)] : null,
    vw: innerWidth, vh: innerHeight,
    scroll: out ? [out.scrollTop, out.scrollHeight, out.clientHeight] : null,
    out: out ? [out.getBoundingClientRect().top, out.getBoundingClientRect().top + out.clientHeight] : null,
  });
})()`;

const setInput = (v) => ev(`(() => { const i = document.querySelector('.term-ghost-input'); i.focus({preventScroll:true}); const s = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set; s.call(i, ${JSON.stringify(v)}); i.dispatchEvent(new Event('input',{bubbles:true})); return 1; })()`);

function judge(tag, m, side) {
  const o = JSON.parse(m);
  const issues = [];
  if (o.n !== 1 || o.vis !== "visible") issues.push(`面板不可见或实例数异常：${o.vis} / ${o.n}`);
  if (o.panel) {
    const [pl, pt, pr, pb] = o.panel;
    if (pl < 0 || pt < 0 || pr > o.vw + 0.5 || pb > o.vh + 0.5) issues.push(`越出视口 panel=${o.panel} vp=${o.vw}x${o.vh}`);
    if (o.line) {
      const [ll, lt, lrr, lb] = o.line;
      const overlapY = Math.min(pb, lb) - Math.max(pt, lt);
      const overlapX = Math.min(pr, lrr) - Math.max(pl, ll);
      if (overlapY > 1 && overlapX > 1) issues.push(`遮挡输入行 overlap=${overlapX.toFixed(0)}x${overlapY.toFixed(0)}`);
      // 期望：紧贴输入行（上方或下方），间距 2~8px
      const gap = pt >= lb ? pt - lb : lt - pb;
      if (gap < 2 || gap > 6) issues.push(`未紧贴输入行 gap=${gap.toFixed(0)}`);
      if ((side === "below" && pt < lb) || (side === "above" && pb > lt)) issues.push(`方向错误，应为 ${side}`);
      if (lt < o.out[0] - 1 || lb > o.out[1] + 1) issues.push("输入行被输出区裁剪");
    }
  } else issues.push("面板未渲染");
  console.log(`${issues.length ? "✗" : "✓"} ${tag}  ${o.n === 1 && o.panel ? "panel=" + o.panel + " line=" + o.line + " gap=" + (o.panel[1] >= o.line[3] ? o.panel[1] - o.line[3] : o.line[1] - o.panel[3]) : JSON.stringify(o)}`);
  if (issues.length) console.log("   → " + issues.join("; "));
  return issues.length === 0;
}

await send("Runtime.enable");
await send("Page.enable");
await send("Page.addScriptToEvaluateOnNewDocument", { source: `
  const handlers = new Map();
  Object.defineProperty(window, "__TAURI__", {
    configurable: true,
    set(tauri) {
      tauri.event.listen = async (name, handler) => {
        handlers.set(name, handler);
        return () => handlers.delete(name);
      };
      Object.defineProperty(window, "__TAURI__", { value: tauri, configurable: true, writable: true });
    },
  });
  window.emitTermEvent = (name, payload) => handlers.get(name)({ payload });
` });
await send("Page.navigate", { url: page.url });
await send("Emulation.setDeviceMetricsOverride", { width: 1014, height: 984, deviceScaleFactor: 1, mobile: false });
await sleep(6000);
// 新建终端
await ev(`(() => { const b = [...document.querySelectorAll('button')].find(x => (x.title || '').includes('新建终端标签页')); if (b) b.click(); return !!b; })()`);
await sleep(2200);
await setInput("np");
await sleep(900);

let ok = true;
ok = judge("A 下方空间充足时，面板紧贴输入行下方", await ev(MEASURE), "below") && ok;

// B 输出区滚动：输入行会随之移动，面板必须跟随
await ev(`(() => { const o = document.querySelector('.term-out'); o.scrollTop = Math.max(0, o.scrollHeight - o.clientHeight); return o.scrollTop; })()`);
await sleep(600);
ok = judge("B 输出滚到底", await ev(MEASURE)) && ok;

await ev(`(() => { const o = document.querySelector('.term-out'); o.scrollTop = 0; return 1; })()`);
await sleep(600);
ok = judge("C 输出滚到顶", await ev(MEASURE)) && ok;

// D 小视口：面板必须仍在视口内且不遮挡输入行
await send("Emulation.setDeviceMetricsOverride", { width: 620, height: 420, deviceScaleFactor: 1, mobile: false });
await sleep(900);
ok = judge("D 小视口 620x420", await ev(MEASURE)) && ok;

// E 极窄
await send("Emulation.setDeviceMetricsOverride", { width: 380, height: 300, deviceScaleFactor: 1, mobile: false });
await sleep(900);
ok = judge("E 极窄 380x300", await ev(MEASURE)) && ok;

// F 恢复大视口：位置应重新计算（不能残留小视口的坐标）
await send("Emulation.setDeviceMetricsOverride", { width: 1400, height: 900, deviceScaleFactor: 1, mobile: false });
await sleep(900);
ok = judge("F 恢复 1400x900", await ev(MEASURE)) && ok;

function check(tag, condition, detail) {
  console.log(`${condition ? "✓" : "✗"} ${tag}`, detail ?? "");
  ok = ok && condition;
}

const scrollToTop = () => ev("document.querySelector('.term-out').scrollTop = 0");
const distanceFromEnd = () => ev(`(() => {
  const out = document.querySelector('.term-out');
  return out.scrollHeight - out.clientHeight - out.scrollTop;
})()`);
const setRunning = (running) => ev(`window.__spTermRunning = ${running}; emitTermEvent('term://done', { sid: 1 }); 1`);
const toggleAutoscroll = () => ev(`(() => {
  const checkbox = [...document.querySelectorAll('.term-toolbar .arco-checkbox')]
    .find((el) => el.textContent.includes('自动滚动'));
  const input = checkbox.querySelector('input');
  input.click();
  return input.checked;
})()`);

await setInput("");
await setRunning(true);
await ev(`emitTermEvent('term://line', { sid: 1,
  lines: Array.from({ length: 60 }, (_, i) => ({ seq: i + 1, text: 'out-line-' + i, stream: 'out' }))
}); 1`);
await sleep(350);
const appended = await distanceFromEnd();
check("G1 流式输出渲染后自动贴底", appended <= 1 && await ev("document.querySelectorAll('.term-line').length") === 60, appended);

await scrollToTop();
await ev(`emitTermEvent('term://line', { sid: 1,
  lines: [{ seq: 61, text: 'replacement '.repeat(240), stream: 'out', cr: true }]
}); 1`);
await sleep(350);
const replaced = await distanceFromEnd();
check("G2 等长覆盖末行后重新渲染并贴底", replaced <= 1 &&
  await ev("document.querySelector('.term-line:last-of-type').textContent.startsWith('replacement')"), replaced);

await scrollToTop();
await setRunning(false);
await sleep(350);
const completed = await distanceFromEnd();
check("G3 命令结束并恢复输入行后自动贴底", completed <= 1 && await ev("!!document.querySelector('.term-input-line')"), completed);

check("G4 关闭自动滚动", !(await toggleAutoscroll()));
await scrollToTop();
await ev(`emitTermEvent('term://line', { sid: 1, lines: [{ seq: 62, text: 'another output', stream: 'out' }] }); 1`);
await sleep(350);
check("G5 关闭时，新输出保留手动滚动位置", await ev("document.querySelector('.term-out').scrollTop") === 0);

await setInput("zzzzzzzz");
await sleep(200);
check("G6 无建议的键入也会露出输入行", await ev(`(() => {
  const out = document.querySelector('.term-out');
  const line = document.querySelector('.term-input-line').getBoundingClientRect();
  return line.bottom <= out.getBoundingClientRect().top + out.clientHeight + 1 && !document.querySelector('.term-suggest');
})()`));
await scrollToTop();
await setInput("np");
await sleep(350);
ok = judge("G7 隐区键入后先滚回输入行，下方空间不足时贴在上方", await ev(MEASURE), "above") && ok;

await scrollToTop();
await sleep(200);
const history = JSON.parse(await ev(MEASURE));
check("G8 手动翻阅历史时，隐藏失去锚点的浮层", history.scroll[0] === 0 && history.vis === "hidden");

await send("Emulation.clearDeviceMetricsOverride");
console.log(ok ? "ALL_OK" : "HAS_ISSUE");
ws.close();
process.exitCode = ok ? 0 : 1;
