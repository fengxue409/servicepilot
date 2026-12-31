// 项目页 VCS 自动刷新 + 待提交变更视图模式记忆 实测
// 前置：vite dev 已启动（mock-tauri 生效），headless Chrome 已带 --remote-debugging-port 打开 about:blank
// 用法: node tests/vcs-auto-refresh-cdp-test.mjs <cdp-port>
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
  else { fail++; console.log("FAIL", name, detail); }
};

await send("Page.enable");
await send("Runtime.enable");
await send("Page.navigate", { url: "http://localhost:5173/" });

// 等首页项目页挂载完成
for (let i = 0; i < 40; i++) {
  await sleep(250);
  if (await ev(`!!document.querySelector(".ph-commits .commit") && !!document.querySelector(".ph-changes .commit-file")`)) break;
}

// 包装 invoke 统计 VCS 拉取次数（ipc.js 每次动态读取 window.__TAURI__.core.invoke）
await ev(`(() => {
  window.__spCalls = { log: 0, status: 0 };
  const orig = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = (cmd, args) => {
    if (cmd === "vcs_log") window.__spCalls.log++;
    if (cmd === "vcs_status") window.__spCalls.status++;
    return orig(cmd, args);
  };
  return 1;
})()`);

const calls = () => ev(`window.__spCalls`);
const rowCount = () => ev(`document.querySelectorAll(".ph-changes .commit-file").length`);
const selText = () => ev(`document.querySelector(".ph-changes")?.closest(".ph-card")?.querySelector(".ph-card-head")?.innerText || ""`);

// 1) 自动刷新：一个周期内应重新拉取提交历史与待提交变更
const c0 = await calls();
await sleep(6200);
const c1 = await calls();
console.log("CALLS", JSON.stringify({ c0, c1 }));
check("A1: 提交历史自动刷新", c1.log > c0.log, JSON.stringify({ c0, c1 }));
check("A2: 待提交变更自动刷新", c1.status > c0.status, JSON.stringify({ c0, c1 }));

// 2) 外部新提交 / 新变更自动出现在界面；已勾选文件保留、消失的文件勾选被清理
await ev(`(() => {
  window.__spVcsLog = () => [{
    revision: "newc0mmit1234", author: "自动刷新", date: "2026-12-31T15:20:00+08:00",
    message: "feat: 自动刷新检测到的新提交", files: [],
  }];
  window.__spVcsStatus = () => [
    { action: "M", path: "src/app.js" },
    { action: "A", path: "docs/new.md" },
  ];
  return 1;
})()`);
await sleep(6200);
const commitText = await ev(`document.querySelector(".ph-commits .commit-msg")?.textContent || ""`);
const paths1 = await ev(`[...document.querySelectorAll(".ph-changes .chg-path")].map((e) => e.textContent.trim())`);
console.log("DATA", JSON.stringify({ commitText, paths1 }));
check("B1: 新增提交自动出现", commitText.includes("自动刷新检测到的新提交"), commitText);
check("B2: 变更列表自动更新", JSON.stringify(paths1) === JSON.stringify(["src/app.js", "docs/new.md"]), JSON.stringify(paths1));

// 勾选第一项
await ev(`document.querySelector(".ph-changes .commit-file .ph-chk")?.click(); 1`);
await sleep(300);
check("C1: 勾选后显示已选 1", (await selText()).includes("已选 1"), await selText());
// 等待自动刷新不动勾选
await sleep(6200);
const checked = await ev(`document.querySelector(".ph-changes .commit-file .ph-chk")?.checked`);
check("C2: 自动刷新保留勾选状态", checked === true, String(checked));
// 该文件提交后从待提交列表消失 → 勾选清理
await ev(`(() => { window.__spVcsStatus = () => [{ action: "A", path: "docs/new.md" }]; return 1; })()`);
await sleep(6200);
const paths2 = await ev(`[...document.querySelectorAll(".ph-changes .chg-path")].map((e) => e.textContent.trim())`);
const sel2 = await selText();
console.log("PRUNE", JSON.stringify({ paths2, sel2 }));
check("C3: 已提交文件自动移出列表", JSON.stringify(paths2) === JSON.stringify(["docs/new.md"]), JSON.stringify(paths2));
check("C4: 消失文件的勾选被清理", !sel2.includes("已选 1"), sel2);

// 3) 视图形状记忆：切到树形 → 刷新页面仍为树形
const viewBtn = `[...document.querySelectorAll(".ph-card-head button")].find((b) => b.textContent.trim() === "树形" || b.textContent.trim() === "列表")`;
await ev(`(() => { const b = ${viewBtn}; b?.click(); return b?.textContent; })()`);
await sleep(300);
const afterToggle = await ev(`(() => ({
  btn: ${viewBtn}?.textContent.trim(),
  saved: localStorage.getItem("sp-chg-view"),
  dirs: document.querySelectorAll(".ph-changes .chg-dir").length,
}))()`);
console.log("TOGGLE", JSON.stringify(afterToggle));
check("D1: 切到树形后出现目录行", afterToggle.dirs > 0 && afterToggle.btn === "列表", JSON.stringify(afterToggle));
check("D2: 模式写入本地存储", afterToggle.saved === "tree", afterToggle.saved);

await send("Page.reload", { ignoreCache: true });
for (let i = 0; i < 40; i++) {
  await sleep(250);
  if (await ev(`!!document.querySelector(".ph-changes .commit-file")`)) break;
}
const afterReload = await ev(`(() => ({
  btn: ${viewBtn}?.textContent.trim(),
  dirs: document.querySelectorAll(".ph-changes .chg-dir").length,
  files: document.querySelectorAll(".ph-changes .commit-file").length,
}))()`);
console.log("RELOAD", JSON.stringify(afterReload));
check("D3: 重载后仍保持树形模式", afterReload.btn === "列表" && afterReload.dirs > 0 && afterReload.files > 0, JSON.stringify(afterReload));

// 4) 非当前标签页不自动刷新
await ev(`(() => {
  window.__spCalls = { log: 0, status: 0 };
  const orig = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = (cmd, args) => {
    if (cmd === "vcs_log") window.__spCalls.log++;
    if (cmd === "vcs_status") window.__spCalls.status++;
    return orig(cmd, args);
  };
  document.querySelector('.sp-seg[title*="新建终端"]')?.click();
  return 1;
})()`);
await sleep(6500);
const cHidden = await calls();
console.log("HIDDEN", JSON.stringify(cHidden));
check("E1: 切到其他标签页后停止自动刷新", cHidden.log === 0 && cHidden.status === 0, JSON.stringify(cHidden));

// 清理：恢复默认视图记忆
await ev(`localStorage.removeItem("sp-chg-view"); 1`);
console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
