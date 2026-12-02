<template>
  <!-- 最外层：100vh 视口，无全局滚动；8px 内边距露出科技感底纹 -->
  <div class="shell">
    <!-- ===== 顶部导航栏：Logo + 浏览器式标签页（独立浮层） ===== -->
    <header class="topbar">
      <div class="brand">
        <svg class="logo" viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
          <path d="M8 1 2 4l6 3 6-3-6-3Zm-6 6.5v3L8 14l6-3.5v-3L8 11 2 7.5Z" fill="#1677ff" />
        </svg>
        <span class="app-name">ServicePilot</span>
        <span class="app-ver">v1.0.17</span>
      </div>

      <a-tabs class="tabs" size="mini" :active-key="activeTab" @change="(k: string | number) => (activeTab = String(k))">
        <a-tab-pane v-for="t in tabs" :key="t.key" :title="t.title" />
      </a-tabs>

      <div class="top-actions">
        <a-button size="mini">⌘ 终端</a-button>
        <a-button size="mini">⚙ 设置</a-button>
      </div>
    </header>

    <!-- ===== 左侧边栏：悬浮白面板，240px ===== -->
    <aside class="panel side">
      <div class="side-actions">
        <a-button size="mini" type="primary">＋ 项目</a-button>
        <a-button size="mini">＋ 服务</a-button>
      </div>

      <div class="tree scroll">
        <template v-for="p in projects" :key="p.id">
          <div
            class="proj-row"
            :class="{ active: p.id === activeProject }"
            @click="activeProject = p.id"
          >
            <span class="caret">▾</span>
            <span class="proj-name">{{ p.name }}</span>
            <span class="proj-id">{{ p.id }}</span>
          </div>
          <div v-for="s in p.services" :key="s.id" class="svc-row">
            <span class="dot" :class="statusOf(s.id)" />
            <span class="svc-id">{{ s.id }}</span>
            <span class="svc-name">{{ s.name }}</span>
            <span class="svc-state" :class="statusOf(s.id)">{{ STATUS_TEXT[statusOf(s.id)] }}</span>
          </div>
        </template>
      </div>

      <div class="side-foot">
        <span>5 项目 · 7 服务</span>
        <span class="foot-ok">● 3 运行中</span>
      </div>
    </aside>

    <!-- ===== 中间主内容区：悬浮白面板（操作区） ===== -->
    <main class="panel main">
      <!-- 提交历史 -->
      <section class="card history">
        <div class="card-head">
          <span class="card-title">提交历史</span>
          <span class="card-meta">GIT · {{ commits.length }} 条</span>
          <span class="spacer" />
          <a-button size="mini" @click="loadCommits">刷新</a-button>
        </div>
        <div class="card-body scroll">
          <div v-for="c in commits" :key="c.hash" class="commit">
            <span class="hash">{{ c.hash }}</span>
            <span class="msg">{{ c.message }}</span>
            <span class="author">{{ c.author }}</span>
            <span class="time">{{ c.time }}</span>
          </div>
        </div>
      </section>

      <!-- 待提交变更 -->
      <section class="card changes">
        <div class="card-head">
          <span class="card-title">待提交变更</span>
          <span class="card-meta">已选 {{ selected.length }} / {{ changeFiles.length }}</span>
          <span class="spacer" />
          <a-button size="mini" @click="toggleAll">{{ allSelected ? '全不选' : '全选' }}</a-button>
          <a-button size="mini">忽略规则</a-button>
        </div>
        <div class="card-body scroll">
          <a-checkbox
            v-for="f in changeFiles"
            :key="f.path"
            class="chg-row"
            :model-value="selected.includes(f.path)"
            @change="toggleFile(f.path)"
          >
            <span class="chg-status" :class="'st-' + f.status.toLowerCase()">{{ f.status }}</span>
            <span class="chg-path mono">{{ f.path }}</span>
          </a-checkbox>
        </div>
        <div class="card-foot">
          <a-input v-model="commitMsg" size="mini" placeholder="提交信息（必填）" allow-clear />
          <a-button size="mini" :disabled="!canCommit" @click="doCommit">提交</a-button>
          <a-button size="mini" type="primary" :disabled="!canCommit" @click="doCommit">提交并推送</a-button>
        </div>
      </section>
    </main>

    <!-- ===== 右侧控制台：悬浮深色面板，400px，多终端纵向排列 ===== -->
    <section class="panel console scroll">
      <div v-for="t in terminals" :key="t.id" class="term">
        <div class="term-head">
          <span class="term-title">{{ t.title }}</span>
          <a-tag class="term-tag" size="small" :class="'st-' + statusOf(t.id)">
            {{ STATUS_TEXT[statusOf(t.id)] }}
          </a-tag>
          <span class="term-cwd mono">{{ t.cwd }}</span>
          <span class="spacer" />
          <button
            class="ghost-btn"
            :disabled="statusOf(t.id) === 'running'"
            @click="termAction(t, 'start')"
          >启动</button>
          <button
            class="ghost-btn danger"
            :disabled="statusOf(t.id) !== 'running'"
            @click="termAction(t, 'stop')"
          >停止</button>
          <button
            class="ghost-btn"
            :disabled="statusOf(t.id) !== 'running'"
            @click="termAction(t, 'restart')"
          >重启</button>
        </div>
        <div class="term-body scroll">
          <div v-for="(l, i) in t.lines" :key="i" class="log-line">
            <span class="ts mono">{{ l.ts }}</span>
            <span class="lvl mono" :class="l.level">{{ l.text }}</span>
          </div>
        </div>
      </div>
    </section>
  </div>
