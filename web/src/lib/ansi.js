/* ANSI 转义序列解析（终端输出）——纯函数集
   SGR（\x1b[...m）转成带样式的 token 数组；其余控制序列剥离。 */

const ANSI_BASE16 = [
  "#3f3f3f", "#f14c4c", "#23d18b", "#f5c542",
  "#3b8eea", "#d670d6", "#29b8db", "#e0e0e0",
  "#7f7f7f", "#ff6b6b", "#4be3a0", "#ffd76e",
  "#5ea9ff", "#e68ee6", "#4fd6e8", "#ffffff",
];
const ANSI_FG = {
  30: "#3f3f3f", 31: "#f14c4c", 32: "#23d18b", 33: "#f5c542",
  34: "#3b8eea", 35: "#d670d6", 36: "#29b8db", 37: "#e0e0e0",
  90: "#7f7f7f", 91: "#ff6b6b", 92: "#4be3a0", 93: "#ffd76e",
  94: "#5ea9ff", 95: "#e68ee6", 96: "#4fd6e8", 97: "#ffffff",
};
const ANSI_BG = {
  40: "#2d2d2d", 41: "#7a2b2b", 42: "#1d5c3f", 43: "#7a6420",
  44: "#254d8a", 45: "#6e3a6e", 46: "#1d5c66", 47: "#5a5a5a",
  100: "#4a4a4a", 101: "#9a3d3d", 102: "#2d7d58", 103: "#9a8230",
  104: "#3a6ab0", 105: "#8f4f8f", 106: "#2d7d8a", 107: "#8a8a8a",
};

function ansi256(n) {
  n |= 0;
  if (n < 16) return ANSI_BASE16[n];
  if (n < 232) {
    const v = n - 16;
    const c = (x) => (x === 0 ? 0 : x * 40 + 55);
    return `rgb(${c((v / 36) | 0)},${c(((v / 6) | 0) % 6)},${c(v % 6)})`;
  }
  const g = 8 + (n - 232) * 10;
  return `rgb(${g},${g},${g})`;
}

function ansiApplySgr(params, st) {
  const arr = (params || "").split(";").map((s) => {
    const n = parseInt(s, 10);
    return Number.isNaN(n) ? 0 : n;
  });
  let i = 0;
  while (i < arr.length) {
    const p = arr[i];
    if (p === 0) { st.fg = st.bg = null; st.bold = st.dim = st.italic = st.underline = false; }
    else if (p === 1) st.bold = true;
    else if (p === 2) st.dim = true;
    else if (p === 3) st.italic = true;
    else if (p === 4) st.underline = true;
    else if (p === 22) { st.bold = st.dim = false; }
    else if (p === 23) st.italic = false;
    else if (p === 24) st.underline = false;
    else if (p >= 30 && p <= 37) st.fg = ANSI_FG[p];
    else if (p === 39) st.fg = null;
    else if (p >= 40 && p <= 47) st.bg = ANSI_BG[p];
    else if (p === 49) st.bg = null;
    else if (p >= 90 && p <= 97) st.fg = ANSI_FG[p];
    else if (p >= 100 && p <= 107) st.bg = ANSI_BG[p];
    else if (p === 38 || p === 48) {
      let color = null;
      if (arr[i + 1] === 5) color = ansi256(arr[i + 2]);
      else if (arr[i + 1] === 2) color = `rgb(${arr[i + 2] || 0},${arr[i + 3] || 0},${arr[i + 4] || 0})`;
      if (color) { if (p === 38) st.fg = color; else st.bg = color; }
      i += arr[i + 1] === 5 ? 2 : 4;
    }
    i++;
  }
}

const TERM_BG_RGB = [12, 12, 12];
const TERM_DEFAULT_FG_RGB = [204, 204, 204];

function parseColorToRgb(c) {
  if (!c) return null;
  if (c[0] === "#") {
    const h = c.slice(1);
    if (h.length === 3) return [0, 1, 2].map((i) => parseInt(h[i] + h[i], 16));
    return [0, 1, 2].map((i) => parseInt(h.slice(i * 2, i * 2 + 2), 16));
  }
  const m = c.match(/^rgb\((\d+),\s*(\d+),\s*(\d+)\)$/);
  return m ? [+m[1], +m[2], +m[3]] : null;
}

// 终端文字有效色合成 + 可读性钳制（ConPTY faint 暗灰提亮）
function termFgColor(fg, dim, hasBg) {
  let [r, g, b] = parseColorToRgb(fg) || TERM_DEFAULT_FG_RGB;
  if (dim) {
    r = 0.65 * r + 0.35 * TERM_BG_RGB[0];
    g = 0.65 * g + 0.35 * TERM_BG_RGB[1];
    b = 0.65 * b + 0.35 * TERM_BG_RGB[2];
  }
  const lum = (r + g + b) / 3;
  if (!hasBg && lum > 0 && lum < 120) {
    const k = 120 / lum;
    r *= k; g *= k; b *= k;
  }
  return `rgb(${Math.round(r)}, ${Math.round(g)}, ${Math.round(b)})`;
}

const ANSI_CSI_RE = /\x1b\[([0-9;:<=>?]*)([\x20-\x2f]*)([\x40-\x7e])/g;
const ANSI_OSC_RE = /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g;
const ANSI_MISC_RE = /\x1b[@-Z\\-_]/g;

// ANSI 文本 → token 数组 [{t:"文本", s:"css 声明"}]，无样式文本 s 为空串
export function ansiToTokens(text) {
  text = text.replace(ANSI_OSC_RE, "").replace(ANSI_MISC_RE, "");
  const tokens = [];
  const st = { fg: null, bg: null, bold: false, dim: false, italic: false, underline: false };
  const styleOf = () => {
    const decl = [];
    if (st.bg) decl.push(`background:${st.bg}`);
    if (st.fg || st.dim) decl.push(`color:${termFgColor(st.fg, st.dim, !!st.bg)}`);
    if (st.bold) decl.push("font-weight:600");
    if (st.italic) decl.push("font-style:italic");
    if (st.underline) decl.push("text-decoration:underline");
    return decl.join(";");
  };
  let buf = "", bufStyle = styleOf();
  const flush = () => {
    if (buf) tokens.push({ t: buf, s: bufStyle });
    buf = "";
  };
  let last = 0, m;
  ANSI_CSI_RE.lastIndex = 0;
  while ((m = ANSI_CSI_RE.exec(text))) {
    if (m.index > last) {
      const seg = text.slice(last, m.index);
      const s = styleOf();
      if (s !== bufStyle) { flush(); bufStyle = s; }
      buf += seg;
    }
    last = ANSI_CSI_RE.lastIndex;
    if (m[3] === "m") {
      ansiApplySgr(m[1].replace(/:/g, ";"), st);
      const s = styleOf();
      if (s !== bufStyle) { flush(); bufStyle = s; }
    }
  }
  if (last < text.length) {
    const seg = text.slice(last);
    const s = styleOf();
    if (s !== bufStyle) { flush(); bufStyle = s; }
    buf += seg;
  }
  flush();
  return tokens;
}

// 剥离全部转义序列后是否还有内容（纯空格算有内容——真实的空显示行）
export function ansiHasVisible(text) {
  const s = text
    .replace(ANSI_CSI_RE, "")
    .replace(ANSI_OSC_RE, "")
    .replace(ANSI_MISC_RE, "");
  return s.length > 0;
}
