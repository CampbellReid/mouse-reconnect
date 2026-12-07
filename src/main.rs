#![windows_subsystem = "windows"]

mod bluetooth;
mod platform;
mod tray;

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IDCANCEL, IDOK, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MessageBoxW,
};
use windows::core::{PCWSTR, w};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TITLE: PCWSTR = w!("Mouse Reconnect");

pub fn wide(text: &str) -> Vec<u16> {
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

pub fn confirm(title: &str, message: &str) -> bool {
    let title = wide(title);
    let message = wide(message);
    let choice = unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OKCANCEL | MB_ICONINFORMATION,
        )
    };
    choice == IDOK && choice != IDCANCEL
}

pub fn alert(message: &str) {
    let message = wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            TITLE,
            MB_OK | MB_ICONWARNING,
        );
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Config {
    pub address: Option<String>,
    pub name: Option<String>,
}

fn config_path() -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .ok_or("Windows did not return your Local AppData path.")?,
    )
    .join("Mouse Reconnect")
    .join("tray.json"))
}

impl Config {
    fn load() -> Result<Self> {
        match std::fs::read(config_path()?) {
            Ok(bytes) => {
                let config: Self = serde_json::from_slice(&bytes)?;
                if config
                    .address
                    .as_ref()
                    .is_some_and(|address| !bluetooth::valid_address(address))
                {
                    return Err("The saved mouse address is invalid. Select the mouse again in the tray menu.".into());
                }
                Ok(config)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self) -> Result<()> {
        let path = config_path()?;
        let directory = path
            .parent()
            .ok_or("The preferences folder has no parent.")?;
        std::fs::create_dir_all(directory)?;
        let temporary = directory.join(format!("tray.{}.tmp", std::process::id()));
        std::fs::write(&temporary, serde_json::to_vec(self)?)?;
        let source: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
        let target: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let result = unsafe {
            MoveFileExW(
                PCWSTR(source.as_ptr()),
                PCWSTR(target.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
        Ok(result?)
    }
}

fn selected_address(value: &str) -> Result<String> {
    if bluetooth::valid_address(value) {
        Ok(value.to_ascii_uppercase())
    } else {
        Err("Invalid Bluetooth address.".into())
    }
}

fn select(address: &str, authorize: bool) -> Result<Config> {
    let mouse = bluetooth::list()?
        .into_iter()
        .find(|mouse| mouse.address == address)
        .ok_or("The selected Bluetooth mouse is no longer paired.")?;
    if authorize && !platform::authorized(&mouse.address, &mouse.node)? {
        platform::request_authorization(&mouse.address)?;
    }
    if !platform::authorized(&mouse.address, &mouse.node)? {
        return Err("The selected mouse has not been authorized by Windows.".into());
    }
    let preferences = Config {
        address: Some(mouse.address),
        name: Some(mouse.name),
    };
    preferences.save()?;
    Ok(preferences)
}

fn toggle(config: Config) -> Result<Option<String>> {
    let address = config
        .address
        .as_deref()
        .ok_or("Choose a paired mouse from the tray menu first.")?;
    let reenabled = platform::reenable_released(address)?;
    let mut mouse = bluetooth::list()?.into_iter().find(|mouse| mouse.address == address)
        .ok_or("Windows no longer has this pairing. Pair the mouse in Windows, then select it in the tray menu.")?;
    if mouse.name == "Bluetooth mouse" {
        mouse.name = config.name.clone().unwrap_or(mouse.name);
    }
    if !platform::authorized(&mouse.address, &mouse.node)? {
        return Err("Select this mouse again in the tray menu to authorize it once.".into());
    }
    if mouse.connected && reenabled {
        return Ok(Some(format!("{} connected.", mouse.name)));
    }
    if mouse.connected && !mouse.disabled {
        platform::set_device(&mouse, false)?;
        let timer = Instant::now();
        while timer.elapsed() < Duration::from_secs(5) {
            if !bluetooth::connected(address)? {
                return Ok(Some(format!("{} disconnected from this PC.", mouse.name)));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        return Err(
            "Windows disabled the mouse device but still reports a Bluetooth connection.".into(),
        );
    }

    if mouse.disabled {
        platform::set_device(&mouse, true)?;
        let timer = Instant::now();
        while timer.elapsed() < Duration::from_secs(5) {
            if let Some(live) = bluetooth::list()?
                .into_iter()
                .find(|entry| entry.address == address && !entry.disabled)
            {
                if live.connected {
                    return Ok(Some(format!("{} connected.", mouse.name)));
                }
                mouse = live;
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if mouse.disabled {
            return Err("Windows did not re-enable the mouse device.".into());
        }
    }
    if bluetooth::connect(&mouse).unwrap_or(false) {
        return Ok(Some(format!("{} connected.", mouse.name)));
    }
    if let Some(paired_address) = bluetooth::pair(&mouse)? {
        if paired_address == address {
            return Ok(Some(format!(
                "{} is paired. Move it to check the pointer.",
                mouse.name
            )));
        }
        // Let the HID driver finish installing the new paired device node.
        for _ in 0..12 {
            if bluetooth::list()?
                .iter()
                .any(|entry| entry.address == paired_address)
            {
                select(&paired_address, true)?;
                return Ok(Some(format!(
                    "{} is paired. Move it to check the pointer.",
                    mouse.name
                )));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        return Ok(Some(
            "Windows paired the mouse. Select its new entry in the tray menu.".into(),
        ));
    }
    Ok(None)
}

fn list_for_installer(output: &Path) -> Result<()> {
    let mut text = format!("\u{feff}{}\r\n", platform::desktop_sid()?);
    let selected = Config::load().ok().and_then(|config| config.address);
    for mouse in bluetooth::list()? {
        let name = mouse.name.replace(['\r', '\n', '|'], " ");
        let selected = if selected.as_deref() == Some(mouse.address.as_str()) {
            "Selected"
        } else {
            ""
        };
        let status = if mouse.disabled {
            "Released"
        } else if mouse.connected {
            "Connected"
        } else {
            "Paired"
        };
        text.push_str(&format!(
            "{}|{}|{}|{}\r\n",
            mouse.address, name, status, selected
        ));
    }
    std::fs::write(output, text)?;
    Ok(())
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let _apartment = Apartment::enter(args.is_empty())?;
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => tray::run(),
        ["--list", output] => list_for_installer(Path::new(output)),
        ["--authorize", address, sid] => platform::register(&selected_address(address)?, sid),
        ["--configure", address, startup @ ("on" | "off")] => {
            if *address == "-" {
                Config::default().save()?;
            } else {
                select(&selected_address(address)?, false)?;
            }
            platform::set_startup(*startup == "on")?;
            platform::remove_legacy_hotkey()
        }
        ["--clear-startup"] => platform::set_startup(false),
        ["--unregister"] => platform::unregister(),
        ["--quit"] => {
            tray::quit();
            Ok(())
        }
        _ => Err("Unknown command.".into()),
    }
}

fn main() {
    if let Err(error) = run() {
        let message = error.to_string();
        if std::env::args().any(|arg| arg == "--list") {
            if let Some(path) = std::env::args().nth(2) {
                let _ = std::fs::write(path, format!("\u{feff}ERROR|{message}"));
            }
        } else {
            alert(&message);
        }
        std::process::exit(1);
    }
}
