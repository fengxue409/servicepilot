/* 格式化与展示辅助（纯函数） */

export function fmtUptime(secs) {
  const s = Math.max(0, secs);
  if (s >= 86400)
    return `${Math.floor(s / 86400)}d ${String(Math.floor((s % 86400) / 3600)).padStart(2, "0")}:${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
  if (s >= 3600)
    return `${String(Math.floor(s / 3600)).padStart(2, "0")}:${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

// git: 2026-10-19T14:50:00+08:00 / svn: 2026-10-18T03:15:22.000000Z → 2026-10-19 14:50
export function fmtDate(iso) {
  return (iso || "").replace("T", " ").slice(0, 16);
}

export function fmtSize(n) {
  if (n == null) return "—";
  if (n < 1024) return `${n} B`;
  if (n < 1048576) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1048576).toFixed(1)} MB`;
}

/* 左下角更新面板视图模型（纯函数）：
   - 已暂存：deferred → 下次启动生效提示；否则 → 下载完成重启提示
   - 下载/解压中：显示进度条（total 未知时 pct=null 走不确定态）
   - 其他：null（不显示面板） */
export function updPanelState({ stagedVer, deferred, busy, latest, progress }) {
  if (stagedVer) {
    return deferred
      ? { kind: "deferred", ver: stagedVer, title: `v${stagedVer} 将在下次启动时生效` }
      : { kind: "ready", ver: stagedVer, title: `新版本 v${stagedVer} 已下载完成` };
  }
  const p = progress || {};
  const active = p.phase === "download" || p.phase === "extract";
  if (!active && !busy) return null;
  const ver = latest ? ` v${latest}` : "";
  const src = p.source ? ` · ${p.source}` : "";
  if (p.phase === "extract") {
    return { kind: "downloading", phase: "extract", title: `正在解压新版本${ver}…`, pct: null, sub: `安装包下载完成，正在解压${src}` };
  }
  const total = Number(p.total) || 0;
  const got = Number(p.downloaded) || 0;
  const pct = total > 0 ? Math.min(100, Math.round((got / total) * 100)) : null;
  const sub = pct !== null
    ? `${fmtSize(got)} / ${fmtSize(total)}${src}`
    : got > 0 ? `已下载 ${fmtSize(got)}${src}` : "正在连接更新源…";
  return { kind: "downloading", phase: "download", title: `正在下载新版本${ver}`, pct, sub };
}

export function fmtMtime(sec) {
  if (sec == null) return "—";
  const d = new Date(sec * 1000);
  const p2 = (x) => String(x).padStart(2, "0");
  const md = `${p2(d.getMonth() + 1)}-${p2(d.getDate())}`;
  const hm = `${p2(d.getHours())}:${p2(d.getMinutes())}`;
  return d.getFullYear() === new Date().getFullYear() ? `${md} ${hm}` : `${d.getFullYear()}-${md}`;
}

export function fmtHistTs(rfc3339) {
  const d = new Date(rfc3339);
  return isNaN(d) ? rfc3339 : d.toLocaleTimeString("zh-CN", { hour12: false });
}

export function escapeHtml(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

/* 服务状态展示（进行中阶段优先） */
export const PHASE_TEXT = { building: "构建中", starting: "启动中" };

export function rowPhase(r) {
  return r && PHASE_TEXT[r.phase] ? r.phase : null;
}

export function isStartCmd(cmd) {
  return cmd === "svc_start" || cmd === "svc_start_nobuild" || cmd === "svc_restart" || cmd === "svc_restart_nobuild" || cmd === "svc_build_full";
}

export function stateText(row) {
  const ph = rowPhase(row);
  if (ph) return PHASE_TEXT[ph];
  if (row.state === "running") return "运行中";
  if (row.state === "exited") return `已退出${row.exit_code != null ? `(${row.exit_code})` : ""}`;
  return "已停止";
}

export function stateClsOf(row) {
  return rowPhase(row) || (row.state === "running" ? "running" : row.state === "exited" ? "exited" : "stopped");
}

/* 变更操作徽标样式类 */
export function chgActCls(action) {
  const map = { M: "m", A: "a", D: "d", R: "r", C: "c", "!": "x", "~": "x", X: "x" };
  return "act-" + (map[action] || "u");
}
