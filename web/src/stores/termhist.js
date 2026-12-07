/* 终端命令历史（全局，跨会话/跨应用重启）：频次 + 近因，localStorage 持久化。
   独立模块：term.js（执行记录）与 TermPanel.vue（建议标签展示）共用同一份 Map。
   收录口径：正常执行成功（退出码 0，由 term.js 在 running→stopped 迁移时判定）
   的命令一律记录（即用户的历史命令）；仅排除危险命令与复合/管道/重定向命令。 */

export const CMDHIST_KEY = "sp_term_cmdhist_v1";
export const CMDHIST_MAX = 500;

// 黑名单模式：命中即不收录（破坏性/危险操作，即使执行成功也不进历史）
const UNSAFE_RE = new RegExp(
  "\\b(rm|rmdir|del|erase|rd|remove-item|ri|remove-appxpackage|format|format-volume|diskpart|" +
  "shutdown|restart-computer|stop-process|stop-service|stop-computer|kill|taskkill|pkill|" +
  "dd|mkfs|fdisk|attrib|reg|regedit|reg-delete|cipher|diskclean|cleanmgr|" +
  "dism|bcdedit|vssadmin|wevtutil|sc-delete|" +
  "reset|clean|push\\s+--force|push\\s+-f|push\\s+--delete|branch\\s+-[dD]|" +
  "checkout\\s+--|restore|rebase|filter-branch|" +
  "uninstall|publish|unlink|remove\\s|rm\\s|prune)" ,
  "i",
);

// 是否可收录进历史：正常执行成功的单条命令；拒绝复合/重定向/空命令与超长输入
export function isSafeCmd(cmd) {
  const t = String(cmd || "").trim();
  if (!t || t.length > 200) return false;
  if (/[\r\n&|;`<>]/.test(t)) return false; // 复合命令、管道、重定向不收录
  return !UNSAFE_RE.test(t);
}

// 内置命令快捷清单（安全、常规开发操作），空输入 Tab / 前缀匹配时提供快捷选择
export const BUILTIN_CMDS = [
  { cmd: "dir", desc: "列出目录内容" },
  { cmd: "cd ..", desc: "返回上级目录" },
  { cmd: "cls", desc: "清屏（CMD）" },
  { cmd: "clear", desc: "清屏（Bash）" },
  { cmd: "node --version", desc: "查看 Node 版本" },
  { cmd: "npm install", desc: "安装项目依赖" },
  { cmd: "npm run dev", desc: "启动开发服务器" },
  { cmd: "npm run build", desc: "构建生产产物" },
  { cmd: "pnpm install", desc: "安装依赖（pnpm）" },
  { cmd: "git status", desc: "查看工作区状态" },
  { cmd: "git pull", desc: "拉取远端更新" },
  { cmd: "git push", desc: "推送本地提交" },
  { cmd: "git add .", desc: "暂存全部改动" },
  { cmd: "git commit", desc: "提交暂存改动" },
  { cmd: "git log --oneline -10", desc: "最近 10 条提交" },
  { cmd: "cargo build", desc: "编译 Rust 项目" },
  { cmd: "cargo run", desc: "编译并运行" },
  { cmd: "cargo tauri dev", desc: "Tauri 开发模式" },
  { cmd: "python --version", desc: "查看 Python 版本" },
  { cmd: "pip install", desc: "安装 Python 包" },
];

function saveCmdHist(m) {
  try { localStorage.setItem(CMDHIST_KEY, JSON.stringify([...m])); } catch { /* 隐私模式等：忽略 */ }
}

export const CMDHIST = (() => {
  let m;
  try { m = new Map(JSON.parse(localStorage.getItem(CMDHIST_KEY) || "[]")); }
  catch { m = new Map(); }
  // 迁移清洗：旧版本可能已把任意命令记录为常用，加载时按安全规则过滤并落盘
  let dirty = false;
  for (const k of [...m.keys()]) {
    if (!isSafeCmd(k)) { m.delete(k); dirty = true; }
  }
  if (dirty) saveCmdHist(m);
  return m;
})();

// 记录一条命令执行（全局）：频次 +1、刷新最近使用时间；非安全命令不收录
export function recordCmd(cmd) {
  if (!isSafeCmd(cmd)) return;
  const cur = CMDHIST.get(cmd) || { count: 0, last: 0 };
  cur.count += 1;
  cur.last = Date.now();
  CMDHIST.delete(cmd); // Map 保插入序：重新插入 = 最近使用沉底
  CMDHIST.set(cmd, cur);
  while (CMDHIST.size > CMDHIST_MAX) CMDHIST.delete(CMDHIST.keys().next().value);
  saveCmdHist(CMDHIST);
}

// 热度评分：频次 × 近因衰减（半衰期 7 天）
export function cmdHeat(entry) {
  const days = (Date.now() - entry.last) / 86400000;
  return entry.count * Math.pow(0.5, days / 7);
}
