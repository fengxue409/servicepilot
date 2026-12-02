/* webpack 进度行折叠 —— 纯函数集（与 ui/log-collapse.js 逻辑一致） */

const SP_PROGRESS_MARK = "[webpack.Progress]";

export function spIsProgress(line) {
  return typeof line === "string" && line.includes(SP_PROGRESS_MARK);
}

export function spSummarize(line) {
  let s = String(line);
  const i = s.indexOf(SP_PROGRESS_MARK);
  if (i >= 0) s = s.slice(i + SP_PROGRESS_MARK.length);
  s = s.replace(/^(\s*<s>\s*)+/, "");
  s = s.replace(/[\x00-\x1f\x7f]/g, "");
  return s.trim();
}

export function spCollapseLines(lines, prevWasProgress) {
  const items = [];
  let inProgress = !!prevWasProgress;
  for (const line of lines) {
    if (spIsProgress(line)) {
      const text = spSummarize(line);
      const last = items[items.length - 1];
      if (last && last.kind === "progress") {
        last.text = text;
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
