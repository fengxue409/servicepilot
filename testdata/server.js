// 模拟有端口的服务：node server.js <port> [fail]
const http = require("http");
const port = Number(process.argv[2] || 18321);
if (process.argv[3] === "fail") { process.exit(3); }
http.createServer((req, res) => res.end("ok")).listen(port, () => console.log("listening on " + port));
