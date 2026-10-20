// 日志级别判定单测：直接加载 ui/log-level.js 真代码
const assert = require("assert");
const { spLineClass } = require("../ui/log-level.js");

const ERR = "log-line err", WARN = "log-line warn", OK = "log-line ok", PLAIN = "log-line";

// 1) 级别字段优先：消息内容里的 error/失败 不改判（修复：debug 行被标红）
assert.strictEqual(spLineClass("2026-10-20 21:00:00,123 - root - DEBUG - 连接失败，重试第 1 次"), PLAIN);
assert.strictEqual(spLineClass("2026-10-20 21:00:00,123 - root - DEBUG - load config error handling path"), PLAIN);
assert.strictEqual(spLineClass("[DEBUG] root: 检查 Exception 钩子是否注册"), PLAIN);
assert.strictEqual(spLineClass("DEBUG:__main__:started worker"), PLAIN);
assert.strictEqual(spLineClass("21:00:00.123 [main] DEBUG c.x.Foo - message with failure"), PLAIN);
assert.strictEqual(spLineClass("INFO:     127.0.0.1:5000 - \"GET /api/info\" 200 OK"), PLAIN);
assert.strictEqual(spLineClass("trace: step 1 done"), PLAIN, "trace 小写字段也算级别");

// 2) 级别字段 → 各级别正色
assert.strictEqual(spLineClass("2026-10-20 21:00:00,123 - root - ERROR - boom"), ERR);
assert.strictEqual(spLineClass("[ERROR] 2026-10-20 db unreachable"), ERR);
assert.strictEqual(spLineClass("npm ERR! code ELIFECYCLE"), ERR, "npm ERR! 形态");
assert.strictEqual(spLineClass("2026-10-20 21:00:00,123 - root - WARNING - slow query"), WARN);
assert.strictEqual(spLineClass("npm WARN deprecated old-pkg@1.0.0"), WARN);
assert.strictEqual(spLineClass("ERROR: 500 internal"), ERR);

// 3) 最左级别字段胜出：DEBUG 行内正文出现 ERROR 字样仍按 DEBUG
assert.strictEqual(spLineClass("DEBUG - compare ERROR level tokens"), PLAIN);

// 4) 窗口外正文不参与：超 80 字符后出现的 ERROR 字样不影响 INFO 行
{
  const pad = "INFO x " + "a".repeat(90);
  assert.strictEqual(spLineClass(pad + " ERROR"), PLAIN);
}

// 5) 无级别字段的兜底（大小写敏感）：修复 Python print 误判
assert.strictEqual(spLineClass("0 errors, 3 warnings"), PLAIN, "小写 errors 不再标红");
assert.strictEqual(spLineClass("no exceptions today"), PLAIN, "小写 exceptions 不再标红");
assert.strictEqual(spLineClass("don't panic, all good"), PLAIN, "普通 panic 词不再标红");
assert.strictEqual(spLineClass("operation completed without failure"), PLAIN, "英文 failed 不标红");
assert.strictEqual(spLineClass("Traceback (most recent call last):"), ERR, "堆栈照标红");
assert.strictEqual(spLineClass("java.lang.NullPointerException: x is null"), ERR);
assert.strictEqual(spLineClass("thread 'main' panicked at src/main.rs:2:5:"), ERR);
assert.strictEqual(spLineClass("下载失败：超时"), ERR, "中文「失败」仍是强信号");
assert.strictEqual(spLineClass("警告：磁盘空间不足"), WARN);
assert.strictEqual(spLineClass("DONE in 3.2s"), OK);
assert.strictEqual(spLineClass("build success"), OK);
assert.strictEqual(spLineClass("Started Application in 5.3 seconds"), OK);
assert.strictEqual(spLineClass("编译完成"), OK);
assert.strictEqual(spLineClass("hello world"), PLAIN);

// 6) 词中形态不算字段：information 里的 info、/error 路径
assert.strictEqual(spLineClass("see information below for details"), PLAIN);
assert.strictEqual(spLineClass("GET /error-page returned 404"), PLAIN, "路径里的 error 不是级别字段");

console.log("log-level: all", 30, "asserts passed");
