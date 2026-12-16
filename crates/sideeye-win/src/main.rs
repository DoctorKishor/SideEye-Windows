#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod app;
pub mod camera;
pub mod detector;
pub mod hotkeys;
pub mod overlay;
pub mod settings;
pub mod ui;
pub mod updater;

use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let demo = args.iter().any(|a| a == "--demo");
    let log = args.iter().any(|a| a == "--log");
    let popover = args.iter().any(|a| a == "--popover");

    if let Err(err) = app::run_app(demo, log, popover) {
        eprintln!("SideEye error: {err}");
    }
}