</template>

<script setup lang="ts">
import { computed, reactive, ref } from "vue";

/* ---------------- 类型定义 ---------------- */
type TermStatus = "running" | "stopped" | "exited";
type LogLevel = "info" | "ok" | "warn" | "err" | "cmd";

interface Service { id: string; name: string }
interface Project { id: string; name: string; services: Service[] }
interface Commit { hash: string; author: string; time: string; message: string }
interface ChangeFile { path: string; status: "M" | "A" | "D" | "?" | "R" }
interface LogLine { ts: string; level: LogLevel; text: string }
interface Terminal { id: string; title: string; cwd: string; lines: LogLine[] }

/* ---------------- Tab ---------------- */
const tabs = [
  { key: "proj-frontend", title: "头条前端 (frontend)" },
  { key: "svc-backend-dev", title: "backend-dev" },
];
const activeTab = ref("proj-frontend");

/* ---------------- 项目树 ---------------- */
const projects: Project[] = [
  { id: "frontend", name: "头条前端", services: [{ id: "frontend", name: "前端服务" }] },
  { id: "backend", name: "头条后端", services: [{ id: "backend-dev", name: "后端开发" }, { id: "backend", name: "后端服务" }] },
  { id: "zillot", name: "zillot", services: [{ id: "slot", name: "槽服务" }] },
  { id: "twin-switch", name: "twin-switch", services: [{ id: "twin-main", name: "主服务" }] },
  { id: "zlo", name: "ZLO-plugin", services: [{ id: "plugin", name: "插件宿主" }] },
];
const activeProject = ref("frontend");

/* ---------------- 服务状态（单一数据源：侧栏圆点与右侧终端共用） ---------------- */
const STATUS_TEXT: Record<TermStatus, string> = {
  running: "运行中",
  stopped: "已停止",
  exited: "已退出",
};
const statusMap = reactive<Record<string, TermStatus>>({
  frontend: "stopped",
  "backend-dev": "running",
  backend: "exited",
  slot: "stopped",
  "twin-main": "running",
  plugin: "stopped",
  api: "running",
});
const statusOf = (id: string): TermStatus => statusMap[id] ?? "stopped";

/* ---------------- 提交历史 ---------------- */
const commits = ref<Commit[]>([
  { hash: "8f3cc1ab", author: "吴八哥", time: "2026-11-30 21:14", message: "fix: 修复前端清理误导致子进程终止的问题" },
  { hash: "d19e04cc", author: "吴八哥", time: "2026-11-29 18:02", message: "feat: 项目首页新增逐服务日志卡" },
  { hash: "44a9b21c", author: "吴八哥", time: "2026-11-28 11:40", message: "chore: 升级依赖" },
  { hash: "0c71f3e9", author: "吴八哥", time: "2026-11-27 09:12", message: "refactor: 终端会话状态层拆分为独立 store" },
]);
const loadCommits = () => {
  commits.value = [{ hash: Math.random().toString(16).slice(2, 10), author: "吴八哥", time: "刚刚", message: "chore: 刷新提交历史（mock）" }, ...commits.value];
};

