// 终端工具栏复选框（管理员 / 自动滚动）状态行为实测
// 用法: node tests/chk-cdp-test.mjs <cdp-port>
const port = process.argv[2] || "9231";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const list = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json());
const page = list.find((t) => t.type === "page" && t.url.includes("localhost"));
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

// 状态采样：两个复选框的视觉类/原生 checked/disabled + 会话实际 elevated
const sample = `
(() => {
  const labels = [...document.querySelectorAll(".term-toolbar .arco-checkbox")];
  const byText = (t) => labels.find((l) => (l.textContent || "").includes(t));
  const snap = (l) => {
    if (!l) return null;
    const inp = l.querySelector("input[type=checkbox]");
    return { vis: l.classList.contains("arco-checkbox-checked"), dom: !!inp?.checked, dis: !!inp?.disabled };
  };
  return JSON.stringify({
    elev: byText("管理员") ? snap(byText("管理员")) : null,
    auto: byText("自动滚动") ? snap(byText("自动滚动")) : null,
    info: (document.querySelector(".term-info")?.textContent || "").includes("管理员"),
    actual: !!globalThis.__spTermElevated,
  });
})()`;

let pass = 0, fail = 0;
const check = (name, cond, detail = "") => {
  if (cond) { pass++; console.log("PASS", name); }
  else { fail++; console.log("FAIL", name, detail); }
};
const S = async () => JSON.parse(await ev(sample));

// 打开终端标签
await ev(`document.querySelector('.sp-seg[title*="新建终端"]')?.click(); 1`);
await sleep(2000);

console.log("== 1. 初始化状态 ==");
let s = await S();
console.log(JSON.stringify(s));
check("I1: 初始自动滚动默认选中", s.auto?.vis === true && s.auto?.dom === true, JSON.stringify(s.auto));
check("I2: 初始管理员未选中", s.elev?.vis === false && s.elev?.dom === false, JSON.stringify(s.elev));

console.log("== 2. 勾选管理员 ==");
await ev(`(() => { const l=[...document.querySelectorAll(".term-toolbar .arco-checkbox")].find(x=>x.textContent.includes("管理员")); l.querySelector("input").click(); return 1; })()`);
await sleep(400); // 等 invoke + pollTerm 回流
s = await S();
console.log(JSON.stringify(s));
check("E1: 勾选后视觉选中", s.elev?.vis === true, JSON.stringify(s.elev));
check("E2: 勾选后与实际状态一致", s.elev?.vis === s.actual && s.actual === true, JSON.stringify({ vis: s.elev?.vis, actual: s.actual }));
check("E3: infoText 同步显示管理员", s.info === true, String(s.info));

console.log("== 3. 取消管理员 ==");
await ev(`(() => { const l=[...document.querySelectorAll(".term-toolbar .arco-checkbox")].find(x=>x.textContent.includes("管理员")); l.querySelector("input").click(); return 1; })()`);
await sleep(400);
s = await S();
console.log(JSON.stringify(s));
check("E4: 取消后视觉恢复", s.elev?.vis === false, JSON.stringify(s.elev));
check("E5: 取消后与实际状态一致", s.elev?.vis === s.actual && s.actual === false, JSON.stringify({ vis: s.elev?.vis, actual: s.actual }));
check("E6: infoText 不再显示管理员", s.info === false, String(s.info));

console.log("== 4. 自动滚动切换 ==");
await ev(`(() => { const l=[...document.querySelectorAll(".term-toolbar .arco-checkbox")].find(x=>x.textContent.includes("自动滚动")); l.querySelector("input").click(); return 1; })()`);
await sleep(300);
s = await S();
check("A1: 取消自动滚动→视觉未选中", s.auto?.vis === false && s.auto?.dom === false, JSON.stringify(s.auto));
await ev(`(() => { const l=[...document.querySelectorAll(".term-toolbar .arco-checkbox")].find(x=>x.textContent.includes("自动滚动")); l.querySelector("input").click(); return 1; })()`);
await sleep(300);
s = await S();
check("A2: 再次勾选→视觉选中", s.auto?.vis === true && s.auto?.dom === true, JSON.stringify(s.auto));

