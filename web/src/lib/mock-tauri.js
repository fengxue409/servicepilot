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

// 反向代理 mock：让预览能打开代理标签页、验证列表/编辑视图布局（打包产物不经过此分支）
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
  update_source: "auto", update_auto_apply: true, update_custom_mirror: "",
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
          case "open_vscode": return null;
          case "read_log": {
            const off = args.offset ?? 0;
            const lines = SAMPLE_LINES.slice(off % SAMPLE_LINES.length, (off % SAMPLE_LINES.length) + 6);
            return { offset: off + lines.length, lines };
          }
          case "vcs_info": {
            const p = PROJECTS.find((x) => x.id === args.proj);
            return { vcs: p?.workdir ? "git" : "", workdir: p?.workdir || "", branch: "main" };
          }
          case "vcs_log": return typeof globalThis.__spVcsLog === "function" ? globalThis.__spVcsLog() : COMMITS;
          case "vcs_status": return typeof globalThis.__spVcsStatus === "function" ? globalThis.__spVcsStatus() : CHANGES;
          case "vcs_export_files":
          case "vcs_export_patch":
            return `mock ${args.dest ? String(args.dest) : "桌面\\\\ServicePilot导出\\\\mock"}（${args.start?.slice(0, 6)} ~ ${args.end === "latest" ? "最新" : args.end?.slice(0, 6)}）`;
          case "vcs_diff":
            return [
              "diff --git a/web/src/styles/theme.css b/web/src/styles/theme.css",
              "index 3f2a1b9..8c4d2e1 100644",
              "--- a/web/src/styles/theme.css",
              "+++ b/web/src/styles/theme.css",
              "@@ -12,6 +12,8 @@",
              " .card { padding: 8px; }",
              "+.card:hover { box-shadow: 0 2px 8px rgba(0,0,0,.2); }",
              " .card span { color: red; }",
              "-.card b { font-weight: 700; }",
              "+.card b { font-weight: 600; }",
              "+.card i { font-style: italic; }",
              "",
            ].join("\n");
          case "vcs_patch_load":
            return {
              zip_path: args.zipPath || "D:/apps/demo/patch.zip",
              rejected: [["../escape.txt", "路径不合法（含 .. / 盘符 / 空段），已拒绝"]],
              files: [
                { path: "src/main.rs", wc_hash: "abcd1234", status: "changed", binary: false, conflict: true, wc_exists: true, patch_size: 120, wc_size: 100,
                  ins_count: 2, del_count: 1, warning: null,
                  lines: [
                    { kind: "ctx", text: "fn main() {", old_no: 1, new_no: 1, group: 0 },
                    { kind: "del", text: "    let a = 1;", old_no: 2, new_no: null, group: 1 },
                    { kind: "ins", text: "    let a = 1; // 初始化", old_no: null, new_no: 2, group: 1 },
                    { kind: "ins", text: "    let b = 2;", old_no: null, new_no: 3, group: 1 },
                    { kind: "ctx", text: "    run();", old_no: 3, new_no: 4, group: 1 },
                  ] },
                { path: "assets/logo.png", wc_hash: "0011ff22", status: "binary", binary: true, conflict: false, wc_exists: true, patch_size: 2048, wc_size: 1024, ins_count: 0, del_count: 0, lines: [], warning: null },
                { path: "docs/new.md", wc_hash: "", status: "new", binary: false, conflict: false, wc_exists: false, patch_size: 50, wc_size: 0, ins_count: 3, del_count: 0, warning: null,
                  lines: ["# 新文档", "", "内容行"].map((t, i) => ({ kind: "ins", text: t, old_no: null, new_no: i + 1, group: 1 })) },
                { path: "README.md", wc_hash: "deadbeef", status: "same", binary: false, conflict: false, wc_exists: true, patch_size: 10, wc_size: 10, ins_count: 0, del_count: 0, lines: [], warning: null },
              ],
            };
          case "vcs_patch_apply": {
            const sels = args.selections || [];
            return {
              files: sels.map((s, i) => ({ path: s.path, action: i === 1 ? "failed" : "applied", detail: `mock：已按所选 ${s.lines?.length || "全部"} 个变更导入`, applied_lines: s.lines?.length || 0 })),
              applied: sels.length - 1,
              skipped: 0,
              failed: sels.length ? 1 : 0,
            };
          }
          case "list_ports": return PORTS;
          case "update_staged": return globalThis.__spStagedVer || null;
          case "check_update": {
            const u = globalThis.__spMockUpdate;
            if (u && u.has_update) {
              return { has_update: true, latest: u.latest || "1.0.24", current: "1.0.18-dev", notes: "mock 更新说明", size: u.size ?? 50 * 1024 * 1024, source: "官方 GitHub" };
            }
            return { has_update: false, latest: "1.0.17", current: "1.0.18-dev", notes: "" };
          }
          case "update_progress":
            return globalThis.__spMockUpdateProg || { phase: "idle", downloaded: 0, total: 0, error: "", source: "" };
          case "prepare_update": {
            // 预览可设 globalThis.__spMockUpdate = { has_update: true, latest, ms } 模拟下载进度
            const u = globalThis.__spMockUpdate;
            if (!u || !u.has_update) throw new Error("mock: 未配置更新");
            const total = u.size ?? 50 * 1024 * 1024;
            const t0 = Date.now();
            return new Promise((resolve) => {
              const timer = setInterval(() => {
                const k = Math.min(1, (Date.now() - t0) / (u.ms || 3000));
                globalThis.__spMockUpdateProg = {
                  phase: k >= 1 ? "ready" : "download",
                  downloaded: Math.round(total * k),
                  total,
                  error: "",
                  source: "官方 GitHub",
                };
                if (k >= 1) {
                  clearInterval(timer);
                  globalThis.__spStagedVer = u.latest || "1.0.24";
                  resolve(globalThis.__spStagedVer);
                }
              }, 100);
            });
          }
          case "apply_update": return null;
          case "defer_update": return null;
          case "svc_start": case "svc_stop": case "svc_restart": return "mock 完成";
          // 反向代理命令 mock（数据形状与 ProxyPage 的消费契约一致）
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
            return PROXY_LISTENERS.filter((l) => l.proj_id === proj).map(({ proj_id, ...l }) => l);
          }
          case "proxy_listener_toggle": {
            const l = PROXY_LISTENERS.find((x) => x.proj_id === args.proj && x.id === args.id);
            if (l) l.enabled = args.enabled;
            return PROXY_LISTENERS.filter((x) => x.proj_id === args.proj).map(({ proj_id, ...x }) => x);
          }
          case "proxy_listener_delete": {
            const i = PROXY_LISTENERS.findIndex((x) => x.proj_id === args.proj && x.id === args.id);
            if (i >= 0) PROXY_LISTENERS.splice(i, 1);
            return PROXY_LISTENERS.filter((x) => x.proj_id === args.proj).map(({ proj_id, ...x }) => x);
          }
          case "proxy_history_clear": {
            const i = PROXY_HISTORY.findIndex((h) => h.proj_id === args.proj);
            if (i >= 0) PROXY_HISTORY.splice(i, PROXY_HISTORY.length - i);
            return null;
          }
          case "proxy_replay": return [200, 37];
          case "proxy_test_connect": return [200, 88];
          case "proxy_ca_info": return { path: "C:\\Users\\demo\\AppData\\Roaming\\servicepilot\\proxy-ca\\ca.cert.pem", exists: true };
          case "proxy_ca_open_dir": return null;
          case "proxy_export_config": return `C:\\Users\\demo\\Desktop\\ServicePilot导出\\${args.proj}-反向代理-20261230-153000.json`;
          case "proxy_import_config": return { imported: 0, skipped: ["第 1 条（端口 30003）: 端口已被现有监听器占用"] };
          // 终端最小 mock：让预览能打开终端标签页、验证面板布局（打包产物不经过此分支）
          case "term_create":
            globalThis.__spTermElevated = false;
            return { id: 1, name: "", kind: "powershell", workdir: "D:\\apps\\demo", running: false, elevated: false };
          case "term_list": {
            // 预览/自动化测试可设 globalThis.__spTermRunning = true 模拟命令执行中；
            // term_submit 记录提交命令，结束后的 last 终态持续回传（与真实后端一致），
            // 收录去重由前端 pollTerm 的 running→stopped 迁移条件保证，mock 不做清除
            const lastCmd = globalThis.__spLastCmd;
            const running = globalThis.__spTermRunning
              ? { command: globalThis.__spTermRunningCmd || lastCmd || "npm run dev", pid: 4321, started_ms: Date.now() - 5000 }
              : null;
            return [{
              id: 1, name: "", kind: "powershell", workdir: "D:\\apps\\demo",
              elevated: !!globalThis.__spTermElevated, exec_count: 3,
              running,
              last: !running && lastCmd ? { state: "success", exit_code: 0, ms: 123, command: lastCmd } : null,
            }];
          }
          case "term_read": {
            // 布局复现：可预置 globalThis.__spTermLines = ["行1", ...] 注入输出（仅 mock）
            const custom = globalThis.__spTermLines;
            if (custom) return { lines: custom.map((t, i) => ({ text: t, seq: i + 1 })) };
            return { lines: [{ text: "PowerShell 7.6.0" }, { text: "PS D:\\apps\\demo> " }] };
          }
          case "term_submit":
            // 记录提交的命令：配合 __spTermRunning 开关模拟「执行成功」迁移，
            // 供 pollTerm 的 running→stopped 分支验证 recordCmd 收录
            globalThis.__spLastCmd = args.command;
            return "";
          case "term_remove": case "term_kill": case "term_ctrl_c":
          case "term_clear": case "term_update": case "term_list_dirs":
            return "";
          case "term_set_elevated":
            // 可注入延迟/失败模拟真实 Tauri IPC 时序（打包环境往返几十至几百毫秒）
            if (globalThis.__spFailElevated) {
              return new Promise((_, rej) => setTimeout(() => rej(new Error("mock: 提权设置失败")), globalThis.__spMockIpcDelay || 0));
            }
            globalThis.__spTermElevated = !!args.on;
            return new Promise((r) => setTimeout(() => r(""), globalThis.__spMockIpcDelay || 0));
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
