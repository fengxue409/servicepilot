// 复现：ConPTY 下 PowerShell pwd 命令的原始输出字节流（排查丢行）。手动运行：cargo run --example pty_pwd
use portable_pty::{native_pty_system, CommandBuilder, PtySize};

fn main() {
    let wd = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let pair = native_pty_system()
        .openpty(PtySize { rows: 30, cols: 120, pixel_width: 0, pixel_height: 0 })
        .unwrap();
    let shell = if std::env::var("SP_PWSH").is_ok() { "pwsh" } else { "powershell" };
    let mut c = CommandBuilder::new(shell);
    for a in [
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; pwd; if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }",
    ] {
        c.arg(a);
    }
    if wd != "." {
        c.cwd(&wd);
    }
    let mut child = pair.slave.spawn_command(c).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut buf = Vec::new();
    let _ = std::io::Read::read_to_end(&mut reader, &mut buf);
    let _ = child.wait();
    println!("=== raw bytes ({} total) ===", buf.len());
    println!("{}", String::from_utf8_lossy(&buf).replace("\x1b", "<ESC>"));
    // master 持有到读取结束后再 drop（模仿收尾线程生命周期）
    drop(pair.master);
}
