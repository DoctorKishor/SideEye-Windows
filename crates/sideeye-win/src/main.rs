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

fn should_open_window_on_launch(args: &[String]) -> bool {
    !args.iter().any(|a| a == "--tray" || a == "--background")
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let demo = args.iter().any(|a| a == "--demo");
    let log = args.iter().any(|a| a == "--log");
    let popover = should_open_window_on_launch(&args);

    if let Err(err) = app::run_app(demo, log, popover) {
        eprintln!("SideEye error: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::should_open_window_on_launch;

    #[test]
    fn opens_window_on_normal_launch_and_respects_tray_flag() {
        assert!(should_open_window_on_launch(&[]));
        assert!(should_open_window_on_launch(&["--popover".to_string()]));
        assert!(!should_open_window_on_launch(&["--tray".to_string()]));
        assert!(!should_open_window_on_launch(&["--background".to_string()]));
    }
}
