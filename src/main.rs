//! servicepilot CLI 独立构建入口（保留用于开发调试）。
//! 全部 CLI 逻辑在 lib::cli；合并版单文件（src-tauri）按参数分流到同一实现，
//! 保证两个入口行为一致。发布物为单个 ServicePilot.exe（见 scripts/package.ps1）。

fn main() {
    servicepilot::cli::run_compat();
}
