//! 日志读取（tail / follow）与轮转检查。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use crate::util;

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024; // 单文件 5MB
const KEEP_ROTATED: u32 = 3; // 保留 3 个历史轮转文件

// ---------------- webpack 进度行：识别 / 解析 / 单行刷新 ----------------

/// webpack 构建进度（形如 `[webpack.Progress] 89% module assets processing`，
/// 实际捕获中可能带 `<s>` 等杂散前缀或控制字符）的单行原地刷新器：
/// 用 `\r` 回到行首覆盖重写，进度序列期间不输出 `\n`，直到出现普通日志行或跟读结束。
pub struct InlineRefresher {
    active: bool,    // 当前行是否停留在未结束的进度行上
    last_len: usize, // 上一次刷新写入的字符数（残留覆盖用）
    width: usize,    // 终端可用宽度（超出截断，防止折行破坏单行刷新）
}

impl InlineRefresher {
    pub fn new() -> Self {
        Self { active: false, last_len: 0, width: console_width() }
    }

    /// 进度行识别：包含 webpack.Progress 标记即视为进度行
    pub fn is_progress(line: &str) -> bool {
        line.contains("[webpack.Progress]")
    }

    /// 解析：剥掉 `<s>` 等杂散前缀、`[webpack.Progress]` 标记与全部控制字符，
    /// 保留 "89% module assets processing" 这类摘要
    pub fn summarize(line: &str) -> String {
        let mut rest = line;
        if let Some(i) = rest.find("[webpack.Progress]") {
            rest = &rest[i + "[webpack.Progress]".len()..];
        }
        loop {
            let t = rest.trim_start();
            if let Some(r) = t.strip_prefix("<s>") {
                rest = r;
            } else {
                rest = t;
                break;
            }
        }
        rest.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
    }

    /// 原地刷新一行：`\r` 回行首 + 新内容 + 空格补齐擦除上次残留；不换行、显式 flush
    pub fn refresh(&mut self, text: &str) {
        let disp: String = text.chars().filter(|c| !c.is_control()).take(self.width.saturating_sub(1)).collect();
        let w = disp.chars().count();
        let pad = if self.last_len > w { " ".repeat(self.last_len - w) } else { String::new() };
        print!("\r{}{}", disp, pad);
        self.last_len = w;
        self.active = true;
        std::io::stdout().flush().ok();
    }

    /// 结束进度行：输出 `\n`，让后续普通日志从新行开始（幂等）
    pub fn endline(&mut self) {
        if self.active {
            println!();
            self.active = false;
            self.last_len = 0;
        }
    }
}