/* ---------------- 待提交变更 ---------------- */
const changeFiles = ref<ChangeFile[]>([
  { path: "web/src/styles/theme.css", status: "M" },
  { path: "web/src/components/SidebarTree.vue", status: "M" },
  { path: "web/tests/cdp-shot.mjs", status: "?" },
  { path: "docs/FEATURES.md", status: "A" },
  { path: "ui/app.js", status: "D" },
]);
const selected = ref<string[]>(["web/src/styles/theme.css", "web/src/components/SidebarTree.vue"]);
const commitMsg = ref("");
const allSelected = computed(() => changeFiles.value.length > 0 && selected.value.length === changeFiles.value.length);
const canCommit = computed(() => selected.value.length > 0 && commitMsg.value.trim().length > 0);

const toggleFile = (path: string) => {
  const i = selected.value.indexOf(path);
  i >= 0 ? selected.value.splice(i, 1) : selected.value.push(path);
};
const toggleAll = () => {
  selected.value = allSelected.value ? [] : changeFiles.value.map((f) => f.path);
};
const doCommit = () => {
  if (!canCommit.value) return;
  commits.value = [{ hash: Math.random().toString(16).slice(2, 10), author: "吴八哥", time: "刚刚", message: commitMsg.value.trim() }, ...commits.value];
  changeFiles.value = changeFiles.value.filter((f) => !selected.value.includes(f.path));
  selected.value = [];
  commitMsg.value = "";
};

/* ---------------- 右侧终端 ---------------- */
const now = () => new Date().toTimeString().slice(0, 8);
const terminals = reactive<Terminal[]>([
  {
    id: "frontend",
    title: "frontend",
    cwd: "F:\\works\\demo\\rust-client\\web",
    lines: [
      { ts: "09:12:01", level: "cmd", text: "$ npm run dev" },
      { ts: "09:12:03", level: "info", text: "VITE v8.4.0  ready in 412 ms" },
      { ts: "09:12:03", level: "ok", text: "➜  Local:   http://localhost:5173/" },
      { ts: "09:12:03", level: "warn", text: "(!) port 5173 is in use, fallback to 5174" },
    ],
  },
  {
    id: "backend-dev",
    title: "backend-dev",
    cwd: "F:\\works\\demo\\rust-client",
    lines: [
      { ts: "09:11:48", level: "cmd", text: "$ cargo run" },
      { ts: "09:11:52", level: "info", text: "Compiling servicepilot v1.0.17" },
      { ts: "09:12:10", level: "ok", text: "Finished `dev` profile in 18.2s" },
      { ts: "09:12:10", level: "info", text: "listening on 0.0.0.0:9575" },
    ],
  },
  {
    id: "backend",
    title: "backend",
    cwd: "F:\\works\\demo\\rust-client\\server",
    lines: [
      { ts: "09:10:02", level: "cmd", text: "$ java -jar app.jar" },
      { ts: "09:10:04", level: "err", text: "Exception: Address already in use: 9575" },
      { ts: "09:10:04", level: "err", text: "Process exited with code 101" },
    ],
  },
]);

const termAction = (t: Terminal, action: "start" | "stop" | "restart") => {
  if (action === "stop") {
    statusMap[t.id] = "stopped";
    t.lines.push({ ts: now(), level: "warn", text: "^C  进程已终止" });
    return;
  }
  statusMap[t.id] = "running";
  t.lines.push({ ts: now(), level: "cmd", text: action === "restart" ? "$ 重启中…" : "$ 启动中…" });
  t.lines.push({ ts: now(), level: "ok", text: action === "restart" ? "已重启，监听端口就绪" : "启动成功" });
};
</script>

<style>
/* ===== 全局：去默认边距 + 极细低透明滚动条（可按需迁移到全局样式表） ===== */
html, body, #app { margin: 0; height: 100%; overflow: hidden; }
* { scrollbar-width: thin; scrollbar-color: rgba(22, 119, 255, 0.18) transparent; }
*::-webkit-scrollbar { width: 6px; height: 6px; }
*::-webkit-scrollbar-track { background: transparent; }
*::-webkit-scrollbar-thumb { background: rgba(22, 119, 255, 0.18); border-radius: 3px; }
*::-webkit-scrollbar-thumb:hover { background: rgba(22, 119, 255, 0.36); }
</style>

