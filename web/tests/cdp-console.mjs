// CDP 控制台采集 v3：附加到所有 page 目标（跳过 about:blank），持续监听新目标
const PORT = process.argv[2] || "9225";
const DURATION = Number(process.argv[3] || 22000);

const seen = new Set();
const sockets = [];

function attach(target) {
  if (!target.webSocketDebuggerUrl) return;
  if (target.url === "about:blank") return; // 等真实页面出现
  if (sockets.some((s) => s.url === target.url)) return;
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  const rec = { url: target.url, ws };
  sockets.push(rec);
  let id = 0;
  ws.onopen = () => {
    console.log("ATTACH:", target.url);
    ws.send(JSON.stringify({ id: ++id, method: "Runtime.enable", params: {} }));
  };
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.method === "Runtime.consoleAPICalled") {
      const args = (m.params.args || []).map((a) => a.value ?? a.description ?? a.type).join(" ");
      const line = `[${target.url}] [${m.params.type}] ${args}`;
      if (!seen.has(line)) { seen.add(line); console.log(line.slice(0, 900)); }
    } else if (m.method === "Runtime.exceptionThrown") {
      const d = m.params.exceptionDetails;
      const line = `[${target.url}] [EXCEPTION] ${d.exception?.description || d.text}`;
      if (!seen.has(line)) { seen.add(line); console.log(line.slice(0, 1400)); }
    }
  };
  ws.onerror = () => console.log("WS_ERROR:", target.url);
}

async function poll() {
  while (Date.now() - t0 < DURATION) {
    try {
      const list = await fetch(`http://127.0.0.1:${PORT}/json`).then((r) => r.json());
      for (const t of list) if (t.type === "page") attach(t);
    } catch { /* 端口未就绪 */ }
    await new Promise((r) => setTimeout(r, 500));
  }
}

const t0 = Date.now();
poll().then(() => { console.log("--- CAPTURE END ---"); process.exit(0); });
