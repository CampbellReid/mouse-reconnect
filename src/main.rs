#![windows_subsystem = "windows"]

mod bluetooth;
mod devices;
mod diagnostics;
mod settings;
mod tray;

use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW};
use windows::core::{PCWSTR, w};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TITLE: PCWSTR = w!("Mouse Pair Watch");

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct Apartment;
impl Apartment {
    fn enter(ui: bool) -> Result<Self> {
        unsafe {
            CoInitializeEx(
                None,
                if ui {
                    COINIT_APARTMENTTHREADED
                } else {
                    COINIT_MULTITHREADED
                },
            )
            .ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

fn run() -> Result<()> {
    let _apartment = Apartment::enter(true)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [] => tray::run(settings::load()?.unwrap_or_default(), "manual"),
        [flag] if flag == "--startup" => {
            tray::run(settings::load()?.unwrap_or_default(), "sign_in")
        }
        [flag, name] if flag == "--name" && !name.trim().is_empty() => {
            tray::run(name.clone(), "name_override")
        }
        [flag] if flag == "--quit" => {
            tray::quit();
            Ok(())
        }
        _ => Err("Use --name followed by the Bluetooth display name.".into()),
    }
}

fn main() {
    if let Err(error) = run() {
        diagnostics::record("app_error", format_args!("{error:?}"));
        let error = wide(&error.to_string());
        unsafe {
            MessageBoxW(None, PCWSTR(error.as_ptr()), TITLE, MB_OK | MB_ICONWARNING);
        }
        std::process::exit(1);
    }
}
