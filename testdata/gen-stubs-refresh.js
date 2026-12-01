// 重建受标签页改造影响的回归 stub：btn-busy-test.html / ports-test.html
// 骨架取自 ui/index.html（与线上结构一致），mock + 测试脚本沿用旧文件并做最小 API 适配
const fs = require("fs");
const path = require("path");

function skeleton() {
  let html = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
  html = html.replace(/<script src="[^"]+"><\/script>\s*/g, "");
  html = html.replace('href="app.css"', 'href="../ui/app.css"');
  return html;
}

// 旧 stub 的脚本尾段：从 ig-menu 之后的第一个 <script>（mock 桩）起，到文件尾
function tailOf(file) {
  const src = fs.readFileSync(path.join(__dirname, file), "utf8");
  const anchor = src.indexOf("<script>", src.indexOf('<div id="ig-menu"'));
  if (anchor < 0) throw new Error(file + " 未找到 mock 桩锚点");
  return src.slice(anchor);
}

// ---------------- btn-busy-test.html ----------------
{
  let tail = tailOf("btn-busy-test.html");
  // 种子改为真实入口：打开服务标签页（顶栏渲染进页内，按钮从 id 改为页内 class）
  tail = tail.replace(
    `    state.selected = "p1/svc-a";
    renderTree();
    renderTopbar();`,
    `    renderTree();
    openServiceTab("p1/svc-a");
    const stb = (cls) => document.querySelector('.page[data-tab="svc:p1/svc-a"] .' + cls);`,
  );
  tail = tail.split("renderTopbar();").join("renderServiceTopbars();");
  // v1.0.9 起语义变化：启动进行中时「停止」保持可用（终止构建/启动进程树）
  tail = tail.replace(
    `t("S1 停止键同步禁用", bp.disabled);`,
    `t("S1 停止键保持可用（终止进行中的构建/启动）", !bp.disabled);`,
  );
  for (const id of ["tb-start", "tb-stop", "tb-restart"]) {
    tail = tail.split(`$id("${id}")`).join(`stb("${id}")`);
  }
  fs.writeFileSync(path.join(__dirname, "btn-busy-test.html"), skeleton() + "\n" + tail);
  console.log("rebuilt btn-busy-test.html");
}

// ---------------- ports-test.html ----------------
{
  let tail = tailOf("ports-test.html");
  // 种子后打开真实项目标签页；ph-* 元素从全局 id 改为页内 class
  tail = tail.replace(
    `    state.projectHome = "p1";`,
    `    state.projects = [{ id: "p1", name: "P1", remark: "", workdir: null }];
    state.projectHome = "p1";`,
  );
  tail = tail.replace(
    `    window.__PORTNAME__ = { 1232: "svchost.exe", 3001: "java.exe", 3002: "java.exe", 4001: "node.exe" };
    await loadPhPorts();`,
    `    window.__PORTNAME__ = { 1232: "svchost.exe", 3001: "java.exe", 3002: "java.exe", 4001: "node.exe" };
    openProjectTab("p1");
    await sleep(30);
    const ptab = () => tabById("proj:p1");
    const ppage = () => document.querySelector('.page[data-tab="proj:p1"]');
    await loadPhPorts(ptab());`,
  );
  tail = tail.split("await loadPhPorts();").join("await loadPhPorts(ptab());");
  tail = tail.split("await manualPortKill();").join("await manualPortKill(ptab());");
  // S9 空态改走真实标签页：打开无端口的 p3 项目页验证
  tail = tail.replace(
    `    state.projectHome = "p3";
    await loadPhPorts(ptab());
    await sleep(30);
    t("S9 无配置端口显示空态", ppage().querySelector(".ph-ports").textContent.includes("没有服务配置监听端口"));
    t("S9 无配置时不显示任何端口行", rows().length === 0 && ppage().querySelector(".ph-port-count").hidden);
    state.projectHome = "p1";`,
    `    openProjectTab("p3");
    await sleep(30);
    const ppage3 = () => document.querySelector('.page[data-tab="proj:p3"]');
    await loadPhPorts(tabById("proj:p3"));
    await sleep(30);
    t("S9 无配置端口显示空态", ppage3().querySelector(".ph-ports").textContent.includes("没有服务配置监听端口"));
    t("S9 无配置时不显示任何端口行", ppage3().querySelectorAll(".ph-ports .port-row").length === 0 && ppage3().querySelector(".ph-port-count").hidden);
    activateTab(tabById("proj:p1"));`,
  );
  // 行选择器从全局 id 改为页内 class（rows() 辅助函数里的选择器字符串）
  tail = tail.split('"#ph-ports .port-row:not(.port-head)"')
    .join(`'.page[data-tab="proj:p1"] .ph-ports .port-row:not(.port-head)'`);
  const map = {
    "ph-ports": "ph-ports",
    "ph-port-count": "ph-port-count",
    "ph-port-result": "ph-port-result",
    "ph-port-input": "ph-port-input",
    "btn-port-kill-all": "btn-port-kill-all",
  };
  for (const [id, cls] of Object.entries(map)) {
    tail = tail.split(`$id("${id}")`).join(`ppage().querySelector(".${cls}")`);
  }
  fs.writeFileSync(path.join(__dirname, "ports-test.html"), skeleton() + "\n" + tail);
  console.log("rebuilt ports-test.html");
}

// ---------------- cp-sync-test.html / upd-test.html ----------------
// 仅换骨架（旧骨架缺 set-term-kind 等新元素会让 app.js 顶层求值中断），脚本零改动
for (const f of ["cp-sync-test.html", "upd-test.html"]) {
  const tail = tailOf(f);
  fs.writeFileSync(path.join(__dirname, f), skeleton() + "\n" + tail);
  console.log("rebuilt", f);
}
