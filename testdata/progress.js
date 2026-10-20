// 模拟 webpack 构建输出：进度行（含 <s> 前缀与控制字符）与普通行交错
const seq = [
  "<s>[webpack.Progress] 10% setup\r",
  "<s>[webpack.Progress] 45% modules\x08\x08",
  "<s>[webpack.Progress] 89% module assets processing",
  "INFO  build finished, copy assets...",
  "<s>[webpack.Progress] 92% emit\r",
  "<s>[webpack.Progress] 100% done",
];
let i = 0;
const t = setInterval(() => {
  if (i >= seq.length) { clearInterval(t); return; }
  process.stdout.write(seq[i] + "\n");
  i++;
}, 400);
setInterval(() => {}, 1000);
