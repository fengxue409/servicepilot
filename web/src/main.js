/* 入口：浏览器直接打开（无 Tauri 注入）时先安装 IPC mock，再加载应用模块图，
   保证 stores/term.js 等模块顶层的 listen 调用发生在 mock 就绪之后；
   打包产物中 window.__TAURI__ 由 Tauri 预注入，mock 分支不生效。 */
import { createApp } from "vue";
// 字体身份：IBM Plex（拉丁）+ 系统中文字体回退；CSS 为惰性样式，不影响 mock 安装顺序
import "@fontsource/ibm-plex-sans/400.css";
import "@fontsource/ibm-plex-sans/500.css";
import "@fontsource/ibm-plex-sans/600.css";
import "@fontsource/ibm-plex-mono/400.css";
import "@fontsource/ibm-plex-mono/500.css";

/* ---------- 致命错误上报：必须同步注册，覆盖 await 之前的异常 ---------- */
let fatalSent = false;
function reportFatal(kind, message, detail = "") {
  if (fatalSent) return;
  fatalSent = true;
  const msg = String(message || "未知错误").slice(0, 1000);
  const stack = String(detail || "").slice(0, 4000);
  console.error(`[ServicePilot][fatal] ${kind}: ${msg}\n${stack}`);
  try {
    const ipc = window.__TAURI__?.core?.invoke;
    // 浏览器预览（mock）只打印不退出；打包产物写 error.log 后退出
    if (ipc && !window.__SP_MOCK__) ipc("report_fatal_error", { kind, message: msg, detail: stack }).catch(() => {});
  } catch (e) {
    console.error(e);
  }
}
// capture=true 才能捕获 script/link/img 等资源加载失败（它们不冒泡）
window.addEventListener(
  "error",
  (e) => {
    if (e.target && e.target !== window) {
      // 仅脚本/样式表加载失败属于致命（应用无法正常工作）；装饰性图片失败不退出
      const tag = e.target.tagName?.toLowerCase();
      const isStyle = tag === "link" && (e.target.rel || "").toLowerCase().includes("stylesheet");
      const src = e.target.src || e.target.href || "";
      if (src && (tag === "script" || isStyle)) {
        reportFatal("资源加载失败", `加载资源失败: ${src}`, "");
      }
      return;
    }
    reportFatal("未捕获异常", e.message || String(e.error || e), e.error?.stack || "");
  },
  true,
);
window.addEventListener("unhandledrejection", (e) => {
  const r = e.reason;
  reportFatal("未处理的 Promise 拒绝", r?.message || String(r), r?.stack || "");
});

async function boot() {
  // 入口脚本已执行 → 后端标记页面加载成功并显示主窗口（幂等）
  try {
    window.__TAURI__?.core?.invoke("window_ready");
  } catch (_) {}
  if (!window.__TAURI__) {
    const { installMock } = await import("./lib/mock-tauri.js");
    installMock();
  }
  // 注意：CSS 模块占位（返回空命名空间），App.vue 在第 5 位
  const [vueMod, arcoMod, , , appMod] = await Promise.all([
    import("vue"),
    import("@arco-design/web-vue"),
    import("@arco-design/web-vue/dist/arco.css"),
    import("./styles/theme.css"),
    import("./App.vue"),
  ]);
  const app = createApp(appMod.default);
  // 组件渲染/生命周期里的异常同样走后端日志与退出
  app.config.errorHandler = (err, _vm, info) => {
    reportFatal("Vue 组件异常", err?.message || String(err), `${info || ""}\n${err?.stack || ""}`);
  };
  app.use(arcoMod.default);
  app.mount("#app");
  // 等首帧真实绘制后再淡出启动层，避免「启动层消失→空白→内容出现」的生硬感
  requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      document.getElementById("app")?.classList.add("ready");
      const splash = document.getElementById("boot-splash");
      if (splash) {
        splash.classList.add("hide");
        setTimeout(() => splash.remove(), 500);
      }
    }),
  );
}
boot().catch((e) => reportFatal("应用启动失败", e?.message || String(e), e?.stack || ""));
