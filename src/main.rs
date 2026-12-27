//! HeadDot: лёгкий прицел поверх игр.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod detect;
mod games;
mod media;
mod model;
mod render;
mod settings;

use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

fn main() {
    if std::env::args().any(|a| a == "--settings-ui") {
        unsafe { render::startup() };
        settings::run();
        return;
    }
    unsafe {
        let name = app::wide("Local\\HeadDotSingleInstance");
        CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Уже запущена: просим первую копию показать настройки.
            let class = app::wide(app::MAIN_CLASS);
            let hwnd = FindWindowW(class.as_ptr(), std::ptr::null());
            if !hwnd.is_null() {
                PostMessageW(hwnd, app::WM_SHOW_SETTINGS, 0, 0);
            }
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        render::startup();
        app::run(std::env::args().any(|a| a == "--settings"));
    }
}