<style scoped>
/* ============================================================
   1. 科技感底层：冷灰底 + 极淡点阵 + 48px 微网格 + 左上角冷光
   ============================================================ */
.shell {
  --bg: #f0f2f5;
  --surface: #ffffff;
  --term: #0d1117;
  --line: #e5e7eb;
  --primary: #1677ff;
  --ok: #52c41a;
  --warn: #ff9a2e;
  --err: #f53f3f;
  --idle: #86909c;

  position: relative;
  height: 100vh;
  box-sizing: border-box;
  padding: 8px;
  display: grid;
  grid-template-columns: 240px minmax(0, 1fr) 400px;
  grid-template-rows: 32px minmax(0, 1fr);
  gap: 8px;
  overflow: hidden;
  font-size: 12px;
  line-height: 1.5;
  color: #1f2329;
  font-family: -apple-system, "Segoe UI", "Microsoft YaHei UI", sans-serif;
  background-color: var(--bg);
  /* 层叠：冷光晕 → 1px 点阵(16px) → 48px 微网格线 */
  background-image:
    radial-gradient(600px 280px at 0 0, rgba(22, 119, 255, 0.10), transparent 70%),
    radial-gradient(circle, rgba(22, 119, 255, 0.14) 1px, transparent 1.2px),
    linear-gradient(rgba(22, 119, 255, 0.05) 1px, transparent 1px),
    linear-gradient(90deg, rgba(22, 119, 255, 0.05) 1px, transparent 1px);
  background-size: 100% 100%, 16px 16px, 48px 48px, 48px 48px;
  background-position: 0 0, 0 0, -1px -1px, -1px -1px;
}

.mono { font-family: ui-monospace, Consolas, "SF Mono", Menlo, monospace; }
.spacer { flex: 1; }

/* ============================================================
   2. 悬浮面板：白面 + 1px 浅灰切割 + 微弱漫反射双层阴影
   ============================================================ */
.panel {
  box-sizing: border-box; /* 宽度含 1px 边框，保证 240 / 400 严格对齐网格列 */
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: 4px;
  /* 第一层贴地接触阴影，第二层大半径低透明漫反射 → 玻璃/金属悬浮感 */
  box-shadow:
    0 1px 2px rgba(17, 24, 39, 0.04),
    0 6px 16px -4px rgba(17, 24, 39, 0.08);
}

/* ============================================================
   3. 顶部导航栏：独立浮层，Logo + 浏览器式标签
   ============================================================ */
.topbar {
  grid-column: 1 / -1;
  box-sizing: border-box;
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 0 10px;
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: 4px;
  box-shadow: 0 1px 2px rgba(17, 24, 39, 0.04), 0 6px 16px -4px rgba(17, 24, 39, 0.08);
}
.brand { display: flex; align-items: center; gap: 6px; flex: none; }
.logo { filter: drop-shadow(0 0 4px rgba(22, 119, 255, 0.5)); }
.app-name { font-weight: 600; letter-spacing: 0.2px; }
.app-ver { color: var(--idle); font-size: 11px; }
.top-actions { flex: none; display: flex; gap: 4px; }

