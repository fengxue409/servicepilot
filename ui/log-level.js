/* 日志级别判定与着色 —— 纯函数集（无 DOM 依赖，可被 node 单测直接加载）。
   规则：级别字段优先，消息内容不覆盖级别。
   1) 行首 80 字符窗口内出现「字段形态」的级别标记（两侧为分隔符）时，
      由最左边的级别字段决定整行颜色：DEBUG/TRACE/INFO/NOTICE → 普通色，
      WARN/WARNING → 琥珀，ERROR/ERR/FATAL/CRITICAL → 红。
      —— 消息正文里再出现 "error"/"失败" 等词也不改判（修复 debug 行被标红）。
   2) 无级别字段的行才走保守关键词兜底（大小写敏感 + 词边界），
      避免普通 print 输出里的 "0 errors"/"don't panic" 被误判成错误。 */

const SP_ERR_RE = /ERROR|FATAL|Traceback|Exception|panicked|失败/;
const SP_WARN_RE = /\bWARN(?:ING)?\b|警告/;
const SP_OK_RE = /\bDONE\b|\bsuccess\b|\bStarted\b|App running|编译/;

// 级别字段：前一字符须是分隔符（行首/空格/中括号/竖线/冒号/逗号/横杠/叹号等），
// 后一字符须是分隔符或行尾（拦住 "information" 里的 info、"/info" 这类词中形态）
const SP_LEVEL_FIELD =
  /(^|[\s[({>|:;,!\-])(TRACE|DEBUG|INFO|NOTICE|WARN|WARNING|ERROR|ERR|FATAL|CRITICAL|CRIT)(?=$|[\s\])}>|:;,!\-])/i;

/// 级别字段窗口：级别标记几乎总在消息之前（时间戳/进程名之后），扫前 80 字符足够；
/// 更靠后的 "error" 属于消息正文，不参与判定
const SP_LEVEL_WINDOW = 80;

function spLineClass(line) {
  const head = String(line).slice(0, SP_LEVEL_WINDOW);
  const m = head.match(SP_LEVEL_FIELD);
  if (m) {
    const lv = m[2].toUpperCase();
    if (lv === "ERROR" || lv === "ERR" || lv === "FATAL" || lv === "CRITICAL" || lv === "CRIT") {
      return "log-line err";
    }
    if (lv === "WARN" || lv === "WARNING") return "log-line warn";
    return "log-line"; // TRACE/DEBUG/INFO/NOTICE：级别即真相，消息内容不再参与判色
  }
  // 无级别字段：保守兜底（大小写敏感，正词形态才判）
  if (SP_ERR_RE.test(line)) return "log-line err";
  if (SP_WARN_RE.test(line)) return "log-line warn";
  if (SP_OK_RE.test(line)) return "log-line ok";
  return "log-line";
}

if (typeof module !== "undefined" && module.exports) {
  module.exports = { spLineClass, SP_LEVEL_FIELD, SP_LEVEL_WINDOW };
}
