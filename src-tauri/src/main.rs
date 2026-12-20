// Release 模式下隐藏 Windows 黑色控制台窗口（纯桌面托盘体验）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    gpt_refresh_fingerprint_lib::run();
}
