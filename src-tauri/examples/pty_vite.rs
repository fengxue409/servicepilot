// 抓包：ConPTY 下 vite 式输出（banner 行 + \x1b[2K\x1b[1G 原地刷新）的实际字节流。
// 目的：确认 conhost 在「build started... 行」与「transforming 刷新行」之间、
// 以及刷新行与后续新行之间到底发什么序列（\r\n / CUP / 光标移动）。
// 手动运行：cargo run --example pty_vite
use portable_pty::{native_pty_system, CommandBuilder, PtySize};

fn main() {
    let pair = native_pty_system()
        .openpty(PtySize { rows: 30, cols: 120, pixel_width: 0, pixel_height: 0 })
        .unwrap();
    // 模拟 vite dev 的输出模式：banner → build started（带换行）→ 多次 2K+1G 刷新 → 结束换行
    let script = r#"
[Console]::Out.Write("vite v5.4.19 building for development...`r`n")
[Console]::Out.Write("watching for file changes...`r`n")
Start-Sleep -Milliseconds 200
[Console]::Out.Write("build started...`r`n")
Start-Sleep -Milliseconds 200
for ($i=1; $i -le 5; $i++) {
  [Console]::Out.Write("`x1b[2K`x1b[1Gtransforming ($i) node_modules\some\index.js")
  Start-Sleep -Milliseconds 300
}
[Console]::Out.Write("`r`n")
[Console]::Out.Write("build done`r`n")
Start-Sleep -Milliseconds 300
"#;
    let mut c = CommandBuilder::new("powershell");
    for a in [
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ] {
        c.arg(a);
    }
    let mut child = pair.slave.spawn_command(c).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut buf = Vec::new();
    let _ = std::io::Read::read_to_end(&mut reader, &mut buf);
    let _ = child.wait();
    println!("=== raw bytes ({} total) ===", buf.len());
    println!("{}", String::from_utf8_lossy(&buf).replace("\x1b", "<ESC>"));
    drop(pair.master);
}
