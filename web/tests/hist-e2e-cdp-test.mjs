// 端到端验证：正常执行成功的命令（ipconfig）被收录进常用命令历史
const port = process.argv[2] || "9232";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const list = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json());
const page = list.find((t) => t.type === "page" && t.url.includes("localhost"));
if (!page) { console.error("NO_PAGE"); process.exit(1); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0; const res = new Map();
ws.onmessage = (ev) => { const m = JSON.parse(ev.data); if (m.id && res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); } };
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
  else { fail++; console.log("FAIL", name, detail); }
};

// 准备：清空持久化历史并 reload，保证干净起点
await send("Page.enable");
await ev(`localStorage.removeItem("sp_term_cmdhist_v1"); localStorage.setItem("sp_term_cmdhist_v1", "[]"); 1`);
await send("Page.reload", { ignoreCache: false });
let mounted = false;
for (let i = 0; i < 12 && !mounted; i++) {
  await sleep(500);
  mounted = await ev(`!!document.querySelector('.sp-seg[title*="新建终端"]')`);
}
if (!mounted) { console.log("PREP_FAIL"); process.exit(1); }

// 打开终端标签
let clicked = false;
for (let i = 0; i < 12 && !clicked; i++) {
  clicked = (await ev(`(() => { const b = document.querySelector('.sp-seg[title*="新建终端"]'); if (!b) return false; b.click(); return true; })()`)) === true;
  if (!clicked) await sleep(500);
}
if (!clicked) { console.log("PREP_FAIL"); process.exit(1); }
await sleep(1800);

// H1: 干净起点 —— 历史中无 ipconfig
let hist = JSON.parse(await ev(`localStorage.getItem("sp_term_cmdhist_v1") || "[]"`));
check("H1: 初始历史无 ipconfig", !hist.some(([c]) => c === "ipconfig"), JSON.stringify(hist.map(([c]) => c)));

// H2: 提交 ipconfig → 模拟执行成功迁移 → 应被收录
await ev(`(async () => {
  const inp = document.querySelector(".term-ghost-input");
  inp.focus();
  inp.value = "ipconfig";
  inp.dispatchEvent(new Event("input", { bubbles: true }));
  await new Promise(r => setTimeout(r, 100));
})()`);
await ev(`(() => { const inp = document.querySelector(".term-ghost-input"); inp.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); return 1; })()`);
await sleep(300);
await ev(`globalThis.__spTermRunning = true; 1`);   // 一轮 poll：进入 running
await sleep(1300);
await ev(`globalThis.__spTermRunning = false; 1`);  // 下轮 poll：结束且 last.success → recordCmd
await sleep(1400);

hist = JSON.parse(await ev(`localStorage.getItem("sp_term_cmdhist_v1") || "[]"`));
const entry = hist.find(([c]) => c === "ipconfig");
check("H2: ipconfig 执行成功后被收录", !!entry, JSON.stringify(hist.map(([c]) => c)));

// H3: 输入 ip 时建议面板「常用命令」分组含 ipconfig
await ev(`(async () => {
  const inp = document.querySelector(".term-ghost-input");
  inp.focus();
  inp.value = "ip";
  inp.dispatchEvent(new Event("input", { bubbles: true }));
  await new Promise(r => setTimeout(r, 500));
})()`);
const sg = await ev(`(() => {
  const open = !!document.querySelector(".term-suggest.open");
  const groups = [...document.querySelectorAll(".term-suggest .sg-group")].map(e => e.textContent.trim());
  const items = [...document.querySelectorAll(".term-suggest-item .sg-cmd")].map(e => e.textContent.trim());
  return { open, groups, items };
})()`);
console.log("suggest:", JSON.stringify(sg));
check("H3: 建议面板出现 ipconfig（常用命令）", sg.open && (sg.items || []).some((t) => t.startsWith("ipconfig")), JSON.stringify(sg));
check("H4: 面板含「常用命令」分组", (sg.groups || []).includes("常用命令"), JSON.stringify(sg.groups));

// H5: 复合/危险命令即使成功也不收录（黑名单仍在）
await ev(`(async () => {
  const inp = document.querySelector(".term-ghost-input");
  inp.focus();
  inp.value = "echo hi && Format-Volume C";
  inp.dispatchEvent(new Event("input", { bubbles: true }));
  await new Promise(r => setTimeout(r, 100));
  inp.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
})()`);
await sleep(300);
await ev(`globalThis.__spTermRunning = true; 1`);
await sleep(1300);
await ev(`globalThis.__spTermRunning = false; 1`);
await sleep(1400);
hist = JSON.parse(await ev(`localStorage.getItem("sp_term_cmdhist_v1") || "[]"`));
check("H5: 复合危险命令不收录", !hist.some(([c]) => c.includes("Format-Volume")), JSON.stringify(hist.map(([c]) => c)));

console.log(`\n结果: ${pass} 通过 / ${fail} 失败`);
process.exit(fail ? 1 : 0);
