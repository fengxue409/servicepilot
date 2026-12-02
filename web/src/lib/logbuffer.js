/* 日志缓冲：服务页主日志与项目页日志卡共用的增量缓冲模型（纯逻辑）
   行项 = { kind:"text"|"progress", text, cls }；上限裁剪最旧行。 */
import { spCollapseLines } from "./logcollapse.js";
import { spLineClass } from "./loglevel.js";

export function createLogBuffer(maxNodes = 4000) {
  return {
    lines: [],            // 渲染行（Vue shallowRef 包裹）
    count: 0,             // 有效行计数（清屏复位用）
    lastWasProgress: false,
    offset: 0,
    autoscroll: true,
    maxNodes,
  };
}

/// 追加一批原始日志行到缓冲；返回本次是否有清屏重置（轮转）
export function appendLogLines(buf, rawLines, { tail } = {}) {
  let src = rawLines;
  if (tail) src = rawLines.slice(-200); // 整读时只展示最后 200 行
  const { items, inProgress } = spCollapseLines(src, buf.lastWasProgress);
  buf.lastWasProgress = inProgress;
  for (const it of items) {
    if (it.kind === "progress") {
      const last = buf.lines[buf.lines.length - 1];
      if (buf.lastWasProgress && last && last.kind === "progress") {
        last.text = "⏳ " + it.text; // 原位刷新
      } else {
        buf.lines.push({ kind: "progress", text: "⏳ " + it.text, cls: "log-line progress" });
        buf.count++;
      }
    } else {
      buf.lines.push({ kind: "text", text: it.text, cls: spLineClass(it.text) });
      buf.count++;
    }
  }
  while (buf.lines.length > buf.maxNodes) buf.lines.shift();
}

/// 清屏（仅显示，offset 与文件不动）
export function clearLogView(buf) {
  buf.lines.length = 0;
  buf.count = 0;
  buf.lastWasProgress = false;
}
