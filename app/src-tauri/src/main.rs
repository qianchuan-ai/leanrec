#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 核心模式：独立进程跑录制（无 WebView2，避免 WASAPI 阻塞）
    if std::env::args().any(|a| a == "--core") {
        leanrec_lib::run_core();
    } else {
        leanrec_lib::run();
    }
}
