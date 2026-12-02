/* 日志级别判定与着色 —— 纯函数集（与 ui/log-level.js 逻辑一致）
   规则：级别字段优先，消息内容不覆盖级别。 */

const SP_ERR_RE = /ERROR|FATAL|Traceback|Exception|panicked|失败/;
const SP_WARN_RE = /\bWARN(?:ING)?\b|警告/;
const SP_OK_RE = /\bDONE\b|\bsuccess\b|\bStarted\b|App running|编译/;

const SP_LEVEL_FIELD =
  /(^|[\s[({>|:;,!\-])(TRACE|DEBUG|INFO|NOTICE|WARN|WARNING|ERROR|ERR|FATAL|CRITICAL|CRIT)(?=$|[\s\])}>|:;,!\-])/i;

const SP_LEVEL_WINDOW = 80;

export function spLineClass(line) {
  const head = String(line).slice(0, SP_LEVEL_WINDOW);
  const m = head.match(SP_LEVEL_FIELD);
  if (m) {
    const lv = m[2].toUpperCase();
    if (lv === "ERROR" || lv === "ERR" || lv === "FATAL" || lv === "CRITICAL" || lv === "CRIT") return "log-line err";
    if (lv === "WARN" || lv === "WARNING") return "log-line warn";
    return "log-line";
  }
  if (SP_ERR_RE.test(line)) return "log-line err";
  if (SP_WARN_RE.test(line)) return "log-line warn";
  if (SP_OK_RE.test(line)) return "log-line ok";
  return "log-line";
}