/// 终端可用宽度；取不到（重定向/管道）时用 110 兜底
#[cfg(windows)]
fn console_width() -> usize {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct COORD {
        X: u16,
        Y: u16,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct SMALL_RECT {
        Left: i16,
        Top: i16,
        Right: i16,
        Bottom: i16,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct CONSOLE_SCREEN_BUFFER_INFO {
        dwSize: COORD,
        dwCursorPosition: COORD,
        wAttributes: u16,
        srWindow: SMALL_RECT,
        dwMaximumWindowSize: COORD,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> isize;
        fn GetConsoleScreenBufferInfo(h: isize, info: *mut CONSOLE_SCREEN_BUFFER_INFO) -> i32;
    }
    unsafe {
        let h = GetStdHandle(0xFFFF_FFF6u32); // STD_OUTPUT_HANDLE = (u32)(-11)
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(h, &mut info) != 0 && info.srWindow.Right > info.srWindow.Left {
            return ((info.srWindow.Right - info.srWindow.Left + 1) as usize).max(20);
        }
    }
    110
}

#[cfg(not(windows))]
fn console_width() -> usize {
    std::env::var("COLUMNS").ok().and_then(|s| s.parse().ok()).unwrap_or(110)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_detect_and_summarize() {
        assert!(InlineRefresher::is_progress("[webpack.Progress] 89% module assets processing"));
        assert!(InlineRefresher::is_progress("<s>[webpack.Progress] 10% setup"));
        assert!(!InlineRefresher::is_progress("INFO  Starting development server..."));
        // 标准形态
        assert_eq!(InlineRefresher::summarize("[webpack.Progress] 89% module assets processing"), "89% module assets processing");
        // 带 <s> 杂散前缀
        assert_eq!(InlineRefresher::summarize("<s><s>[webpack.Progress] 10% setup"), "10% setup");
        // 内嵌控制字符（\r 回车 / \x08 退格）被剥掉
        assert_eq!(InlineRefresher::summarize("[webpack.Progress] 45% mod\x08ules\r"), "45% modules");
        // 无标记的行也做控制字符清洗（ESC \r 均被剥除）
        assert_eq!(InlineRefresher::summarize("plain\rline\x1b[31m"), "plainline[31m");
    }

    #[test]
    fn endline_is_idempotent() {
        let mut inl = InlineRefresher::new();
        inl.endline(); // 未激活时是空操作
        inl.refresh("50% build");
        inl.endline();
        inl.endline(); // 二次调用不再换行
    }

    #[test]
    fn tail_filters_progress_lines() {
        let dir = std::env::temp_dir().join(format!("sp-logtail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("svc.log");
        std::fs::write(
            &p,
            "[webpack.Progress] 10% setup\n[webpack.Progress] 50% build\nINFO server started\n[webpack.Progress] 98% after emitting\nDONE compiled\n",
        )
        .unwrap();
        let lines = tail(&p, 50).unwrap();
        assert_eq!(lines, vec!["INFO server started", "DONE compiled"], "进度行必须被过滤");
        let lines = tail(&p, 1).unwrap();
        assert_eq!(lines, vec!["DONE compiled"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_since_offset0_reads_only_tail_for_big_files() {
        // 首读大文件（>1MB）只回读末尾 TAIL_READ_LIMIT：整文件读入会造成
        // 启动后第一轮日志轮询界面未响应（reattach 遗留大日志的典型场景）
        let dir = std::env::temp_dir().join(format!("sp-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.log");
        let mut content = String::new();
        for i in 0..60000 {
            content.push_str(&format!("line-{i:05}-0123456789abcdefghij\n")); // ~1.5MB
        }
        std::fs::write(&p, &content).unwrap();
        assert!(content.len() as u64 > TAIL_READ_LIMIT);
        let (off, lines) = read_since(&p, 0).unwrap();
        assert_eq!(off, content.len() as u64, "尾读后偏移应直接推进到文件长度");
        assert!(lines.len() < 60000, "不应返回全量行数");
        assert!(lines[0].starts_with("line-"), "尾读起点残行必须丢弃，首行须完整");
        // 首读后增量照常：无新增
        let (off2, lines2) = read_since(&p, off).unwrap();
        assert_eq!(off2, off);
        assert!(lines2.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_since_offset_never_drifts_on_invalid_utf8() {
        // GBK 字节（如中文 Windows 下 Java/mvn 输出）不是合法 UTF-8：
        // 旧实现用 from_utf8_lossy 后的字符串长度推进偏移，替换字符 U+FFFD
        // 膨胀导致偏移漂移，最终 len < offset 被误判「已轮转」而重置展示。
        let dir = std::env::temp_dir().join(format!("sp-gbk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("svc.log");
        // 两行，每行含 GBK 编码「你好」(0xC4 0xE3 0xBA 0xC3) 与合法前后缀
        let mut bytes: Vec<u8> = Vec::new();
        for i in 0..2 {
            bytes.extend_from_slice(format!("INFO line{} ", i).as_bytes());
            bytes.extend_from_slice(&[0xC4, 0xE3, 0xBA, 0xC3]);
            bytes.push(b'\n');
        }
        std::fs::write(&p, &bytes).unwrap();
        let file_len = fs::metadata(&p).unwrap().len();

        let (off1, lines1) = read_since(&p, 0).unwrap();
        assert_eq!(off1, file_len, "偏移必须等于文件真实字节数（不得因 lossy 膨胀漂移）");
        assert_eq!(lines1.len(), 2);
        // 连续跟读：文件未变时不得再产出内容，更不得触发轮转重置
        let (off2, lines2) = read_since(&p, off1).unwrap();
        assert_eq!(off2, off1);
        assert!(lines2.is_empty(), "文件未增长时不应有新行");
        // 再追加一行 GBK，增量读取偏移仍精确
        let extra = b"ERROR x \xB4\xED\xCE\xF3\n";
        let mut f = fs::OpenOptions::new().append(true).open(&p).unwrap();
        use std::io::Write as _;
        f.write_all(extra).unwrap();
        f.flush().unwrap();
        let (off3, lines3) = read_since(&p, off2).unwrap();
        assert_eq!(off3, file_len + extra.len() as u64);
        assert_eq!(lines3.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 日志超过上限时轮转：svc.log -> svc.log.1 -> ... -> .N（在服务启动前调用）
pub fn rotate_if_big(path: &Path) {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size < MAX_FILE_BYTES {
        return;
    }
    let oldest = path.with_extension(format!("log.{}", KEEP_ROTATED));
    if oldest.exists() {
        let _ = fs::remove_file(&oldest);
    }
    for i in (1..KEEP_ROTATED).rev() {
        let from = path.with_extension(format!("log.{}", i));
        let to = path.with_extension(format!("log.{}", i + 1));
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    let _ = fs::rename(path, path.with_extension("log.1"));
}

/// 读取当前日志最后 n 行；进度行是瞬时状态，历史里没有意义，直接过滤
pub fn tail(path: &Path, n: usize) -> Result<Vec<String>, String> {
    if !path.exists() {
        return Ok(vec![]);
    }
    let bytes = fs::read(path).map_err(|e| format!("读取日志失败: {}", e))?;
    let lines: Vec<String> = bytes
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| util::decode_smart(l.strip_suffix(b"\r").unwrap_or(l)))
        .filter(|l| !InlineRefresher::is_progress(l))
        .collect();
    let start = lines.len().saturating_sub(n);
    Ok(lines[start..].to_vec())
}

/// GUI 增量读取：从字节偏移 offset 起读取完整行，返回 (新偏移, 新行)。
/// 文件被轮转（长度小于 offset）时返回 offset=0 + 轮转提示行，调用方据此重置。
/// ★ 偏移必须按原始字节推进：from_utf8_lossy 会把非法字节替换成 3 字节的 U+FFFD
/// （GBK 日志每 2 字节膨胀 3 字节），用替换后字符串长度算偏移会持续漂移，
/// 漂移超过文件长度就被误判为「已轮转」——周期性重置正是这个原因。
/// offset=0（首读/轮转重置）时的全量读上限：超过只回读末尾 1MB。
/// 没有上限时，重连遗留的大日志（构建输出动辄几 MB~几十 MB）会在启动后
/// 第一轮日志轮询里整文件读入+序列化+IPC+前端解析，造成界面短时未响应。
pub const TAIL_READ_LIMIT: u64 = 1024 * 1024;

pub fn read_since(path: &Path, offset: u64) -> Result<(u64, Vec<String>), String> {
    if !path.exists() {
        return Ok((offset, vec![]));
    }
    let len = fs::metadata(path).map(|m| m.len()).map_err(|e| format!("读取日志失败: {}", e))?;
    if len < offset {
        return Ok((0, vec!["── 日志已轮转，从头开始 ──".to_string()]));
    }
    if len == offset {
        return Ok((offset, vec![]));
    }
    // 首读 + 大文件：只回读末尾 TAIL_READ_LIMIT 字节（前端本就只展示尾部若干行，
    // 中间内容被丢弃；new_offset 直接推进到 len，后续轮询照常增量）
    let tail_mode = offset == 0 && len > TAIL_READ_LIMIT;
    let start = if tail_mode { len - TAIL_READ_LIMIT } else { offset };
    let mut f = File::open(path).map_err(|e| format!("读取日志失败: {}", e))?;
    f.seek(SeekFrom::Start(start)).ok();
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).map_err(|e| format!("读取日志失败: {}", e))?;
    // 只消费到最后一个 \n（原始字节位）；半行（可能是被截断的多字节字符）留给下一轮
    let cut = match buf.iter().rposition(|&b| b == b'\n') {
        Some(i) => i + 1,
        None => 0,
    };
    let new_off = if tail_mode { len } else { offset + cut as u64 };
    // 逐行解码（UTF-8 严格 → GBK 兜底）：GBK 日志正确还原，混合编码行互不影响
    let mut lines: Vec<String> = buf[..cut]
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| util::decode_smart(l.strip_suffix(b"\r").unwrap_or(l)))
        .collect();
    if tail_mode && !lines.is_empty() {
        lines.remove(0); // 起点落在行中间：首个残行不完整，丢弃
    }
    Ok((new_off, lines))
}

/// 跟读日志：先输出最后 n 行（进度行被过滤），之后每 300ms 检查增量；
/// should_stop 返回 true 时结束。webpack 进度行走单行原地刷新（\r 覆盖），
/// 普通日志行先结束进度行再正常输出。处理轮转：文件变短时自动从头读。
pub fn follow(path: &Path, n: usize, should_stop: &dyn Fn() -> bool) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("日志文件不存在: {}", path.display()));
    }
    let mut inl = InlineRefresher::new();
    // 终端判定：非 TTY（重定向/管道）时进度行直接丢弃——\r 覆盖只对真人终端有意义
    let tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let mut pos: u64;
    // 先打印最后 n 行（进度行是瞬时状态，历史里没有意义，直接过滤）
    let all = fs::read(path).map_err(|e| format!("读取日志失败: {}", e))?;
    let lines: Vec<String> = all
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| util::decode_smart(l.strip_suffix(b"\r").unwrap_or(l)))
        .filter(|l| !InlineRefresher::is_progress(l))
        .collect();
    let start = lines.len().saturating_sub(n);
    for l in &lines[start..] {
        println!("{}", l);
    }
    pos = all.len() as u64;
    loop {
        if should_stop() {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
        let meta = match fs::metadata(path) {
            Ok(m) => m.len(),
            Err(_) => continue, // 轮转瞬间文件可能不存在
        };
        if meta < pos {
            pos = 0; // 文件被轮转，从头读新文件
        }
        if meta > pos {
            if let Ok(mut f) = File::open(path) {
                if f.seek(SeekFrom::Start(pos)).is_ok() {
                    let mut buf = Vec::new();
                    if f.read_to_end(&mut buf).is_ok() {
                        // ★ 同 read_since：按原始字节切完整行，lossy 只用于展示（防 GBK 偏移漂移）
                        let cut = match buf.iter().rposition(|&b| b == b'\n') {
                            Some(i) => i + 1,
                            None => 0,
                        };
                        pos += cut as u64;
                        // 逐行智能解码（UTF-8 → GBK 兜底），进度行摘要同理
                        let chunk = &buf[..cut];
                        for l in chunk.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
                            let line = util::decode_smart(l.strip_suffix(b"\r").unwrap_or(l));
                            if InlineRefresher::is_progress(&line) {
                                if tty {
                                    inl.refresh(&InlineRefresher::summarize(&line));
                                }
                                // 非 TTY：进度行是瞬时状态，重定向日志里直接丢弃
                            } else {
                                inl.endline();
                                println!("{}", line);
                            }
                        }
                    }
                }
            }
        }
    }
    inl.endline(); // 退出跟读：结束未完的进度行，保持终端干净
    Ok(())
}
