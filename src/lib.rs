//! servicepilot 核心库：CLI（lib::cli，由 src/main.rs 与合并版 src-tauri 入口共用）与 GUI。

// commands.rs / repl.rs 内以 crate 名自引用（use servicepilot::...），
// 迁入库后仍按原名解析：该别名指向本 crate 自身。
extern crate self as servicepilot;

pub mod activity;
pub mod buildcache;
pub mod cli;
pub mod commands;
pub mod ipc;
pub mod logsink;
pub mod manager;
pub mod orchestrate;
pub mod patch;
pub mod ports;
pub mod proxy;
pub mod repl;
pub mod store;
pub mod util;
pub mod vcs;
