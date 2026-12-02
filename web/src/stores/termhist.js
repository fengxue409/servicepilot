/* 终端命令历史（全局，跨会话/跨应用重启）：频次 + 近因，localStorage 持久化。
   独立模块：term.js（执行记录）与 TermPanel.vue（建议标签展示）共用同一份 Map。 */

export const CMDHIST_KEY = "sp_term_cmdhist_v1";
export const CMDHIST_MAX = 500;
// 冷启动内置常用命令（评分低于任何用户历史，仅历史不足时可见）
export const COMMON_CMDS = [
  "npm run dev", "npm install", "npm run build", "git status", "git pull",
  "git push", "git add .", "git commit", "cargo build", "cargo run",
  "cargo tauri dev", "dir", "python --version", "pip install",
];

export const CMDHIST = (() => {
  try { return new Map(JSON.parse(localStorage.getItem(CMDHIST_KEY) || "[]")); }
  catch { return new Map(); }
})();

function saveCmdHist() {
  try { localStorage.setItem(CMDHIST_KEY, JSON.stringify([...CMDHIST])); } catch { /* 忽略 */ }
}

// 记录一条命令执行（全局）：频次 +1、刷新最近使用时间
export function recordCmd(cmd) {
  const cur = CMDHIST.get(cmd) || { count: 0, last: 0 };
  cur.count += 1;
  cur.last = Date.now();
  CMDHIST.delete(cmd); // Map 保插入序：重新插入 = 最近使用沉底
  CMDHIST.set(cmd, cur);
  while (CMDHIST.size > CMDHIST_MAX) CMDHIST.delete(CMDHIST.keys().next().value);
  saveCmdHist();
}

// 热度评分：频次 × 近因衰减（半衰期 7 天）
export function cmdHeat(entry) {
  const days = (Date.now() - entry.last) / 86400000;
  return entry.count * Math.pow(0.5, days / 7);
}
