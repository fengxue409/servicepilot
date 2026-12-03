/* 浏览器预览用 Tauri IPC mock（仅在 window.__TAURI__ 缺失时启用，打包产物不受影响）
   数据形状与 Rust 命令契约一致；用于 UI 布局验证与视觉走查。 */

const SAMPLE_LINES = [
  "[2026-12-01 09:12:01] [INFO] server listening on 0.0.0.0:8080",
  "[2026-12-01 09:12:02] [DEBUG] loaded 42 routes",
  "[2026-12-01 09:12:03] [WARN] slow query detected: 1.4s (SELECT * FROM orders)",
  "[2026-12-01 09:12:05] [ERROR] connect ECONNREFUSED 127.0.0.1:6379, retry 1/5",
  "[2026-12-01 09:12:06] [INFO] reconnect ok, redis ready",
  "[2026-12-01 09:12:09] [INFO] GET /api/v1/users 200 12ms",
  "webpack 5.91.0 compiled successfully in 8214 ms",
  "  42% building modules 128/300 modules  active",
  "[INFO] health check passed",
];

const PROJECTS = [
  { id: "frontend", name: "头条前端", workdir: "F:\\works\\demo\\rust-client" },
  { id: "zillot", name: "zillot", workdir: "F:\\works\\demo\\cli-slot" },
  { id: "twin", name: "twin-switch", workdir: "F:\\works\\demo\\twin-switch" },
  { id: "zlo", name: "ZLO-plugin", workdir: "F:\\works\\demo\\zlo-plugin" },
  { id: "toutiaov", name: "头条V站", workdir: "" },
];

const SERVICES = [
  { proj_id: "frontend", id: "frontend", name: "前端服务", state: "stopped", phase: null, port: 5173, exit_code: null, command: "npm run dev" },
  { proj_id: "frontend", id: "backend-dev", name: "后端开发", state: "running", phase: null, port: 8080, exit_code: null, command: "cargo run --dev" },
  { proj_id: "frontend", id: "backend", name: "后端服务", state: "exited", phase: null, port: 8080, exit_code: 101, command: "java -jar backend.jar" },
  { proj_id: "zillot", id: "cli", name: "命令行", state: "stopped", phase: null, port: null, exit_code: null, command: "node cli.js" },
  { proj_id: "zillot", id: "slot", name: "槽位服务", state: "stopped", phase: null, port: 9100, exit_code: null, command: "node slot.js" },
  { proj_id: "twin", id: "twin-main", name: "主服务", state: "building", phase: "building", port: 8123, exit_code: null, command: "go build && go run ." },
  { proj_id: "zlo", id: "plugin", name: "插件宿主", state: "stopped", phase: null, port: 7777, exit_code: null, command: "python -m zlo" },
  { proj_id: "toutiaov", id: "web", name: "站点前端", state: "starting", phase: "starting", port: 3000, exit_code: null, command: "pnpm start" },
  { proj_id: "toutiaov", id: "api", name: "站点接口", state: "running", phase: null, port: 3001, exit_code: null, command: "node api.js" },
];

const COMMITS = [
  { revision: "8f3c21ab77dd9012", author: "吴八哥", date: "2026-11-30T21:14:00+08:00", message: "fix: 修复端口清理误杀子进程的问题", files: [{ action: "M", path: "src-tauri/src/ports.rs" }, { action: "M", path: "README.md" }] },
  { revision: "d19e04cc552210ab", author: "风雪", date: "2026-11-29T18:02:33+08:00", message: "feat: 项目首页新增逐服务日志卡", files: [{ action: "A", path: "web/src/components/ProjectPage.vue" }] },
  { revision: "44a0b21ce9031122", author: "吴八哥", date: "2026-11-28T11:40:12+08:00", message: "chore: 升级依赖", files: [{ action: "M", path: "web/package.json" }, { action: "D", path: "docs/old.md" }] },
];

const CHANGES = [
  { action: "M", path: "web/src/styles/theme.css" },
  { action: "M", path: "web/src/components/SidebarTree.vue" },
  { action: "?", path: "web/tests/cdp-shot.mjs" },
  { action: "A", path: "docs/FEATURES.md" },
];

const PORTS = [
  { port: 8080, pid: 18204, name: "java.exe" },
  { port: 5173, pid: 9420, name: "node.exe" },
];

// 反向代理 mock：让预览能打开代理弹窗、验证列表/编辑视图布局（打包产物不经过此分支）
const PROXY_LISTENERS = [
  {
    proj_id: "frontend", id: "px-1", enabled: true, running: true, error: null,
    listen_port: 30003, listen_host: "127.0.0.1", domain_hint: "www.example.com",
    rules: [
      { prefix: "/vmock", target: "http://127.0.0.1:8080", strip_prefix: true, rewrite_prefix: "", kind: "proxy", match_type: "prefix", file_path: "", download_name: "" },
      { prefix: "/vmock/zlos", kind: "file", match_type: "exact", file_path: "F:\\版本留档\\终端\\2026-11-30\\zlos-desk-client-v2.0.26113001780-win32-x64-setup.exe", download_name: "", target: "", strip_prefix: true, rewrite_prefix: "" },
      { prefix: "/api", target: "http://127.0.0.1:3001", strip_prefix: false, rewrite_prefix: "/api", kind: "proxy", match_type: "prefix", file_path: "", download_name: "" },
    ],
    fallback: { mode: "passthrough", target: "https://192.168.1.20:8443" },
    allow_invalid_upstream_cert: true, force_cors: false, tls_mode: "off", tls_cert: "", tls_key: "",
    remark: "本地 mock 服务代理",
  },
];