/* --- Arco Tabs → 浏览器式紧凑标签 --- */
.tabs { flex: 1; min-width: 0; }
.tabs :deep(.arco-tabs-nav) {
  height: 26px;
  margin: 3px 0;
  padding: 0 4px;
  background: #f7f8fa;
  border: 1px solid var(--line);
  border-radius: 4px;
}
.tabs :deep(.arco-tabs-nav-tab) { height: 24px; }
.tabs :deep(.arco-tabs-nav-tab-list) { height: 24px; }
.tabs :deep(.arco-tabs-tab) {
  margin: 1px 2px;
  padding: 0 10px;
  font-size: 12px;
  line-height: 22px;
  border-radius: 3px;
  color: #4e5969;
}
.tabs :deep(.arco-tabs-tab:hover) { background: #eef2f7; color: #1f2329; }
.tabs :deep(.arco-tabs-tab-active) {
  background: #fff;
  color: var(--primary);
  font-weight: 500;
  /* 选中项：1px 描边 + 极弱科技蓝辉光 */
  box-shadow: 0 0 0 1px var(--line), 0 0 8px rgba(22, 119, 255, 0.28);
}
.tabs :deep(.arco-tabs-nav-ink),
.tabs :deep(.arco-tabs-nav-extra),
.tabs :deep(.arco-tabs-content) { display: none; }

/* ============================================================
   4. 左侧边栏：快捷操作 + 项目树
   ============================================================ */
.side { width: 240px; }
.side-actions {
  flex: none;
  display: flex;
  gap: 4px;
  padding: 8px;
  border-bottom: 1px solid var(--line);
}
.tree { flex: 1; min-height: 0; padding: 4px; }
.proj-row,
.svc-row {
  display: flex;
  align-items: center;
  gap: 4px;
  height: 24px;
  padding: 0 6px;
  border-radius: 3px;
  cursor: default;
  white-space: nowrap;
}
.proj-row { font-weight: 600; }
.proj-row:hover, .svc-row:hover { background: #f2f3f5; }
.proj-row.active { background: rgba(22, 119, 255, 0.08); color: var(--primary); }
.caret { width: 12px; color: var(--idle); font-size: 10px; }
.proj-name { overflow: hidden; text-overflow: ellipsis; }
.proj-id { margin-left: auto; color: var(--idle); font-size: 11px; font-family: ui-monospace, Consolas, monospace; }
.svc-row { padding-left: 24px; }
.dot { width: 6px; height: 6px; border-radius: 50%; flex: none; background: var(--idle); }
.dot.running { background: var(--ok); box-shadow: 0 0 4px rgba(82, 196, 26, 0.6); }
.dot.exited { background: var(--err); }
.svc-id { color: #1f2329; }
.svc-name { color: var(--idle); font-size: 11px; }
.svc-state { margin-left: auto; font-size: 11px; color: var(--idle); }
.svc-state.running { color: var(--ok); }
.svc-state.exited { color: var(--err); }
.side-foot {
  flex: none;
  display: flex;
  justify-content: space-between;
  padding: 6px 8px;
  border-top: 1px solid var(--line);
  color: var(--idle);
  font-size: 11px;
}
.foot-ok { color: var(--ok); }

/* ============================================================
   5. 中间操作区：两张卡片，严格 1px 切割，独立滚动
   ============================================================ */
.main { gap: 0; }
.card { display: flex; flex-direction: column; min-height: 0; }
.history { flex: 0 0 42%; border-bottom: 1px solid var(--line); }
.changes { flex: 1; }
.card-head {
  flex: none;
  display: flex;
  align-items: center;
  gap: 8px;
  height: 32px;
  padding: 0 8px 0 12px;
  border-bottom: 1px solid var(--line);
  background: #fafbfc;
}
.card-title { font-weight: 600; }
.card-meta { color: var(--idle); font-size: 11px; }
.card-body { flex: 1; min-height: 0; padding: 4px; overflow: auto; }
.card-foot {
  flex: none;
  display: flex;
  gap: 4px;
  padding: 8px;
  border-top: 1px solid var(--line);
}

.commit {
  display: grid;
  grid-template-columns: 72px minmax(0, 1fr) 72px 112px;
  gap: 8px;
  align-items: center;
  height: 26px;
  padding: 0 8px;
  border-radius: 3px;
}
.commit:hover { background: #f7f8fa; }
.hash { color: var(--primary); font-family: ui-monospace, Consolas, monospace; }
.msg { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.author { color: #4e5969; }
.time { color: var(--idle); text-align: right; font-variant-numeric: tabular-nums; }

.chg-row { display: flex; width: 100%; height: 24px; border-radius: 3px; padding: 0 8px; }
.chg-row:hover { background: #f7f8fa; }
.chg-row :deep(.arco-checkbox-label) { display: flex; align-items: center; gap: 8px; min-width: 0; font-size: 12px; }
.chg-row :deep(.arco-checkbox-icon) { border-radius: 2px; }
.chg-status { width: 12px; font-weight: 700; font-family: ui-monospace, Consolas, monospace; }
.st-m { color: var(--warn); } .st-a { color: var(--ok); } .st-d { color: var(--err); } .st-q { color: var(--primary); } .st-r { color: #722ed1; }
.chg-path { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

/* ============================================================
   6. 右侧控制台：深黑显示器 + 内阴影边框 + 等宽彩色日志
   ============================================================ */
.console {
  width: 400px;
  background: #161b22;
  border-color: #30363d;
  gap: 8px;
  padding: 8px;
  overflow-y: auto;
  box-shadow:
    0 1px 2px rgba(0, 0, 0, 0.3),
    0 8px 20px -6px rgba(0, 0, 0, 0.45);
}
.term {
  flex: none;
  display: flex;
  flex-direction: column;
  border: 1px solid #30363d;
  border-radius: 4px;
  overflow: hidden;
  background: var(--term);
}
.term-head {
  flex: none;
  display: flex;
  align-items: center;
  gap: 6px;
  height: 28px;
  padding: 0 6px 0 8px;
  white-space: nowrap;
  background: #161b22;
  border-bottom: 1px solid #30363d;
  color: #c9d1d9;
}
.term-title { flex: none; font-weight: 600; font-size: 12px; white-space: nowrap; }
.term-cwd { flex: 1; min-width: 0; color: #6e7681; font-size: 11px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.term-tag { flex: none; font-size: 11px; line-height: 16px; padding: 0 6px; border-radius: 2px; border: 1px solid transparent; }
.term-tag :deep(.arco-tag-value) { display: inline-flex; align-items: center; gap: 4px; }
/* 状态徽标：深色面板上用“描边 + 浅染色”而非实底 */
.term-tag.st-running { background: rgba(82, 196, 26, 0.12); border-color: rgba(82, 196, 26, 0.4); color: #7ee26b; }
.term-tag.st-stopped { background: rgba(134, 144, 156, 0.12); border-color: rgba(134, 144, 156, 0.4); color: #a9b1bb; }
.term-tag.st-exited { background: rgba(245, 63, 63, 0.12); border-color: rgba(245, 63, 63, 0.4); color: #ff7a7a; }
.ghost-btn {
  flex: none;
  height: 20px;
  padding: 0 8px;
  font-size: 11px;
  font-family: inherit;
  color: #c9d1d9;
  background: #21262d;
  border: 1px solid #30363d;
  border-radius: 3px;
  cursor: pointer;
  transition: background 0.12s, border-color 0.12s;
}
.ghost-btn:hover:not(:disabled) { background: #30363d; border-color: #484f58; }
.ghost-btn.danger:hover:not(:disabled) { color: #ff7a7a; border-color: rgba(245, 63, 63, 0.5); }
.ghost-btn:disabled { opacity: 0.35; cursor: not-allowed; }

/* 终端主体：显示器厚度感 = 顶部 1px 高光 + 内侧 1px 暗边内阴影 */
.term-body {
  height: 120px;
  padding: 6px 8px;
  overflow: auto;
  background: var(--term);
  color: #c9d1d9;
  font-family: ui-monospace, Consolas, monospace;
  font-size: 11.5px;
  line-height: 1.6;
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.04),
    inset 0 0 0 1px rgba(0, 0, 0, 0.6);
}
.log-line { display: flex; gap: 8px; white-space: pre-wrap; word-break: break-all; }
.ts { flex: none; color: #58a6ff; opacity: 0.8; }
.lvl.cmd { color: #d2a8ff; }
.lvl.info { color: #8b949e; }
.lvl.ok { color: #7ee26b; }
.lvl.warn { color: #e3b341; }
.lvl.err { color: #ff7b72; }
/* 深色区滚动条：反白低透明 */
.term-body::-webkit-scrollbar-thumb { background: rgba(255, 255, 255, 0.08); }
.term-body::-webkit-scrollbar-thumb:hover { background: rgba(255, 255, 255, 0.18); }

/* ============================================================
   7. Arco 全局紧凑化：去臃肿内边距、圆角 2–3px
   ============================================================ */
.shell :deep(.arco-btn) { border-radius: 3px; font-size: 12px; }
.shell :deep(.arco-btn-size-mini) { height: 24px; padding: 0 8px; }
.shell :deep(.arco-input-wrapper) { border-radius: 3px; }
.shell :deep(.arco-input-size-mini) { font-size: 12px; }
.shell :deep(.arco-checkbox) { font-size: 12px; }
</style>
