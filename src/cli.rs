//! CLI 模式入口：交互式 REPL 与一次性子命令。
//!
//! 独立 CLI 构建（src/main.rs）与合并版单文件（src-tauri 入口按参数分流）共用本实现，
//! 保证两种入口的参数处理、输出与退出码完全一致。
//!
//! 合并版入口约定（src-tauri/src/main.rs 分流后调用）：
//! - `ServicePilot.exe`（无参数）/ `ServicePilot.exe gui` → 图形管理台
//! - `ServicePilot.exe cli` → 进入本模块的交互式 REPL
//! - `ServicePilot.exe <子命令> ...` → 一次性 CLI 子命令（本模块 run_oneshot）

use crate::commands::{self, Ctx};
use crate::repl;
use servicepilot::{manager, store, util};
use std::path::PathBuf;

/// 组装 CLI 运行上下文（store/manager/数据目录）
fn build_ctx() -> Ctx {
    let data_dir = util::data_dir();
    Ctx {
        store: store::Store::load(&data_dir),
        manager: manager::Manager::new(),
        data_dir: PathBuf::from(&data_dir),
    }
}

/// 交互模式（对应旧独立 CLI 的无参数行为）：REPL
pub fn run_interactive() {
    prepare_console();
    repl::run(build_ctx());
}

/// 一次性子命令模式（args 非空；分流由各入口负责）
pub fn run_oneshot(args: &[String]) {
    prepare_console();
    run_oneshot_inner(args);
}

/// 独立 CLI exe（src/main.rs）的兼容入口：无参数进 REPL，带参数执行一次性子命令
pub fn run_compat() {
    prepare_console();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        repl::run(build_ctx());
    } else {
        run_oneshot_inner(&args);
    }
}

fn run_oneshot_inner(args: &[String]) {
    let mut ctx = build_ctx();
    // 一次性子命令模式：也先重连上次遗留进程，保证 stop/status 正确
    let _ = ctx.manager.reattach(&ctx.data_dir);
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
            Some("export") => commands::vcs_export_cmd(&mut ctx, &args[2..]),
            Some("patch") => commands::vcs_patch_cmd(&mut ctx, &args[2..]),
            Some("patch-diff") => commands::vcs_patch_diff_cmd(&mut ctx, &args[2..]),
            Some("patch-import") => commands::vcs_patch_import_cmd(&mut ctx, &args[2..]),
            _ => {
                eprintln!("用法: vcs log|status <项目> ｜ vcs export|patch <项目> <开始> <结束|latest> [目标] ｜ vcs patch-diff|patch-import <项目> <zip>");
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
            eprintln!("未知命令 \"{}\"；运行 ServicePilot help 查看帮助，或运行 ServicePilot cli 进入交互模式", other);
            std::process::exit(2);
        }
    }
    if let Some(w) = &ctx.store.warning {
        eprintln!("警告: {}", w);
    }
}

// ---------------- Windows 控制台 ----------------

/// CLI 模式前调用：补齐标准句柄 + 开启 ANSI 转义支持。
///
/// 合并版 release 为 windows 子系统（GUI 零窗口）：从终端启动时 PowerShell
/// 通常只传 stdout（console 句柄），不传 stderr/stdin；此处按需附加父进程
/// 控制台补齐三者。仅在 stderr 句柄缺失时才附加——bash/程序化调用传入的
/// 管道句柄不能被覆盖（AttachConsole 会重置全部标准句柄，会导致输出捕获失效）。
/// 附加失败（父进程无控制台，如服务/计划任务无句柄拉起）则静默跳过。
/// 独立 CLI 构建（控制台子系统）句柄天然齐全，本函数等价于仅开启 VT。
#[cfg(windows)]
fn prepare_console() {
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const INVALID_HANDLE_VALUE: isize = -1;
    extern "system" {
        fn AttachConsole(dwProcessId: u32) -> i32;
        fn GetStdHandle(nStdHandle: u32) -> isize;
        fn GetConsoleMode(hConsoleHandle: isize, lpMode: *mut u32) -> i32;
        fn SetConsoleMode(hConsoleHandle: isize, dwMode: u32) -> i32;
    }
    unsafe {
        let err = GetStdHandle(STD_ERROR_HANDLE);
        if err == 0 || err == INVALID_HANDLE_VALUE {
            AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS；已附加/无父控制台时失败，忽略
        }
    }
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode: u32 = 0;
        if GetConsoleMode(h, &mut mode) != 0 {
            SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

#[cfg(not(windows))]
fn prepare_console() {}

/// GUI 模式前调用：若控制台是系统为本进程新建的（双击/更新接力启动），隐藏之，
/// 避免 GUI 运行期间残留黑窗；从已有终端显式启动时控制台属于用户终端，保持不动。
/// 判据：GetConsoleProcessList 仅本进程挂在该控制台上 = 独享。
/// release 为 windows 子系统（无控制台），本函数空转；仅对 debug 控制台构建生效。
pub fn hide_dedicated_console() {
    #[cfg(windows)]
    unsafe {
        const SW_HIDE: i32 = 0;
        #[link(name = "user32")]
        extern "system" {
            fn GetConsoleWindow() -> isize;
            fn ShowWindow(hWnd: isize, nCmdShow: i32) -> i32;
        }
        extern "system" {
            fn GetConsoleProcessList(lpProcessList: *mut u32, dwProcessCount: u32) -> u32;
        }
        let h = GetConsoleWindow();
        if h == 0 {
            return;
        }
        let mut pids = [0u32; 64];
        let n = GetConsoleProcessList(pids.as_mut_ptr(), 64);
        if n <= 1 {
            ShowWindow(h, SW_HIDE);
        }
    }
}
