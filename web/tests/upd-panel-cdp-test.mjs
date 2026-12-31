// 左下角更新面板实测：下载进度 → 下载完成重启提示 → 取消后下次启动生效提示
// 前置：vite dev 已启动（mock-tauri 生效），headless Chrome 已带 --remote-debugging-port 打开 about:blank
// 用法: node tests/upd-panel-cdp-test.mjs <cdp-port>
import { writeFileSync } from "node:fs";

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
const shot = async (name) => {
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(new URL(`./${name}`, import.meta.url), Buffer.from(r.result.data, "base64"));
};

await send("Page.enable");
await send("Runtime.enable");
// 模拟「发现新版本」并让下载持续约 4 秒，便于观察进行中的进度面板
await send("Page.addScriptToEvaluateOnNewDocument", {
  source: `globalThis.__spMockUpdate = { has_update: true, latest: "1.0.24", ms: 6000, size: 52428800 };`,
});
await send("Page.navigate", { url: "http://localhost:5173/" });

let pass = 0, fail = 0;
const check = (name, cond, detail = "") => {
  if (cond) { pass++; console.log("PASS", name); }
  else { fail++; console.log("FAIL", name, detail); }
};
const SNAP = `(() => {
  const el = document.querySelector(".upd-panel");
  if (!el) return null;
  return {
    cls: el.className,
    text: (el.innerText || "").replace(/\\s+/g, " ").trim(),
    pct: document.querySelector(".upd-pct")?.textContent || null,
    barW: document.querySelector(".upd-bar-fill")?.style.width || null,
    indet: !!document.querySelector(".upd-bar.indet"),
    btns: [...el.querySelectorAll(".upd-btn")].map((b) => b.textContent.trim()),
    foot: !!document.querySelector(".sp-side-foot"),
  };
})()`;

// 1) 下载中（首次冷加载 vite 模块较慢，留足等待时间）
let s = null;
for (let i = 0; i < 50; i++) {
  await sleep(250);
  s = await ev(SNAP);
  if (s && s.cls.includes("upd-downloading") && s.pct && s.pct !== "0%") break;
}
console.log("DOWNLOAD", JSON.stringify(s));
check("D1: 左下角显示下载面板", !!s && s.cls.includes("upd-downloading"), JSON.stringify(s));
check("D2: 显示下载标题", !!s && s.text.includes("正在下载新版本 v1.0.24"), s?.text);
check("D3: 显示百分比与进度条", !!s && /^\d+%$/.test(s.pct || "") && /%$/.test(s.barW || ""), JSON.stringify(s));
check("D4: 显示已下载/总大小与来源", !!s && s.text.includes("/") && s.text.includes("官方 GitHub"), s?.text);
await shot("upd-progress.png");

// 2) 下载完成 → 重启提示
for (let i = 0; i < 40; i++) {
  await sleep(300);
  s = await ev(SNAP);
  if (s && s.cls.includes("upd-ready")) break;
}
console.log("READY", JSON.stringify(s));
check("R1: 下载完成显示重启提示", !!s && s.cls.includes("upd-ready"), JSON.stringify(s));
check("R2: 提示含版本号与重启按钮", !!s && s.text.includes("新版本 v1.0.24 已下载完成") && s.btns.includes("立即重启") && s.btns.includes("取消"), s?.text);
await shot("upd-ready.png");

// 3) 点「取消」→ 下次启动生效提示
await ev(`[...document.querySelectorAll(".upd-btn")].find((b) => b.textContent.trim() === "取消")?.click(); 1`);
await sleep(500);
s = await ev(SNAP);
console.log("DEFERRED", JSON.stringify(s));
check("C1: 取消后显示下次启动生效", !!s && s.cls.includes("upd-deferred"), JSON.stringify(s));
check("C2: 文案标明下次启动", !!s && s.text.includes("v1.0.24 将在下次启动时生效"), s?.text);
await shot("upd-deferred.png");

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