console.log("== 5. 多轮渲染（poll 替换 sessions）后状态不丢失 ==");
await sleep(2500); // 至少 2 轮 1s poll，sessions 数组整体替换
s = await S();
console.log(JSON.stringify(s));
check("R1: 管理员状态在重渲染后保持", s.elev?.vis === false && s.elev?.dom === false, JSON.stringify(s.elev));
check("R2: 自动滚动状态在重渲染后保持", s.auto?.vis === true && s.auto?.dom === true, JSON.stringify(s.auto));

console.log("== 6. 执行中禁用 → 结束后恢复且状态不反向 ==");
await ev(`globalThis.__spTermRunning = true; 1`);
await sleep(1400);
s = await S();
console.log(JSON.stringify(s));
check("D1: 执行中管理员禁用", s.elev?.dis === true, JSON.stringify(s.elev));
check("D2: 执行中自动滚动仍可用且保持选中", s.auto?.dis === false && s.auto?.vis === true, JSON.stringify(s.auto));
await ev(`globalThis.__spTermRunning = false; 1`);
await sleep(1400);
s = await S();
check("D3: 结束后管理员恢复可用且未选中", s.elev?.dis === false && s.elev?.vis === false, JSON.stringify(s.elev));

console.log("== 7. 真实 IPC 时序（延迟 200ms）：乐观更新 ==");
await ev(`globalThis.__spMockIpcDelay = 200; globalThis.__spTermElevated = false; 1`);
await sleep(1400); // 等一轮 poll 带回 false 基线
s = await S();
const clickElev = `(() => { const l=[...document.querySelectorAll(".term-toolbar .arco-checkbox")].find(x=>x.textContent.includes("管理员")); l.querySelector("input").click(); return 1; })()`;
// 勾选：点击后立刻采样（IPC 仍在途）→ 视觉必须已选中（无回弹窗口）
check("L0: 延迟基线为未选中", s.elev?.vis === false && s.actual === false, JSON.stringify({ vis: s.elev?.vis, actual: s.actual }));
await ev(clickElev);
await sleep(60);
const mid = JSON.parse(await ev(sample));
await sleep(500);
s = await S();
console.log("mid-flight:", JSON.stringify(mid.elev), "confirmed:", JSON.stringify(s.elev));
check("L1: IPC 在途时视觉已立即选中（无回弹）", mid.elev?.vis === true && mid.elev?.dom === true, JSON.stringify(mid.elev));
check("L2: 确认后视觉与实际一致", s.elev?.vis === true && s.actual === true, JSON.stringify({ vis: s.elev?.vis, actual: s.actual }));

// 回到未选中基线，再快速双击（勾→取消）：最终状态必须与最后一次点击意图一致
await ev(`globalThis.__spTermElevated = false; 1`);
await sleep(1400);
await ev(clickElev); // 勾 → 期望 true
await sleep(60);
await ev(clickElev); // 取消 → 期望 false
await sleep(700);
s = await S();
console.log("double-click:", JSON.stringify({ vis: s.elev?.vis, actual: s.actual }));
check("L3: 快速双击后状态与最后一次点击一致（不反向）", s.elev?.vis === false && s.actual === false, JSON.stringify({ vis: s.elev?.vis, actual: s.actual }));

// 失败回退：从未选中基线点击，后端拒绝时视觉应回退到未选中
await ev(`globalThis.__spFailElevated = true; 1`);
await ev(clickElev);
await sleep(60);
const midFail = JSON.parse(await ev(sample));
await sleep(500);
s = await S();
console.log("fail mid:", JSON.stringify(midFail.elev), "fail end:", JSON.stringify(s.elev));
check("L5: 失败前乐观显示勾选", midFail.elev?.vis === true, JSON.stringify(midFail.elev));
check("L4: 失败后视觉回退到真实值", s.elev?.vis === false && s.elev?.dom === false && s.actual === false, JSON.stringify({ vis: s.elev?.vis, actual: s.actual }));
await ev(`globalThis.__spFailElevated = false; globalThis.__spMockIpcDelay = 0; 1`);
await sleep(300);

console.log(`\n结果: ${pass} 通过 / ${fail} 失败`);
process.exit(fail ? 1 : 0);
