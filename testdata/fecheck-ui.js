// 前端静态闸门：app.js 语法 + 所有 $("id") 引用在 index.html 中存在
const fs = require("fs");
const path = require("path");
const ui = path.join(__dirname, "..", "ui");
const js = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const html = fs.readFileSync(path.join(ui, "index.html"), "utf8");
new Function(js.replace(/^const \{ invoke \}.*$/m, "const invoke=()=>{};").replace(/^const \{ listen \}.*$/m, "const listen=()=>async()=>{};"));
const ids = [...js.matchAll(/\$\("([a-zA-Z-]+)"\)/g)].map((m) => m[1]);
// 存在性判定：静态 index.html 或 app.js 内的动态模板（innerHTML/`id="..."`）二者其一
const missing = [...new Set(ids)].filter((id) => !html.includes('id="' + id + '"') && !js.includes('id="' + id + '"'));
if (missing.length) {
  console.log("MISSING_IDS:", missing);
  process.exit(1);
}
console.log("JS_SYNTAX_OK + ALL_IDS_OK (" + new Set(ids).size + " ids)");
