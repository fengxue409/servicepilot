const { spawn } = require("child_process");
const path = require("path");
// 子脚本相对本文件定位，工作副本迁到哪都能跑
spawn(process.execPath, [path.join(__dirname, "tick.js")], { stdio: "inherit" });
setInterval(() => {}, 1000);
