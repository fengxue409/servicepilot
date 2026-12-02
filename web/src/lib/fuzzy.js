/* 模糊匹配评分（终端命令补全用）——纯函数，可 node 单测。
   前缀(100) > 子串(60) > 子序列(30)；连续命中与单词边界额外加分；不命中返回 -1。 */
export function fuzzyScore(input, cmd) {
  if (!input) return 0;
  const i = input.toLowerCase(), c = cmd.toLowerCase();
  let base;
  if (c.startsWith(i)) base = 100;
  else if (c.includes(i)) base = 60;
  else {
    let pos = 0, streak = 0, best = 0, boundary = 0;
    for (let k = 0; k < c.length && pos < i.length; k++) {
      if (c[k] === i[pos]) {
        pos++; streak++;
        if (k === 0 || /[\s\-_/\\:.]/.test(c[k - 1])) boundary++;
        best = Math.max(best, streak);
      } else streak = 0;
    }
    if (pos < i.length) return -1;
    base = 30 + Math.min(best, 10) + boundary * 2;
  }
  return base;
}
