use std::cell::RefCell;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::{Apartment, Config, Result, alert, bluetooth, platform, select, toggle, wide};

const CLASS: PCWSTR = w!("MouseReconnectTray.Window");
const TRAY_MESSAGE: u32 = WM_APP + 1;
const HOTKEY_ID: i32 = 1;
const WORK_TIMER: usize = 1;
const HOTKEY_TIMER: usize = 2;
const TOGGLE: usize = 1;
const STARTUP: usize = 2;
const REFRESH: usize = 3;
const EXIT: usize = 4;
const FIRST_MOUSE: usize = 1000;

enum Work {
    Refresh,
    Select(String),
    Toggle(Config),
}

struct Outcome {
    mice: Result<Vec<bluetooth::Mouse>>,
    message: Result<Option<String>>,
    config: Result<Config>,
}

struct App {
    config: Config,
    mice: Vec<bluetooth::Mouse>,
    worker: Option<Receiver<Result<Outcome>>>,
    taskbar_created: u32,
    hotkey_attempts: u8,
    hotkey_registered: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut icon = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    icon.szTip[..wide("Mouse Reconnect").len()].copy_from_slice(&wide("Mouse Reconnect"));
    icon
}

fn add_icon(hwnd: HWND) -> Result<()> {
    let mut icon = icon_data(hwnd);
    icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    icon.uCallbackMessage = TRAY_MESSAGE;
    // The resource contains native sizes for light and dark Windows taskbars.
    let module = unsafe { GetModuleHandleW(None)? };
    icon.hIcon = unsafe { LoadIconW(Some(module.into()), PCWSTR(101usize as *const u16)) }
        .or_else(|_| unsafe { LoadIconW(None, IDI_APPLICATION) })?;
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &icon).ok()?;
    }
    Ok(())
}

fn notice(hwnd: HWND, text: &str, warning: bool) {
    let mut icon = icon_data(hwnd);
    icon.uFlags = NIF_INFO;
    let title = wide("Mouse Reconnect");
    icon.szInfoTitle[..title.len()].copy_from_slice(&title);
    for (out, unit) in icon.szInfo.iter_mut().take(255).zip(text.encode_utf16()) {
        *out = unit;
    }
    icon.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &icon);
    }
}

impl App {
    fn start(&mut self, hwnd: HWND, work: Work) {
        if self.worker.is_some() {
            return;
        }
        let (sender, receiver) = channel();
        self.worker = Some(receiver);
        unsafe {
            SetTimer(Some(hwnd), WORK_TIMER, 150, None);
        }
        std::thread::spawn(move || {
            let outcome = (|| -> Result<Outcome> {
                let _apartment = Apartment::enter(false)?;
                let message = match work {
                    Work::Refresh => Ok(None),
                    Work::Select(address) => select(&address, true).map(|config| {
                        Some(format!(
                            "Selected {}.",
                            config.name.as_deref().unwrap_or("Bluetooth mouse")
                        ))
                    }),
                    Work::Toggle(config) => toggle(config),
                };
                Ok(Outcome {
                    mice: bluetooth::list(),
                    message,
                    config: Config::load(),
                })
            })();
            let _ = sender.send(outcome);
        });
    }

