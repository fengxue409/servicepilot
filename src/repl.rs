//! 交互式命令行界面：提示符 + stdin 后台线程（支持跟读日志时「按回车退出」）。

use crate::commands::{self, Ctx};
use servicepilot::util::{self, color::*};
use std::io::{BufRead, Write};
use std::sync::mpsc;

pub fn run(mut ctx: Ctx) {
    println!("{}ServicePilot v{}{} — 项目管理与运维工具", BOLD, env!("CARGO_PKG_VERSION"), RESET);
    println!("{}", format_args!("{}数据目录: {}{}", GRAY, ctx.data_dir.display(), RESET));
    if let Some(w) = &ctx.store.warning {
        println!("{}{}{}", YELLOW, w, RESET);
    }
    println!("{}输入 help 查看命令；exit 退出。{}", GRAY, RESET);

    // 重连上次会话遗留的运行中进程
    let attached = ctx.manager.reattach(&ctx.data_dir);
    for a in &attached {
        println!("{}{}{}", YELLOW, a, RESET);
    }

    // stdin 后台线程：主循环与日志跟读共用同一个接收端
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    loop {
        print!("{}ServicePilot>{}", BLUE, RESET);
        let _ = std::io::stdout().flush();
        let line = match rx.recv() {
            Ok(l) => l,
            Err(_) => break, // stdin 关闭
        };
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let args = util::split_command(&line);
        let should_exit = match args[0].as_str() {
            "exit" | "quit" | "q" => {
                let running = ctx.manager.keys_running();
                if !running.is_empty() {
                    println!(
                        "{}注意：仍有 {} 个服务在运行，不会被关闭（下次启动工具会自动重连它们）。{}",
                        YELLOW,
                        running.len(),
                        RESET
                    );
                    println!("{}如需停止，先执行 stop --all。{}", GRAY, RESET);
                }
                true
            }
            "help" | "?" => {
                println!("{}", commands::HELP);
                false
            }
            "list" | "status" | "ps" => {
                commands::cmd_status(&mut ctx);
                false
            }
            "logs" => {
                // 跟读模式按回车退出
                let stop = || rx.try_recv().is_ok();
                commands::cmd_logs(&mut ctx, &args[1..], &stop);
                false
            }
            "proj" => match args.get(1).map(|s| s.as_str()) {
                Some("add") => {
                    commands::proj_add(&mut ctx, &args[2..]);
                    false
                }
                Some("rm") => {
                    commands::proj_rm(&mut ctx, &args[2..]);
                    false
                }
                Some("show") => {
                    commands::proj_show(&mut ctx, &args[2..]);
                    false
                }
                _ => {
                    println!("用法: proj add|rm|show ...（help 查看全部）");
                    false
                }
            },
            "svc" => match args.get(1).map(|s| s.as_str()) {
                Some("add") => {
                    commands::svc_add(&mut ctx, &args[2..]);
                    false
                }
                Some("edit") => {
                    commands::svc_edit(&mut ctx, &args[2..]);
                    false
                }
                Some("build") => {
                    commands::svc_build(&mut ctx, &args[2..]);
                    false
                }
                Some("rm") => {
                    commands::svc_rm(&mut ctx, &args[2..]);
                    false
                }
                Some("show") => {
                    commands::svc_show(&mut ctx, &args[2..]);
                    false
                }
                Some("mv") => {
                    commands::svc_move(&mut ctx, &args[2..]);
                    false
                }
                _ => {
                    println!("用法: svc add|edit|build|rm|show|mv ...（help 查看全部）");
                    false
                }
            },
            "ports" => {
                commands::ports_cmd(&mut ctx, &args[1..]);
                false
            }
            "start" => {
                commands::cmd_start(&mut ctx, &args[1..]);
                false
            }
            "stop" => {
                commands::cmd_stop(&mut ctx, &args[1..]);
                false
            }
            "restart" => {
                commands::cmd_restart(&mut ctx, &args[1..]);
                false
            }
            "redeploy" => {
                commands::cmd_redeploy(&mut ctx, &args[1..]);
                false
            }
            "ws" => {
                commands::ws_cmd(&mut ctx, &args[1..]);
                false
            }
            "vcs" => match args.get(1).map(|s| s.as_str()) {
                Some("log") => {
                    commands::vcs_log_cmd(&mut ctx, &args[2..]);
                    false
                }
                Some("status") | Some("st") => {
                    commands::vcs_status_cmd(&mut ctx, &args[2..]);
                    false
                }
                _ => {
                    println!("用法: vcs log|status <项目>");
                    false
                }
            },
            "save" => {
                match ctx.store.save() {
                    Ok(_) => println!("{}✔{} 配置已保存", GREEN, RESET),
                    Err(e) => println!("{}✘{} {}", RED, RESET, e),
                }
                false
            }
            other => {
                println!("{}未知命令 \"{}\"{}，输入 help 查看帮助", RED, other, RESET);
                false
            }
        };
        if should_exit {
            break;
        }
    }
    println!("再见。");
}
