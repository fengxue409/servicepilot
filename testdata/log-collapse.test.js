// GUI 日志面板折叠逻辑单测：直接加载 ui/log-collapse.js 真代码
const assert = require("assert");
const { spIsProgress, spSummarize, spCollapseLines } = require("../ui/log-collapse.js");

// 1) 识别
assert.strictEqual(spIsProgress("[webpack.Progress] 90% additional chunk assets processing"), true);
assert.strictEqual(spIsProgress("<s>[webpack.Progress] 98% after emitting CopyPlugin"), true);
assert.strictEqual(spIsProgress("INFO  Starting development server..."), false);
assert.strictEqual(spIsProgress("[webpack.Progress]".slice(0, 17)), false, "不完整标记不算");

// 2) 摘要
assert.strictEqual(spSummarize("[webpack.Progress] 90% additional chunk assets processing"), "90% additional chunk assets processing");
assert.strictEqual(spSummarize("<s><s>[webpack.Progress] 98% after emitting"), "98% after emitting");
assert.strictEqual(spSummarize("[webpack.Progress] 45% mod\x08ules\r"), "45% modules");

// 3) 批内折叠：连续进度行 → 1 条，保留最后一条摘要；普通行不受影响
{
  const { items, inProgress } = spCollapseLines(
    [
      "[webpack.Progress] 10% setup",
      "[webpack.Progress] 50% build",
      "INFO server started",
      "[webpack.Progress] 90% chunk assets",
      "[webpack.Progress] 98% after emitting",
    ],
    false,
  );
  assert.strictEqual(items.length, 3, "5 行折叠为 3 项");
  assert.deepStrictEqual(
    items.map((i) => i.kind),
    ["progress", "text", "progress"],
  );
  assert.strictEqual(items[0].text, "50% build");
  assert.strictEqual(items[2].text, "98% after emitting");
  assert.strictEqual(inProgress, true, "批尾停在进度行");
}

// 4) 跨批折叠：上一批停在进度行，本批以进度行开头 → 仍是一条（DOM 层据此原位更新）
{
  const { items, inProgress } = spCollapseLines(["[webpack.Progress] 99% emitting", "DONE compiled"], true);
  assert.strictEqual(items.length, 2);
  assert.strictEqual(items[0].kind, "progress");
  assert.strictEqual(items[0].text, "99% emitting");
  assert.strictEqual(inProgress, false, "普通行结束进度序列");
}

// 5) 空批
{
  const { items, inProgress } = spCollapseLines([], false);
  assert.strictEqual(items.length, 0);
  assert.strictEqual(inProgress, false);
}

console.log("LOG_COLLAPSE_TESTS_OK");
