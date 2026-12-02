/* Tauri IPC 封装：统一走 withGlobalTauri 注入的全局对象（与 Rust 侧命令契约不变）
   惰性求值：调用时才读 window.__TAURI__，兼容浏览器 mock 预览（mock 在 main.js 顶层 await 中安装）。 */
export function invoke(cmd, args) {
  return window.__TAURI__.core.invoke(cmd, args);
}
export function listen(event, handler) {
  return window.__TAURI__.event.listen(event, handler);
}