const PROXY_HISTORY = [
  { proj_id: "frontend", port: 30003, ts: Date.now() - 63000, method: "GET", path: "/vmock/api/v1/users?id=1", status: 200, ms: 12, error: null, upstream: "http://127.0.0.1:8080", hit: "/vmock" },
  { proj_id: "frontend", port: 30003, ts: Date.now() - 21000, method: "POST", path: "/api/login", status: 0, ms: 0, error: "connect ECONNREFUSED 127.0.0.1:3001", upstream: "", hit: "未命中" },
];

const SETTINGS = {
  theme: "light", log_font_size: 13, auto_start: false, notify: true,
  close_to_tray: true, default_term: "cmd",
};

export function installMock() {
  window.__SP_MOCK__ = true; // 预览环境：致命错误只打印，不调用真实退出
  let logOffset = 0;
  window.__TAURI__ = {
    core: {
      async invoke(cmd, args = {}) {
        switch (cmd) {
          case "overview":
            return { projects: PROJECTS, services: SERVICES, crashes: [] };
          case "get_settings":
            // 预览时允许用 localStorage("sp-theme") 指定主题，方便走查明暗两套
            return { ...SETTINGS, theme: localStorage.getItem("sp-theme") || SETTINGS.theme };
          case "set_settings": return { ...SETTINGS, ...args.new };
          case "app_version": return "1.0.18-dev";
          case "repo_url": return "https://github.com/fengxue409/servicepilot";
          case "open_repo_url": return null;
          case "read_log": {
            const off = args.offset ?? 0;
            const lines = SAMPLE_LINES.slice(off % SAMPLE_LINES.length, (off % SAMPLE_LINES.length) + 6);
            return { offset: off + lines.length, lines };
          }
          case "vcs_info": {
            const p = PROJECTS.find((x) => x.id === args.proj);
            return { vcs: p?.workdir ? "git" : "", workdir: p?.workdir || "", branch: "main" };
          }
          case "vcs_log": return COMMITS;
          case "vcs_status": return CHANGES;
          case "list_ports": return PORTS;
          case "update_staged": return null;
          case "check_update": return { has_update: false, latest: "1.0.17", current: "1.0.18-dev", notes: "" };
          case "svc_start": case "svc_stop": case "svc_restart": return "mock 完成";
          // 反向代理命令 mock（数据形状与 ProxyModal 的消费契约一致）
          case "proxy_listeners": {
            const ls = PROXY_LISTENERS.filter((l) => l.proj_id === args.proj).map(({ proj_id, ...l }) => l);
            const hist = PROXY_HISTORY.filter((h) => h.proj_id === args.proj).map(({ proj_id, ...h }) => h);
            return [ls, hist];
          }
          case "proxy_listener_save": {
            const { proj, listener, origId } = args;
            const idx = PROXY_LISTENERS.findIndex((l) => l.id === (origId || listener.id));
            const row = { ...listener, proj_id: proj, id: origId || listener.id || `px-${Date.now()}`, running: false, error: null };
            if (idx >= 0) PROXY_LISTENERS[idx] = { ...PROXY_LISTENERS[idx], ...row };
            else PROXY_LISTENERS.push(row);
            return null;
          }
          case "proxy_listener_toggle": {
            const l = PROXY_LISTENERS.find((x) => x.proj_id === args.proj && x.id === args.id);
            if (l) l.enabled = args.enabled;
            return null;
          }
          case "proxy_listener_delete": {
            const i = PROXY_LISTENERS.findIndex((x) => x.proj_id === args.proj && x.id === args.id);
            if (i >= 0) PROXY_LISTENERS.splice(i, 1);
            return null;
          }
          case "proxy_history_clear": {
            const i = PROXY_HISTORY.findIndex((h) => h.proj_id === args.proj);
            if (i >= 0) PROXY_HISTORY.splice(i, PROXY_HISTORY.length - i);
            return null;
          }
          case "proxy_replay": return [200, 37];
          case "proxy_test_connect": return [200, 88];
          case "proxy_ca_info": return { path: "C:\\Users\\demo\\AppData\\Roaming\\servicepilot\\ca\\rootCA.pem" };
          case "proxy_ca_open_dir": return null;
          // 终端最小 mock：让预览能打开终端标签页、验证面板布局（打包产物不经过此分支）
          case "term_create":
            return { id: 1, name: "", kind: "powershell", workdir: "F:\\idea\\works\\825\\gatt-v3", running: false, elevated: false };
          case "term_list":
            return [{ id: 1, name: "", kind: "powershell", workdir: "F:\\idea\\works\\825\\gatt-v3", running: false, elevated: false }];
          case "term_read":
            return { lines: [{ text: "PowerShell 7.6.0" }, { text: "PS F:\\idea\\works\\825\\gatt-v3> " }] };
          case "term_remove": case "term_submit": case "term_kill": case "term_ctrl_c":
          case "term_clear": case "term_set_elevated": case "term_update": case "term_list_dirs":
            return "";
          // 启动/窗口控制命令：预览环境空操作即可
          case "window_ready": case "report_fatal_error": case "window_minimize":
          case "window_toggle_maximize": case "window_start_resize": case "window_close": return null;
          default: throw new Error(`mock 未实现命令: ${cmd}`);
        }
      },
    },
    event: {
      async listen(_ev, _h) { return () => {}; },
    },
  };
}
