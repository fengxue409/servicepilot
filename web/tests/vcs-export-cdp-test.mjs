/* 区间导出 UI 场景 CDP 测试：node tests/vcs-export-cdp-test.mjs [cdpPort]
   前置：vite dev 已启动（mock-tauri 生效），headless Chrome/Edge 已带 --remote-debugging-port 打开该页面。
   覆盖：提交历史弹窗区间选择（设为起/止、默认最新）→ 导出按钮禁用态 → mock 导出返回摘要。 */

const PORT = process.argv[2] || "19233";

const results = [];
function check(name, cond, detail) {
  results.push({ name, ok: !!cond, detail: detail ?? "" });
  console.log((cond ? "✓ " : "✗ ") + name + (cond ? "" : `  [${detail ?? ""}]`));
}

async function main() {
  const list = await fetch("http://127.0.0.1:" + PORT + "/json").then((r) => r.json());
  const page = list.find((t) => t.type === "page" && t.url.includes("localhost:5199"));
  if (!page) { console.log("NO_PAGE"); process.exit(1); }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let id = 0;
  const res = new Map();
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); }
  };
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  const send = (method, params = {}) =>
    new Promise((r) => { res.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
  const evalJs = async (expr) => {
    const p = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
    if (p.result?.exceptionDetails) throw new Error("EVAL_FAIL: " + JSON.stringify(p.result.exceptionDetails).slice(0, 400));
    return p.result?.result?.value;
  };
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  // ---- 重置页面状态（防上轮残留），再打开提交历史弹窗：右键第一个项目 → 提交历史 ----
  await send("Page.enable");
  await evalJs(`location.reload() || true`);
  await sleep(1500);
  await evalJs(`(async () => {
    for (let i = 0; i < 50 && !document.querySelector(".proj-head"); i++) await new Promise(r => setTimeout(r, 100));
    return document.querySelectorAll(".proj-head").length;
  })()`).then((n) => check("侧栏项目节点已渲染", n > 0, `count=${n}`));

  await evalJs(`(() => {
    const el = document.querySelector(".proj-head");
    el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 200 }));
    return true;
  })()`);
  await sleep(300);
  await evalJs(`(() => {
    const items = [...document.querySelectorAll(".arco-dropdown-option, [class*=ctx] *, .arco-menu-item, .arco-dropdown li")];
    const t = items.find((x) => x.textContent.trim() === "提交历史");
    if (!t) return "NO_ITEM: " + document.body.innerText.slice(0, 300);
    t.click();
    return "OK";
  })()`).then((r) => check("右键菜单打开「提交历史」", r === "OK", r));

  await evalJs(`(async () => {
    for (let i = 0; i < 50 && !document.querySelector(".export-bar"); i++) await new Promise(r => setTimeout(r, 100));
    const bar = document.querySelector(".export-bar");
    if (!bar) return document.querySelector(".arco-modal-body")?.innerText.slice(0, 300) || "NO_BAR";
    return bar.innerText;
  })()`).then((r) => check("弹窗含导出区（区间默认空/最新）", r.includes("未选择开始版本"), r));

  // ---- 导出按钮禁用态 ----
  await evalJs(`(() => {
    const btns = [...document.querySelectorAll(".export-bar .arco-btn")];
    const files = btns.find((b) => b.textContent.includes("导出变更文件包"));
    const zip = btns.find((b) => b.textContent.includes("导出补丁包"));
    return { filesDisabled: files?.disabled ?? null, zipDisabled: zip?.disabled ?? null };
  })()`).then((r) => check("未选开始版本时导出按钮禁用", r.filesDisabled === true && r.zipDisabled === true, JSON.stringify(r)));

  // ---- 设为起：选中间条目（较旧），区间显示 该条 ~ 最新，按钮解除禁用 ----
  await evalJs(`(() => {
    const rows = [...document.querySelectorAll(".commit")].filter((r) => r.textContent.includes("d19e04cc"));
    const target = rows.find((r) => [...r.querySelectorAll(".arco-btn")].some((b) => b.textContent.trim() === "设为起")) || rows[0];
    const btn = [...target.querySelectorAll(".arco-btn")].find((b) => b.textContent.trim() === "设为起");
    if (!btn) return "NO_BTN";
    btn.click();
    return "OK";
  })()`).then((r) => {
    if (r !== "OK") throw new Error(r);
  });
  await sleep(200);
  await evalJs(`(() => {
    const show = document.querySelector(".range-show")?.textContent.trim() || "";
    const btns = [...document.querySelectorAll(".export-bar .arco-btn")];
    const files = btns.find((b) => b.textContent.includes("导出变更文件包"));
    return { show, disabled: files?.disabled ?? null };
  })()`).then((r) => check("设为起 → 区间=该条 ~ 最新 且导出可用", r.show.includes("d19e04cc") && r.show.includes("最新") && r.disabled === false, JSON.stringify(r)));

  // ---- 设为止：选最新条目，区间收敛为 起~止 ----
  await evalJs(`(() => {
    const rows = [...document.querySelectorAll(".commit")].filter((r) => r.textContent.includes("8f3c21ab"));
    const target = rows.find((r) => [...r.querySelectorAll(".arco-btn")].some((b) => b.textContent.trim() === "设为止")) || rows[0];
    const btn = [...target.querySelectorAll(".arco-btn")].find((b) => b.textContent.trim() === "设为止");
    if (!btn) return "NO_BTN";
    btn.click();
    return "OK";
  })()`).then((r) => {
    if (r !== "OK") throw new Error(r);
  });
  await sleep(200);
  await evalJs(`(() => document.querySelector(".range-show")?.textContent.trim() || "")()`).then((r) =>
    check("设为止 → 区间=起 ~ 止两端", r.includes("d19e04cc") && r.includes("8f3c21ab"), r));

  // ---- mock 导出（zip）：toast 返回摘要 ----
  await evalJs(`(() => {
    const zip = [...document.querySelectorAll(".export-bar .arco-btn")].find((b) => b.textContent.includes("导出补丁包"));
    zip.click();
    return true;
  })()`);
  let toastHit = null;
  for (let i = 0; i < 30 && !toastHit; i++) {
    await sleep(200);
    toastHit = await evalJs(`(() => {
      const t = document.body.innerText;
      if (t.includes("mock 桌面")) return document.body.innerText.split(String.fromCharCode(10)).find((l) => l.includes("mock 桌面")) || "HIT";
      return null;
    })()`);
  }
  check("导出补丁包触发（mock 返回摘要 toast）", !!toastHit, toastHit || "无 toast");

  // 截图留档
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const fs = await import("fs");
  fs.writeFileSync(new URL("./vcs-export-check.png", "file://" + import.meta.dirname + "/"), Buffer.from(shot.result.data, "base64"));
  console.log("截图: tests/vcs-export-check.png");

  const failed = results.filter((r) => !r.ok);
  console.log(failed.length ? `✗ ${failed.length} 项失败` : `✓ 全部 ${results.length} 项通过`);
  process.exit(failed.length ? 1 : 0);
}

main().catch((e) => { console.error(e); process.exit(1); });