    fn collect(&mut self, hwnd: HWND) {
        let Some(worker) = &self.worker else { return };
        match worker.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                notice(hwnd, "The mouse operation stopped unexpectedly.", true)
            }
            Ok(Err(error)) => notice(hwnd, &error.to_string(), true),
            Ok(Ok(outcome)) => {
                match outcome.mice {
                    Ok(mice) => self.mice = mice,
                    Err(error) => notice(hwnd, &error.to_string(), true),
                }
                if let Ok(config) = outcome.config {
                    self.config = config;
                }
                match outcome.message {
                    Ok(Some(message)) => notice(hwnd, &message, false),
                    Err(error) => notice(hwnd, &error.to_string(), true),
                    Ok(None) => {}
                }
            }
        }
        self.worker = None;
        unsafe {
            let _ = KillTimer(Some(hwnd), WORK_TIMER);
        }
    }

    fn hotkey(&mut self, hwnd: HWND) {
        self.hotkey_attempts += 1;
        if unsafe {
            RegisterHotKey(
                Some(hwnd),
                HOTKEY_ID,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                u32::from(b'M'),
            )
        }
        .is_ok()
        {
            self.hotkey_registered = true;
            unsafe {
                let _ = KillTimer(Some(hwnd), HOTKEY_TIMER);
            }
        } else if self.hotkey_attempts >= 6 {
            unsafe {
                let _ = KillTimer(Some(hwnd), HOTKEY_TIMER);
            }
            notice(
                hwnd,
                "Ctrl+Alt+M is in use. You can still toggle the mouse from this menu.",
                true,
            );
        }
    }

    fn command(&mut self, hwnd: HWND, command: usize) {
        match command {
            TOGGLE if self.config.address.is_none() => notice(
                hwnd,
                "Choose a paired mouse from the tray menu first.",
                false,
            ),
            TOGGLE => self.start(hwnd, Work::Toggle(self.config.clone())),
            STARTUP => {
                let enabled = !platform::startup_enabled();
                match platform::set_startup(enabled) {
                    Ok(()) => notice(
                        hwnd,
                        if enabled {
                            "Mouse Reconnect will start when you sign in."
                        } else {
                            "Mouse Reconnect will no longer start when you sign in."
                        },
                        false,
                    ),
                    Err(error) => notice(hwnd, &error.to_string(), true),
                }
            }
            REFRESH => self.start(hwnd, Work::Refresh),
            EXIT => unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            n if n >= FIRST_MOUSE => {
                if let Some(mouse) = self.mice.get(n - FIRST_MOUSE) {
                    self.start(hwnd, Work::Select(mouse.address.clone()));
                }
            }
            _ => {}
        }
    }

    fn menu(&mut self, hwnd: HWND) -> Result<()> {
        unsafe {
            let menu = CreatePopupMenu()?;
            let result = (|| -> Result<usize> {
                let mut cursor = POINT::default();
                GetCursorPos(&mut cursor)?;
                let inactive = if self.worker.is_some() {
                    MF_GRAYED
                } else {
                    MF_ENABLED
                };
                let toggle_label = if self.hotkey_registered {
                    w!("Toggle mouse connection\tCtrl+Alt+M")
                } else {
                    w!("Toggle mouse connection")
                };
                AppendMenuW(menu, MF_STRING | inactive, TOGGLE, toggle_label)?;
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("Paired mice"))?;
                if self.mice.is_empty() {
                    let label = if self.worker.is_some() {
                        w!("Looking for paired mice...")
                    } else {
                        w!("No paired Bluetooth mice found")
                    };
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, label)?;
                }
                for (index, mouse) in self.mice.iter().enumerate() {
                    let selected = self.config.address.as_deref() == Some(mouse.address.as_str());
                    let name = if selected && mouse.name == "Bluetooth mouse" {
                        self.config.name.as_deref().unwrap_or(&mouse.name)
                    } else {
                        &mouse.name
                    };
                    let label = wide(&format!(
                        "{}  ({})",
                        name.replace('&', "&&"),
                        bluetooth::formatted_address(&mouse.address)
                    ));
                    let flags =
                        MF_STRING | inactive | if selected { MF_CHECKED } else { MF_UNCHECKED };
                    AppendMenuW(menu, flags, FIRST_MOUSE + index, PCWSTR(label.as_ptr()))?;
                }
                AppendMenuW(
                    menu,
                    MF_STRING | inactive,
                    REFRESH,
                    w!("Refresh paired mice"),
                )?;
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                let startup = if platform::startup_enabled() {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
                AppendMenuW(menu, MF_STRING | startup, STARTUP, w!("Launch at sign-in"))?;
                AppendMenuW(menu, MF_STRING, EXIT, w!("Exit"))?;
                let _ = SetForegroundWindow(hwnd);
                let picked = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                    cursor.x,
                    cursor.y,
                    None,
                    hwnd,
                    None,
                );
                let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                Ok(picked.0 as usize)
            })();
            let _ = DestroyMenu(menu);
            self.command(hwnd, result?);
        }
        Ok(())
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CLOSE {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }

    let consumed = APP.with(|cell| {
        let Ok(mut cell) = cell.try_borrow_mut() else {
            return false;
        };
        let Some(app) = cell.as_mut() else {
            return false;
        };
        match msg {
            TRAY_MESSAGE
                if matches!(
                    lparam.0 as u32,
                    WM_LBUTTONUP | WM_RBUTTONUP | WM_CONTEXTMENU
                ) =>
            {
                if let Err(error) = app.menu(hwnd) {
                    notice(hwnd, &error.to_string(), true);
                }
            }
            WM_HOTKEY if wparam.0 == HOTKEY_ID as usize => app.command(hwnd, TOGGLE),
            WM_TIMER if wparam.0 == WORK_TIMER => app.collect(hwnd),
            WM_TIMER if wparam.0 == HOTKEY_TIMER => app.hotkey(hwnd),
            msg if msg == app.taskbar_created && msg != 0 => {
                let _ = add_icon(hwnd);
            }
            _ => return false,
        }
        true
    });
    if consumed {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

pub fn quit() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(CLASS, None) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn run() -> Result<()> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\MouseReconnectTray.App"))?;
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let _mutex = platform::Handle(mutex);
        if exists {
            return Ok(());
        }

        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            hInstance: instance.into(),
            lpfnWndProc: Some(window_proc),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("Mouse Reconnect"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        add_icon(hwnd)?;
        let config = match Config::load() {
            Ok(config) => config,
            Err(error) => {
                alert(&error.to_string());
                Config::default()
            }
        };
        let mut app = App {
            config,
            mice: Vec::new(),
            worker: None,
            hotkey_attempts: 0,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            hotkey_registered: false,
        };
        app.hotkey(hwnd);
        if !app.hotkey_registered {
            SetTimer(Some(hwnd), HOTKEY_TIMER, 1000, None);
        }
        app.start(hwnd, Work::Refresh);
        APP.with(|cell| {
            *cell.borrow_mut() = Some(app);
        });

        let mut message = MSG::default();
        loop {
            match GetMessageW(&mut message, None, 0, 0).0 {
                -1 => return Err(windows::core::Error::from_thread().into()),
                0 => break,
                _ => {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
    Ok(())
}
