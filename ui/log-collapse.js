/* webpack 进度行折叠 —— 纯函数集（无 DOM 依赖，可被 node 单测直接加载）。
   约定：连续的 [webpack.Progress] 行在渲染层合并为一条、原位更新摘要文本，
   普通日志行不受影响、照常逐行输出。 */

const SP_PROGRESS_MARK = "[webpack.Progress]";

/// 进度行识别：包含标记即算（容忍杂散前缀）
function spIsProgress(line) {
  return typeof line === "string" && line.includes(SP_PROGRESS_MARK);
}

/// 摘要：剥标记、<s> 杂散前缀与全部控制字符，保留 "89% module assets processing" 形态
function spSummarize(line) {
  let s = String(line);
  const i = s.indexOf(SP_PROGRESS_MARK);
  if (i >= 0) s = s.slice(i + SP_PROGRESS_MARK.length);
  s = s.replace(/^(\s*<s>\s*)+/, "");
  s = s.replace(/[\x00-\x1f\x7f]/g, "");
  return s.trim();
}

/**
 * 折叠一批新行为渲染项：
 * - 连续进度行 → 一条 { kind:"progress", text:摘要 }（保留最后一条）
 * - 其余行 → { kind:"text", text:原行 }
 * prevWasProgress：上一批末尾是否停在进度行上（跨批次继续折叠用）。
 * 返回 items 与新的 inProgress 状态。
 */
function spCollapseLines(lines, prevWasProgress) {
  const items = [];
  let inProgress = !!prevWasProgress;
  for (const line of lines) {
    if (spIsProgress(line)) {
      const text = spSummarize(line);
      const last = items[items.length - 1];
      if (last && last.kind === "progress") {
        last.text = text; // 连续进度：只更新摘要
      } else {
        items.push({ kind: "progress", text });
      }
      inProgress = true;
    } else {
      items.push({ kind: "text", text: line });
      inProgress = false;
    }
  }
  return { items, inProgress };
}

if (typeof module !== "undefined" && module.exports) {
  module.exports = { SP_PROGRESS_MARK, spIsProgress, spSummarize, spCollapseLines };
}
