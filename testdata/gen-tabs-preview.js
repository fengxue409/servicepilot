// 生成 tabs-preview.html：多标签并存的视觉预览（深色/亮色由 ?theme=light 控制）
const fs = require("fs");
const path = require("path");
const tabsTest = fs.readFileSync(path.join(__dirname, "tabs-test.html"), "utf8");

// 复用 tabs-test 的 mock 桩（从 mock 注入点到 term.js 引用为止），换成预览脚本
const start = tabsTest.indexOf("<script>\n// ---- 测试桩");
const end = tabsTest.indexOf('<script src="../ui/term.js"></script>') + '<script src="../ui/term.js"></script>'.length;
if (start < 0 || end < 0) throw new Error("tabs-test.html 结构不符");
const mockPart = tabsTest.slice(start, end);
// 亮色预览：get_settings 依 URL 参数返回主题（否则 init 的 applyTheme 会强制切回深色）
const mockPartTuned = mockPart.replace(
  'theme: "dark"',
  'theme: location.search.includes("theme=light") ? "light" : "dark"',
);

const THEME = `
  <script>
  // 预览主题：?theme=light 强制亮色（覆盖预应用脚本）
  if (location.search.includes("theme=light")) {
    document.documentElement.dataset.theme = "light";
    document.documentElement.style.background = "#eef1f6";
  }
  </script>`;

const DEMO = `
  <script>
// 预览驱动：等初始化后依次打开 项目 / 服务×2 / 终端 四个标签页
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  await sleep(700);
  openProjectTab("p1");
  openServiceTab("p1/svc-a");
  openServiceTab("p2/web");
  openTermTab();
  // ?view=svc 停在服务页（默认停项目页），便于两视图截图
  activateTab(tabById(location.search.includes("view=svc") ? "svc:p1/svc-a" : "proj:p1"));
})();
  </script>
</body>
</html>`;

// 去掉 tabs-test 的断言脚本尾巴（到 mock 段结束即止），再接预览脚本
const base = tabsTest.slice(0, start);
const out = base.replace(/\n\s*<\/body>\s*<\/html>\s*$/, "\n") + THEME + "\n" + mockPartTuned + "\n" + DEMO;
fs.writeFileSync(path.join(__dirname, "tabs-preview.html"), out);
console.log("written tabs-preview.html", out.length, "bytes");
