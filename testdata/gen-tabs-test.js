// 生成 tabs-test.html：取 ui/index.html 真实骨架 + 注入 mock IPC 与标签页回归断言
// （保持与 btn-busy-test.html / ports-test.html 同一测试范式）
const fs = require("fs");
const path = require("path");
const ui = path.join(__dirname, "..", "ui");
let html = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// 去掉真实入口脚本（mock 页自带 IPC 桩后手动加载）
html = html.replace(/<script src="[^"]+"><\/script>\s*/g, "");
// 相对资源指向 ui/（与既有 stub 一致）
html = html.replace('href="app.css"', 'href="../ui/app.css"');

const MOCK = `
  <script>
// ---- 测试桩：替换 Tauri IPC（带调用计数，供「不重复加载」断言） ----
window.__CALLS__ = [];            // [cmd, args] 全量调用流水
window.__MORE__ = null;           // 待推送的增量日志行
window.__PUSH__ = () => { window.__MORE__ = ["line-4-new"]; };
const TAIL = ["line-1", "line-2", "line-3"];
const tails = {};                 // key -> 已发出的 offset
const overviewData = {
  projects: [
    { id: "p1", name: "项目一", remark: "", workdir: "D:/w/p1" },
    { id: "p2", name: "项目二", remark: "", workdir: null },
  ],
  services: [
    { proj_id: "p1", id: "svc-a", name: "服务A", state: "running", pid: 111, uptime: 10, command: "node a.js" },
    { proj_id: "p1", id: "svc-b", name: "服务B", state: "stopped", command: "node b.js" },
    { proj_id: "p2", id: "web", name: "网页", state: "stopped", command: "npm run dev" },
  ],
  crashes: [],
};
window.__TAURI__ = {
  core: { invoke: async (cmd, args = {}) => {
    window.__CALLS__.push([cmd, args]);
    switch (cmd) {
      case "overview": return JSON.parse(JSON.stringify(overviewData));
      case "get_settings": return { auto_start: false, notify: true, close_to_tray: true, theme: "dark", log_font_size: 13, github_token: "" };
      case "check_update": return { has_update: false };
      case "app_version": return "1.0.9";
      case "read_log": {
        const k = args.key;
        if (args.offset === 0) { tails[k] = 8; return { offset: 8, lines: TAIL.slice() }; }
        if (window.__MORE__ && tails[k] === 8) { tails[k] = 9; const l = window.__MORE__; window.__MORE__ = null; return { offset: 9, lines: l }; }
        return { offset: tails[k] || 0, lines: [] };
      }
      case "vcs_info": return { workdir: "D:/w/p1", vcs: "git" };
      case "vcs_log": return [{ revision: "abcdef123456", author: "u", date: "2026-01-01T00:00:00+08:00", message: "m", files: [] }];
      case "vcs_status": return [{ path: "a.txt", action: "M" }, { path: "b.txt", action: "A" }];
      case "list_ports": return [];
      case "term_list": return [];
      case "term_read": return { lines: [] };
      default: return null;
    }
  } },
  event: { listen: async () => () => {} }
};
  </script>
  <script src="../ui/log-collapse.js"></script>
  <script src="../ui/log-level.js"></script>
  <script src="../ui/zoom-card.js"></script>
  <script src="../ui/app.js"></script>
  <script src="../ui/term.js"></script>
`;

