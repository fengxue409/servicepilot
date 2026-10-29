//! servicepilot 入口：无参数进入交互模式，带参数执行一次性子命令。
//! 核心逻辑在 lib（servicepilot），GUI 入口见 src/bin/servicepilot-egui.rs。

mod commands;
mod repl;

use commands::Ctx;
use servicepilot::{manager, store, util};
use std::path::PathBuf;

fn main() {
    #[cfg(windows)]
    enable_vt();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let data_dir = util::data_dir();
    let mut ctx = Ctx {
        store: store::Store::load(&data_dir),
        manager: manager::Manager::new(),
        data_dir: PathBuf::from(&data_dir),
    };

    if args.is_empty() {
        repl::run(ctx);
        return;
    }

    // 一次性子命令模式：也先重连上次遗留进程，保证 stop/status 正确
    let _ = ctx.manager.reattach(&data_dir);
    let noop = || false;
    match args[0].as_str() {
        "help" | "--help" | "-h" => println!("{}", commands::HELP),
        "version" | "--version" | "-V" => println!("ServicePilot v{}", env!("CARGO_PKG_VERSION")),
        "list" | "status" | "ps" => commands::cmd_status(&mut ctx),
        "logs" => commands::cmd_logs(&mut ctx, &args[1..], &noop),
        "proj" => match args.get(1).map(|s| s.as_str()) {
            Some("add") => commands::proj_add(&mut ctx, &args[2..]),
            Some("edit") => commands::proj_edit(&mut ctx, &args[2..]),
            Some("clone") => commands::proj_clone(&mut ctx, &args[2..]),
            Some("rm") => commands::proj_rm(&mut ctx, &args[2..]),
            Some("show") => commands::proj_show(&mut ctx, &args[2..]),
            _ => {
                eprintln!("用法: proj add|clone|rm|show ...");
                std::process::exit(2);
            }
        },
        "svc" => match args.get(1).map(|s| s.as_str()) {
            Some("add") => commands::svc_add(&mut ctx, &args[2..]),
            Some("edit") => commands::svc_edit(&mut ctx, &args[2..]),
            Some("build") => commands::svc_build(&mut ctx, &args[2..]),
            Some("clone") => commands::svc_clone(&mut ctx, &args[2..]),
            Some("rm") => commands::svc_rm(&mut ctx, &args[2..]),
            Some("show") => commands::svc_show(&mut ctx, &args[2..]),
            Some("mv") => commands::svc_move(&mut ctx, &args[2..]),
            _ => {
                eprintln!("用法: svc add|edit|build|clone|rm|show|mv ...");
                std::process::exit(2);
            }
        },
        "ports" => commands::ports_cmd(&mut ctx, &args[1..]),
        "start" => commands::cmd_start(&mut ctx, &args[1..]),
        "stop" => commands::cmd_stop(&mut ctx, &args[1..]),
        "restart" => commands::cmd_restart(&mut ctx, &args[1..]),
        // redeploy：AI 推荐工作流一键化；失败走非零退出码供脚本判定
        "redeploy" => {
            if !commands::cmd_redeploy(&mut ctx, &args[1..]) {
                std::process::exit(1);
            }
        }
        "ws" => commands::ws_cmd(&mut ctx, &args[1..]),
        "vcs" => match args.get(1).map(|s| s.as_str()) {
            Some("log") => commands::vcs_log_cmd(&mut ctx, &args[2..]),
            Some("status") | Some("st") => commands::vcs_status_cmd(&mut ctx, &args[2..]),
            _ => {
                eprintln!("用法: vcs log|status <项目>");
                std::process::exit(2);
            }
        },
        "save" => {
            if let Err(e) = ctx.store.save() {
                eprintln!("{}", e);
                std::process::exit(1);
            }
            println!("配置已保存");
        }
        other => {
            eprintln!("未知命令 \"{}\"；运行 ServicePilot help 查看帮助，或不带参数进入交互模式", other);
            std::process::exit(2);
        }
    }
    if let Some(w) = &ctx.store.warning {
        eprintln!("警告: {}", w);
    }
}

/// Windows 控制台开启 ANSI 转义支持（Win10+ conhost / Windows Terminal）
#[cfg(windows)]
fn enable_vt() {
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> isize;
        fn GetConsoleMode(hConsoleHandle: isize, lpMode: *mut u32) -> i32;
        fn SetConsoleMode(hConsoleHandle: isize, dwMode: u32) -> i32;
    }
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode: u32 = 0;
        if GetConsoleMode(h, &mut mode) != 0 {
            SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}
