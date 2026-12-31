/* 纯函数单测：node tests/run.mjs
   覆盖：webpack 进度折叠、日志级别判定、ANSI 解析、模糊匹配 */
import { spCollapseLines } from "../src/lib/logcollapse.js";
import { spLineClass } from "../src/lib/loglevel.js";
import { ansiToTokens, ansiHasVisible } from "../src/lib/ansi.js";
import { fuzzyScore } from "../src/lib/fuzzy.js";
import { stateText, fmtUptime, updPanelState } from "../src/lib/format.js";

let pass = 0, fail = 0;
function eq(name, actual, expected) {
  const a = JSON.stringify(actual), e = JSON.stringify(expected);
  if (a === e) { pass++; }
  else { fail++; console.error(`✗ ${name}\n  期望: ${e}\n  实际: ${a}`); }
}

// ---- webpack 进度折叠 ----
{
  const { items, inProgress } = spCollapseLines(
    ["[webpack.Progress] 10% setup", "normal line", "[webpack.Progress] 89% emit"], false);
  eq("折叠:连续进度合并为一条", items.length, 3);
  eq("折叠:进度摘要剥离标记", items[0], { kind: "progress", text: "10% setup" });
  eq("折叠:普通行原样", items[1], { kind: "text", text: "normal line" });
  eq("折叠:末尾进度态", inProgress, true);
  const { items: items2 } = spCollapseLines(["[webpack.Progress] 92%"], true);
  eq("折叠:跨批次继续", items2.length, 1);
}

// ---- 日志级别 ----
eq("级别:ERROR 字段标红", spLineClass("[main] ERROR boom"), "log-line err");
eq("级别:WARN 字段琥珀", spLineClass("2026-01-01 WARN something"), "log-line warn");
eq("级别:INFO 不判色", spLineClass("INFO all good"), "log-line");
eq("级别:正文 error 不误判 INFO", spLineClass("DEBUG done, 0 errors"), "log-line");
eq("兜底:无级别字段含 ERROR", spLineClass("java.lang.Exception: boom"), "log-line err");
eq("兜底:普通行", spLineClass("hello world"), "log-line");

// ---- ANSI ----
{
  const toks = ansiToTokens("\x1b[32mOK\x1b[0m plain");
  eq("ANSI:token 数", toks.length, 2);
  eq("ANSI:绿色 token", toks[0].t + toks[0].s.includes("rgb(35, 209, 139)"), "OKtrue");
  eq("ANSI:复位后无样式", toks[1].s, "");
  eq("ANSI:纯转义不可见", ansiHasVisible("\x1b[0m"), false);
  eq("ANSI:空格算可见", ansiHasVisible(" "), true);
  const t256 = ansiToTokens("\x1b[38;5;196mX");
  // 196=纯红 rgb(255,0,0)，无背景且亮度 <120 → 可读性钳制等比提亮（与原版行为一致）
  eq("ANSI:256 色解析", t256[0].s.includes("rgb(360, 0, 0)"), true);
}
function ansi256_not_needed() {}

// ---- 模糊匹配 ----
eq("模糊:前缀", fuzzyScore("npm", "npm run dev") === 100, true);
eq("模糊:子串", fuzzyScore("run", "npm run dev") === 60, true);
eq("模糊:子序列", fuzzyScore("nrd", "npm run dev") >= 30, true);
eq("模糊:不命中", fuzzyScore("zzz", "npm run dev"), -1);

// ---- 状态文本 ----
eq("状态:运行中", stateText({ state: "running" }), "运行中");
eq("状态:已退出含码", stateText({ state: "exited", exit_code: 1 }), "已退出(1)");
eq("状态:构建中", stateText({ state: "stopped", phase: "building" }), "构建中");
eq("时长:hh:mm:ss", fmtUptime(3661), "01:01:01");

// ---- 左下角更新面板视图模型 ----
{
  const base = { stagedVer: null, deferred: false, busy: false, latest: "1.0.24", progress: null };
  eq("更新面板:空闲不显示", updPanelState({ ...base, progress: { phase: "idle" } }), null);
  const dl = updPanelState({ ...base, busy: true, progress: { phase: "download", downloaded: 26214400, total: 52428800, source: "官方 GitHub" } });
  eq("更新面板:下载中标题", dl.title, "正在下载新版本 v1.0.24");
  eq("更新面板:下载中百分比", dl.pct, 50);
  eq("更新面板:下载中明细", dl.sub, "25.0 MB / 50.0 MB · 官方 GitHub");
  const dlUnknown = updPanelState({ ...base, busy: true, progress: { phase: "download", downloaded: 1048576, total: 0, source: "" } });
  eq("更新面板:总大小未知走不确定态", dlUnknown.pct, null);
  eq("更新面板:总大小未知明细", dlUnknown.sub, "已下载 1.0 MB");
  const ext = updPanelState({ ...base, busy: true, progress: { phase: "extract", downloaded: 0, total: 0, source: "官方 GitHub" } });
  eq("更新面板:解压阶段", ext.phase, "extract");
  const busyOnly = updPanelState({ ...base, busy: true, progress: null });
  eq("更新面板:刚触发尚无进度", busyOnly.kind, "downloading");
  eq("更新面板:刚触发百分比", busyOnly.pct, null);
  const ready = updPanelState({ ...base, stagedVer: "1.0.24" });
  eq("更新面板:下载完成提示重启", [ready.kind, ready.title], ["ready", "新版本 v1.0.24 已下载完成"]);
  const def = updPanelState({ ...base, stagedVer: "1.0.24", deferred: true });
  eq("更新面板:取消后提示下次启动生效", [def.kind, def.title], ["deferred", "v1.0.24 将在下次启动时生效"]);
}

// ---- 常用命令安全收录 ----
import { isSafeCmd } from "../src/stores/termhist.js";
eq("安全:git status", isSafeCmd("git status"), true);
eq("安全:npm run dev", isSafeCmd("npm run dev"), true);
eq("安全:code .（VS Code CLI）", isSafeCmd("code ."), true);
eq("安全:dir 前后空白", isSafeCmd("  dir  "), true);
eq("安全:ipconfig 收录（正常执行即历史）", isSafeCmd("ipconfig"), true);
eq("安全:ipconfig /flushdns 收录", isSafeCmd("ipconfig /flushdns"), true);
eq("安全:netstat -ano 收录", isSafeCmd("netstat -ano"), true);
eq("危险:Format-Volume 不收录", isSafeCmd("Format-Volume C"), false);
eq("危险:rm -rf 不收录", isSafeCmd("rm -rf /"), false);
eq("危险:git push --force 不收录", isSafeCmd("git push --force"), false);
eq("危险:git reset --hard 不收录", isSafeCmd("git reset --hard HEAD~1"), false);
eq("危险:复合命令不收录", isSafeCmd("echo hi && Format-Volume C"), false);
eq("危险:管道/重定向不收录", isSafeCmd("type a.txt > b.txt"), false);
eq("危险:卸载类不收录", isSafeCmd("pip uninstall numpy"), false);
eq("危险:关机类不收录", isSafeCmd("shutdown /s /t 0"), false);

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
