/* 终端交互场景 CDP 测试：node tests/term-cdp-test.mjs [cdpPort]
   前置：vite dev 已启动（mock-tauri 生效），headless Chrome 已带 --remote-debugging-port 打开该页面。
   覆盖：Tab 补全光标定位 / 执行中输入行隐藏与只读 / 建议面板分组（常用命令 vs 内置命令）。 */

const PORT = process.argv[2] || "9227";

const results = [];
function check(name, cond, detail) {
  results.push({ name, ok: !!cond, detail: detail ?? "" });
  console.log((cond ? "✓ " : "✗ ") + name + (cond ? "" : `  [${detail ?? ""}]`));
}

async function main() {
  const list = await fetch("http://127.0.0.1:" + PORT + "/json").then((r) => r.json());
  const page = list.find((t) => t.type === "page");
  if (!page) { console.log("NO_PAGE"); process.exit(1); }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let id = 0;
  const res = new Map();
  let lastException = null;
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); }
    else if (m.method === "Runtime.exceptionThrown") {
      lastException = m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text;
    }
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

  await send("Runtime.enable");

  // ---- 场景准备：播种历史 → reload → 新建终端标签 ----
  await evalJs(`localStorage.setItem("sp_term_cmdhist_v1", JSON.stringify([
    ["code .", { count: 2, last: ${Date.now()} }],
    ["git status", { count: 5, last: ${Date.now()} }],
    ["Format-Volume C", { count: 9, last: ${Date.now()} }]
  ]))`);
  await send("Page.enable");
  await send("Page.reload", { ignoreCache: false });
  await sleep(1500);
  // 等应用外壳挂载（HMR/冷启动时 1.5s 可能不够）
  let btnOk = null;
  for (let i = 0; i < 15; i++) {
    btnOk = await evalJs(`(() => {
      const btn = document.querySelector('.sp-seg[title*="新建终端"]');
      if (!btn) return "NO_BTN";
      btn.click();
      return "ok";
    })()`);
    if (btnOk === "ok") break;
    await sleep(500);
  }
  if (btnOk !== "ok") { console.log("PREP_FAIL: 新建终端按钮不可用:", btnOk); process.exit(1); }
  await sleep(1800);
  // 等终端视图真正激活（卡片可见），否则 offsetParent/矩形类断言全部失真
  let viewReady = false;
  for (let i = 0; i < 10; i++) {
    viewReady = await evalJs(`(() => { const c = document.querySelector('.term-card'); return !!c && getComputedStyle(c).display !== 'none'; })()`);
    if (viewReady) break;
    await sleep(400);
  }
  if (!viewReady) { console.log("PREP_FAIL: 终端视图未激活"); process.exit(1); }
  // 等会话就绪：输入框可聚焦且未禁用
  for (let i = 0; i < 10; i++) {
    const ok = await evalJs(`(() => { const i = document.querySelector('.term-ghost-input'); return !!i && !i.disabled; })()`);
    if (ok) break;
    await sleep(400);
  }

  const hasPanel = await evalJs(`!!document.querySelector('.term-out')`);
  if (!hasPanel) { console.log("NO_TERM_PANEL"); process.exit(1); }

  // ============ 场景 A：Tab 补全光标定位 ============
  {
    const r = await evalJs(`(async () => {
      const inp = document.querySelector('.term-ghost-input');
      if (!inp) return { err: "NO_INPUT" };
      inp.focus();
      inp.value = "cod";
      inp.dispatchEvent(new Event("input", { bubbles: true }));
      const timeline = [];
      for (const w of [100, 300, 500]) {
        await new Promise(r => setTimeout(r, w));
        timeline.push({
          t: w,
          open: !!document.querySelector(".term-suggest.open"),
          items: [...document.querySelectorAll(".term-suggest-item .sg-cmd")].map(e => e.textContent.trim()),
        });
      }
      const before = { domVal: inp.value, selStart: inp.selectionStart, timeline };
      const items = [...document.querySelectorAll(".term-suggest-item .sg-cmd")].map(e => e.textContent.trim());
      inp.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
      await new Promise(r => setTimeout(r, 150));
      const after = { domVal: inp.value, selStart: inp.selectionStart, selEnd: inp.selectionEnd };
      // 视觉光标位置：t-text 的字符数
      const visText = document.querySelector(".term-input-line .t-text")?.textContent ?? null;
      const caret = document.querySelector(".term-input-line .t-caret")?.textContent ?? null;
      return { before, items, after, visText, caret };
    })()`);
    if (r.err) { console.log("SCENARIO_A_ERROR", r.err); process.exit(1); }
    console.log("A.before =", JSON.stringify(r.before));
    console.log("A.items  =", JSON.stringify(r.items));
    console.log("A.after  =", JSON.stringify(r.after), "visText =", JSON.stringify(r.visText), "caret =", JSON.stringify(r.caret));
    const gotItems = (r.items || []).concat(...(r.before.timeline || []).map(t => t.items));
    check("A1: 输入 cod 出现 code . 候选", gotItems.includes("code ."), JSON.stringify(r.before.timeline));
    check("A2: Tab 后输入值为 code .", r.after.domVal === "code .", r.after.domVal);
    check("A3: Tab 后真实光标在末尾(6)", r.after.selStart === 6 && r.after.selEnd === 6, `${r.after.selStart}/${r.after.selEnd}`);
    check("A4: 视觉光标同步在末尾", r.visText === "code .", r.visText);
  }

  // ============ 场景 A2：Tab 后继续编辑不丢内容 ============
  {
    const r = await evalJs(`(async () => {
      const inp = document.querySelector('.term-ghost-input');
      // Tab 已补全为 "code ."；模拟用户继续输入 x
      inp.value = inp.value + "x";
      inp.dispatchEvent(new Event("input", { bubbles: true }));
      await new Promise(r => setTimeout(r, 60));
      const vis = document.querySelector(".term-input-line .t-text")?.textContent ?? "";
      // 回到干净状态
      inp.value = ""; inp.dispatchEvent(new Event("input", { bubbles: true }));
      await new Promise(r => setTimeout(r, 60));
      return { vis };
    })()`);
    check("A5: Tab 补全后继续键入基于完整值", r.vis === "code .x", r.vis);
  }

  // ============ 场景 B：执行中隐藏输入行 / 输入框只读 / 回显绿色 ============
  {
    await evalJs(`globalThis.__spTermRunning = true`);
    await sleep(1600); // 等下轮轮询（全局 pollTerm 每 1s）
    const r = await evalJs(`(() => {
      const line = document.querySelector(".term-input-line");
      const inp = document.querySelector(".term-ghost-input");
      return {
        lineVisible: !!line && line.offsetParent !== null,
        readonly: inp?.readOnly ?? null,
        sysColor: getComputedStyle(document.querySelector(".term-line.sys") || document.body).color,
        sysFontStyle: getComputedStyle(document.querySelector(".term-line.sys") || document.body).fontStyle,
      };
    })()`);
    console.log("B =", JSON.stringify(r));
    check("B1: 执行中不显示下一个命令输入行", r.lineVisible === false, String(r.lineVisible));
    check("B2: 执行中隐藏输入框只读（防隐形键入）", r.readonly === true, String(r.readonly));
    // ============ 场景 C：恢复空闲 ============
    await evalJs(`globalThis.__spTermRunning = false`);
    await sleep(1600);
    const r2 = await evalJs(`(() => {
      const line = document.querySelector(".term-input-line");
      const inp = document.querySelector(".term-ghost-input");
      return { lineVisible: !!line && line.offsetParent !== null, readonly: inp?.readOnly ?? null };
    })()`);
    check("C1: 命令结束后输入行恢复显示", r2.lineVisible === true, String(r2.lineVisible));
    check("C2: 命令结束后输入框可输入", r2.readonly === false, String(r2.readonly));
  }

  // ============ 场景 D：建议面板分组（常用命令 vs 内置命令）与安全过滤 ============
  {
    await evalJs(`(() => {
      const inp = document.querySelector('.term-ghost-input');
      inp.focus(); inp.value = "git"; inp.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await sleep(150);
    const r = await evalJs(`(() => {
      const groups = [...document.querySelectorAll(".term-suggest .sg-group")].map(e => e.textContent.trim());
      const metas = [...document.querySelectorAll(".term-suggest-item .sg-meta")].map(e => e.textContent.trim());
      return { groups, metas };
    })()`);
    console.log("D =", JSON.stringify(r));
    check("D1: 建议面板出现「常用命令」分组", (r.groups || []).includes("常用命令"), JSON.stringify(r.groups));
    check("D2: 建议面板出现「内置命令」分组", (r.groups || []).includes("内置命令"), JSON.stringify(r.groups));

    // 空输入 → 面板不应显示（输入框为空时无命令提示）
    await evalJs(`(() => {
      const inp = document.querySelector('.term-ghost-input');
      inp.value = ""; inp.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await sleep(150);
    const r2 = await evalJs(`(() => {
      const items = [...document.querySelectorAll(".term-suggest-item")].length;
      const open = !!document.querySelector(".term-suggest.open");
      return { items, open };
    })()`);
    check("D3: 空输入不显示建议面板", r2.items === 0 && r2.open === false, JSON.stringify(r2));

    // 安全过滤：Format-Volume（危险）不应出现在任何建议中
    await evalJs(`(() => {
      const inp = document.querySelector('.term-ghost-input');
      inp.value = "Format"; inp.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await sleep(150);
    const r3 = await evalJs(`[...document.querySelectorAll(".term-suggest-item")].map(e => e.textContent.trim())`);
    check("D4: 危险命令不入常用建议", !(r3 || []).some((t) => t.includes("Format-Volume")), JSON.stringify(r3));
  }

  // ============ 场景 E：点击面板外区域收起面板 / 点击面板内不收起 ============
  {
    // 打开面板
    await evalJs(`(() => {
      const inp = document.querySelector('.term-ghost-input');
      inp.focus(); inp.value = "git"; inp.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await sleep(300);
    const openBefore = await evalJs(`!!document.querySelector(".term-suggest.open")`);

    // 点击输出区空白处（mousedown 捕获应触发收起）
    await evalJs(`(() => {
      const out = document.querySelector(".term-out");
      const ev = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
      Object.defineProperty(ev, "target", { value: out, enumerable: true });
      document.dispatchEvent(ev);
    })()`);
    await sleep(120);
    const openAfterOutside = await evalJs(`!!document.querySelector(".term-suggest.open")`);
    check("E1: 面板先正常打开", openBefore === true, String(openBefore));
    check("E2: 点击面板外区域后收起", openAfterOutside === false, String(openAfterOutside));

    // 再次打开 → 点击面板自身不应收起
    await evalJs(`(() => {
      const inp = document.querySelector('.term-ghost-input');
      inp.focus(); inp.value = "git st"; inp.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await sleep(300);
    await evalJs(`(() => {
      const panel = document.querySelector(".term-suggest");
      if (!panel) return "NO_PANEL";
      const ev = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
      Object.defineProperty(ev, "target", { value: panel, enumerable: true });
      document.dispatchEvent(ev);
    })()`);
    await sleep(120);
    const openAfterInside = await evalJs(`!!document.querySelector(".term-suggest.open")`);
    check("E3: 点击面板自身不收起", openAfterInside === true, String(openAfterInside));

    // 收起后再输入（非完整命中历史）→ 面板恢复弹出
    await evalJs(`(() => {
      const inp = document.querySelector('.term-ghost-input');
      inp.value = "git co"; inp.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await sleep(300);
    const reopen = await evalJs(`!!document.querySelector(".term-suggest.open")`);
    check("E4: 收起后继续输入面板恢复", reopen === true, String(reopen));
  }

  // ============ 场景 F：终端卡铺满宿主（布局自愈守卫 / 长属性 inset） ============
  {
    const r = await evalJs(`(() => {
      const card = document.querySelector(".term-card");
      const host = card?.parentElement;
      if (!card || !host) return null;
      const cr = card.getBoundingClientRect(), hr = host.getBoundingClientRect();
      const cs = getComputedStyle(card);
      return { cardH: Math.round(cr.height), hostH: Math.round(hr.height),
        top: parseInt(cs.top), bottom: parseInt(cs.bottom), pos: cs.position };
    })()`);
    // 期望高度 = 宿主高 - 计算后的 top/bottom inset（含响应式断点）
    const expectH = r ? r.hostH - r.top - r.bottom : -1;
    check("F1: 终端卡铺满宿主（按计算 inset）", r && Math.abs(expectH - r.cardH) <= 4, JSON.stringify(r));
    check("F2: 终端卡为绝对定位", r && r.pos === "absolute", String(r?.pos));
  }

  // ============ 场景 G：布局塌陷自愈守卫 ============
  {
    const r = await evalJs(`(async () => {
      const card = document.querySelector(".term-card");
      const out = document.querySelector(".term-out");
      // 模拟塌陷：卡片脱离绝对定位（塌成内容高）
      card.style.position = "static";
      await new Promise(r2 => setTimeout(r2, 60));
      const collapsedH = Math.round(card.getBoundingClientRect().height);
      // 触发 watch 链（pos 变化 → nextTick → 自愈守卫）
      const inp = document.querySelector(".term-ghost-input");
      inp.value = "x"; inp.dispatchEvent(new Event("input", { bubbles: true }));
      await new Promise(r2 => setTimeout(r2, 300));
      const fixed = getComputedStyle(card).position;
      const cr = card.getBoundingClientRect(), hr = card.parentElement.getBoundingClientRect();
      return { collapsedH, fixed, cardH: Math.round(cr.height), hostH: Math.round(hr.height) };
    })()`);
    check("G1: 塌陷后守卫自动恢复绝对定位", r.fixed === "absolute", JSON.stringify(r));
    check("G2: 恢复后卡片重新铺满宿主", r && Math.abs(r.hostH - r.cardH) <= 40, JSON.stringify(r));
  }

  const pass = results.filter((r) => r.ok).length;
  console.log(`\n${pass}/${results.length} passed`);
  process.exit(pass === results.length ? 0 : 1);
}

main().catch((e) => { console.log("TEST_FAIL:", String(e?.message || e)); process.exit(1); });