const TEST = `
  <script>
// ================= 多标签页回归：打开 / 切换保留状态 / 不重复加载 / 关闭 =================
(async () => {
  const out = [];
  const t = (name, cond) => out.push((cond ? "PASS " : "FAIL ") + name);
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const $id = (id) => document.getElementById(id);
  const nCalls = (cmd, extra) => window.__CALLS__.filter((c) => c[0] === cmd && (!extra || extra(c[1]))).length;
  try {
    await sleep(600); // init：自动打开第一个项目页并完成初始化加载
    const bar = $id("tabbar");

    // ---- T1 初始状态：自动打开第一个项目页 ----
    const p1page = document.querySelector('.page[data-tab="proj:p1"]');
    t("T1 初始只有一个标签页且激活", bar.children.length === 1 && bar.firstElementChild.classList.contains("active"));
    t("T1 项目页可见", !!p1page && !p1page.hidden);
    t("T1 空态不显示", $id("main-empty").hidden === true);
    const vcsLogAtStart = nCalls("vcs_log");

    // ---- T2 打开服务页：新标签 + 初始化加载（尾部预热） ----
    const tailAtStart = nCalls("read_log", (a) => a.offset === 0 && a.key === "p1/svc-a");
    document.querySelector('.svc-row[data-key="p1/svc-a"]').click();
    await sleep(50);
    const spage = document.querySelector('.page[data-tab="svc:p1/svc-a"]');
    t("T2 服务标签页出现", bar.children.length === 2);
    t("T2 服务页可见且项目页隐藏", !!spage && !spage.hidden && p1page.hidden);
    t("T2 首开做尾部预热(offset=0)", nCalls("read_log", (a) => a.offset === 0 && a.key === "p1/svc-a") === tailAtStart + 1);
    t("T2 日志行已渲染", spage.querySelectorAll(".log-line").length === 3);
    t("T2 顶栏已渲染", !!spage.querySelector(".sel-head") && spage.querySelector(".sel-title").textContent === "p1/svc-a");
    t("T2 侧栏服务行高亮", document.querySelector('.svc-row[data-key="p1/svc-a"]').classList.contains("active"));

    // ---- T3 切回项目页：不重新请求首页数据 ----
    bar.children[0].click();
    await sleep(50);
    t("T3 项目页回前台", !p1page.hidden && spage.hidden);
    t("T3 首页数据不重新加载", nCalls("vcs_log") === vcsLogAtStart);

    // ---- T4 页面状态保留：勾选 + 输入，切走再切回 ----
    p1page.querySelector(".ph-changes .ph-chk").click();
    p1page.querySelector(".ph-commit-msg").value = "hello tabs";
    bar.children[1].click(); await sleep(30);
    bar.children[0].click(); await sleep(30);
    t("T4 勾选状态保留", p1page.querySelector(".ph-changes .ph-chk").checked === true);
    t("T4 输入内容保留", p1page.querySelector(".ph-commit-msg").value === "hello tabs");
    t("T4 提交按钮随勾选可用", p1page.querySelector(".btn-ph-commit").disabled === false);

    // ---- T5 再点已打开的服务：直接切换，不重新初始化 ----
    const tailBefore = nCalls("read_log", (a) => a.offset === 0 && a.key === "p1/svc-a");
    document.querySelector('.svc-row[data-key="p1/svc-a"]').click();
    await sleep(30);
    const tailAfter = nCalls("read_log", (a) => a.offset === 0 && a.key === "p1/svc-a");
    t("T5 已开标签不重新初始化", tailAfter === tailBefore);
    t("T5 服务页回前台", !spage.hidden);
    t("T5 日志行原样保留", spage.querySelectorAll(".log-line").length === 3);

    // ---- T6 活动服务页日志增量跟随（500ms 轮询） ----
    window.__PUSH__();
    await sleep(800);
    t("T6 增量日志到达", spage.querySelectorAll(".log-line").length === 4);

    // ---- T7 多标签共存：第二服务页 + 终端页 ----
    document.querySelector('.svc-row[data-key="p2/web"]').click();
    await sleep(50);
    const spage2 = document.querySelector('.page[data-tab="svc:p2/web"]');
    t("T7 第二服务页打开", bar.children.length === 3 && !!spage2 && !spage2.hidden);
    $id("btn-term").click();
    await sleep(30);
    t("T7 终端页打开且可见", bar.children.length === 4 && !$id("term-card").hidden);
    t("T7 终端按钮激活样式", $id("btn-term").classList.contains("active"));

    // ---- T8 关闭活动终端页 → 自动落到相邻标签 ----
    bar.children[3].querySelector(".app-tab-x").click();
    await sleep(30);
    t("T8 关闭终端页后回第二服务页", bar.children.length === 3 && spage2 && !spage2.hidden && $id("term-card").hidden);

    // ---- T9 关闭活动服务页 → 落到相邻 ----
    bar.children[2].querySelector(".app-tab-x").click();
    await sleep(30);
    t("T9 关闭活动页后相邻页激活", bar.children.length === 2 && !spage.hidden);

    // ---- T10 关闭非活动项目页 → DOM 移除 ----
    bar.children[0].querySelector(".app-tab-x").click();
    await sleep(30);
    t("T10 项目页 DOM 已移除", bar.children.length === 1 && !document.querySelector('.page[data-tab="proj:p1"]'));

    // ---- T11 关闭最后一个 → 空态引导 ----
    bar.children[0].querySelector(".app-tab-x").click();
    await sleep(30);
    t("T11 全关后空态显示", bar.children.length === 0 && $id("main-empty").hidden === false);

    // ---- T12 全关后重新打开：服务页重新初始化（新 DOM），项目页同理 ----
    document.querySelector('.svc-row[data-key="p1/svc-a"]').click();
    await sleep(30);
    const spageRe = document.querySelector('.page[data-tab="svc:p1/svc-a"]');
    t("T12 重开服务页重建 DOM", !!spageRe && spageRe !== spage && !spageRe.hidden);
    // 预热计数：项目页日志卡 1 次 + 首个服务页 1 次 + 重开后的服务页 1 次 = 3
    t("T12 重开重新预热", nCalls("read_log", (a) => a.offset === 0 && a.key === "p1/svc-a") === 3);
  } catch (e) {
    out.push("FAIL 异常 " + (e && e.stack || e));
  }
  const pre = document.createElement("pre");
  pre.id = "test-out";
  pre.textContent = out.join("\\n");
  document.body.appendChild(pre);
})();
  </script>
</body>
</html>`;

html = html.replace(/\n\s*<\/body>\s*<\/html>\s*$/, "\n" + MOCK + "\n" + TEST);
fs.writeFileSync(path.join(__dirname, "tabs-test.html"), html);
console.log("written", path.join(__dirname, "tabs-test.html"), html.length, "bytes");
