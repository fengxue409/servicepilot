// CDP DOM 探针 v2：无模板字符串，输出全量
const PORT = process.argv[2] || "9226";
const EXPR =
  "JSON.stringify({" +
  "children:document.getElementById('app')?.children.length," +
  "phTitle:document.querySelector('.ph-title')?.textContent??null," +
  "projHeads:document.querySelectorAll('.proj-head').length," +
  "svcRows:document.querySelectorAll('.svc-row').length," +
  "tabs:document.querySelectorAll('.app-tab').length," +
  "cards:document.querySelectorAll('.ph-card').length," +
  "logCards:document.querySelectorAll('.ph-log-card').length," +
  "tabbarH:document.querySelector('.sp-tabbar')?.offsetHeight??-1," +
  "theme:document.documentElement.dataset.theme," +
  "logLines:document.querySelectorAll('.log-body .log-line').length" +
  "})";

async function main() {
  const list = await fetch("http://127.0.0.1:" + PORT + "/json").then((r) => r.json());
  const page = list.find((t) => t.type === "page");
  if (!page) { console.log("NO_PAGE"); process.exit(1); }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let id = 0;
  const res = new Map();
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (res.has(m.id)) { res.get(m.id)(m); res.delete(m.id); }
    else if (m.method === "Runtime.exceptionThrown") {
      console.log("[EXC]", (m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text).slice(0, 500));
    } else if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
      console.log("[ERR]", (m.params.args || []).map((a) => a.value ?? a.description ?? "").join(" ").slice(0, 500));
    }
  };
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  const send = (method, params = {}) =>
    new Promise((r) => { res.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
  send("Runtime.enable");
  const p = await send("Runtime.evaluate", { expression: EXPR, returnByValue: true });
  console.log("PROBE:", p.result?.result?.value ?? JSON.stringify(p.result));
  process.exit(0);
}

main().catch((e) => { console.log("PROBE_FAIL:", String(e?.message || e)); process.exit(1); });
