/* 补丁包导入 UI 场景 CDP 测试：node tests/patch-import-cdp-test.mjs [cdpPort]
   前置：vite dev 已启动（mock-tauri 生效），headless Chrome/Edge 已带 --remote-debugging-port 打开该页面。
   覆盖：加载比对汇总 → 行级勾选（ins/del）→ 整文件勾选（二进制）→ 冲突确认 → 导入报告（成功/失败明细）。 */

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

  // ---- 重置页面（防上轮残留）→ 打开导入补丁包弹窗 ----
  await send("Page.enable");
  await evalJs(`location.reload() || true`);
  await sleep(2500);
  await evalJs(`(async () => {
    for (let i = 0; i < 100 && !document.querySelector(".proj-head"); i++) await new Promise(r => setTimeout(r, 200));
    const el = document.querySelector(".proj-head");
    el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 200 }));
    await new Promise(r => setTimeout(r, 300));
    const items = [...document.querySelectorAll(".arco-dropdown-option, [class*=ctx] *, .arco-menu-item, .arco-dropdown li")];
    const t = items.find((x) => x.textContent.trim() === "导入补丁包");
    if (!t) return "NO_ITEM";
    t.click();
    return "OK";
  })()`).then((r) => check("右键菜单打开「导入补丁包」", r === "OK", r));

  // ---- 填路径 → 加载比对 ----
  await evalJs(`(async () => {
    for (let i = 0; i < 50 && !document.querySelector(".pi-loadbar"); i++) await new Promise(r => setTimeout(r, 100));
    const inp = document.querySelector(".pi-loadbar input");
    if (!inp) return "NO_INPUT";
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    setter.call(inp, "D:/apps/demo/patch.zip");
    inp.dispatchEvent(new Event("input", { bubbles: true }));
    return "OK";
  })()`).then((r) => check("弹窗与路径输入框就绪", r === "OK", r));

  await evalJs(`(() => { [...document.querySelectorAll(".pi-loadbar .arco-btn")].find((b) => b.textContent.includes("加载比对")).click(); return true; })()`);
  let summary = null;
  for (let i = 0; i < 30 && !summary; i++) {
    await sleep(200);
    summary = await evalJs(`(() => {
      const s = document.querySelector(".pi-summary");
      return s ? s.innerText.replace(String.fromCharCode(10), " ") : null;
    })()`);
  }
  check("加载比对出汇总（含冲突/二进制/新增计数）", summary && summary.includes("4") && summary.includes("冲突 1") && summary.includes("二进制 1") && summary.includes("新增 1"), summary || "无汇总");
  check("拒绝条目展示", await evalJs(`(() => (document.querySelector(".pi-rejected")?.innerText || "").includes("escape"))()`), "");

  // ---- 文件级勾选（main.rs 全选变更行）→ 勾选行级两个 ins 中一个 ----
  await evalJs(`(() => {
    const files = [...document.querySelectorAll(".pi-file")];
    const main = files.find((f) => f.textContent.includes("src/main.rs"));
    main.querySelector("summary").click(); // 展开
    return true;
  })()`);
  await sleep(200);
  // 展开后勾选文件级 checkbox（main.rs 有 2 ins + 1 del = 3 变更行）
  await evalJs(`(() => {
    const files = [...document.querySelectorAll(".pi-file")];
    const main = files.find((f) => f.textContent.includes("src/main.rs"));
    const cb = main.querySelector(".pi-file-check input[type=checkbox]");
    cb.click();
    return true;
  })()`);
  await sleep(200);
  let pick = await evalJs(`(() => document.querySelector(".pi-pick")?.textContent || "")()`);
  check("main.rs 文件级勾选 → 1 文件 / 3 变更行", pick.includes("1 个文件") && pick.includes("3 个变更行"), pick);

  // 取消一个 ins 行（行级反选）：勾选数 3 → 2
  const diag = await evalJs(`(() => {
    const files = [...document.querySelectorAll(".pi-file")];
    const main = files.find((f) => f.textContent.includes("src/main.rs"));
    const rows = [...main.querySelectorAll(".pi-line.ins")];
    if (!rows.length) return { err: "no rows", open: main.open };
    const inp = rows[0].querySelector("input[type=checkbox]");
    const before = inp.checked;
    inp.click();
    return { before, after: inp.checked, n: rows.length, open: main.open,
             pick: document.querySelector(".pi-pick")?.textContent };
  })()`);
  await sleep(300);
  pick = await evalJs(`(() => document.querySelector(".pi-pick")?.textContent || "")()`);
  console.log("反选诊断:", JSON.stringify(diag));
  check("行级反选 → 变更行 3→2", pick.includes("2 个变更行"), pick);

  // 勾选二进制文件（整文件开关）
  await evalJs(`(() => {
    const files = [...document.querySelectorAll(".pi-file")];
    const bin = files.find((f) => f.textContent.includes("assets/logo.png"));
    const cb = bin.querySelector(".pi-file-check input[type=checkbox]");
    cb.click();
    return true;
  })()`);
  await sleep(200);
  pick = await evalJs(`(() => document.querySelector(".pi-pick")?.textContent || "")()`);
  check("二进制整文件勾选 → 2 个文件 / 3 项", pick.includes("2 个文件") && pick.includes("3 个变更行"), pick);

  // ---- 导入（main.rs 有冲突 → confirmBox 确认）----
  await evalJs(`(() => { [...document.querySelectorAll(".pi-applybar .arco-btn")].find((b) => b.textContent.includes("导入所选")).click(); return true; })()`);
  await sleep(300);
  await evalJs(`(() => {
    const btns = [...document.querySelectorAll(".arco-modal .arco-btn")];
    const ok = btns.find((b) => b.textContent.trim() === "确认");
    if (ok) ok.click();
    return true;
  })()`);
  let rep = null;
  for (let i = 0; i < 30 && !rep; i++) {
    await sleep(200);
    rep = await evalJs(`(() => {
      const r = document.querySelector(".pi-report");
      return r ? r.innerText.replace(String.fromCharCode(10), " | ") : null;
    })()`);
  }
  check("导入报告展示（成功/失败/明细）", rep && rep.includes("成功 1") && rep.includes("失败 1") && rep.includes("failed" ) === false && rep.includes("✗"), rep || "无报告");

  // 截图留档
  const shot = await send("Page.captureScreenshot", { format: "png" });
  const fs = await import("fs");
  fs.writeFileSync(new URL("./patch-import-check.png", "file://" + import.meta.dirname + "/"), Buffer.from(shot.result.data, "base64"));
  console.log("截图: tests/patch-import-check.png");

  const failed = results.filter((r) => !r.ok);
  console.log(failed.length ? `✗ ${failed.length} 项失败` : `✓ 全部 ${results.length} 项通过`);
  process.exit(failed.length ? 1 : 0);
}

main().catch((e) => { console.error(e); process.exit(1); });
