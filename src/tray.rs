use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, w};

use crate::{
    Result, TITLE,
    bluetooth::{self, Event, Status, TrayState, Update},
    diagnostics, wide,
};

const CLASS: PCWSTR = w!("MousePairWatch.Window");
const TRAY: u32 = WM_APP + 1;
const HOTKEY: i32 = 1;
const SETTINGS_HOTKEY: i32 = 2;
const TIMER: usize = 1;
const FIRST_MOUSE: usize = 1000;

struct App {
    commands: Sender<Event>,
    reports: Receiver<Update>,
    mice: Vec<String>,
    selected: String,
    status: Status,
    hotkey: bool,
    taskbar_created: u32,
    icon_visible: bool,
    retry_icon_at: Instant,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn copy_text(buffer: &mut [u16], text: &str) {
    let limit = buffer.len().saturating_sub(1);
    for (target, unit) in buffer.iter_mut().take(limit).zip(text.encode_utf16()) {
        *target = unit;
    }
}

fn icon(hwnd: HWND, status: &Status, action: NOTIFY_ICON_MESSAGE) -> Result<()> {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: TRAY,
        ..Default::default()
    };
    if action != NIM_DELETE {
        let module = unsafe { GetModuleHandleW(None)? };
        let id = match status.state {
            TrayState::Idle => 101,
            TrayState::Searching => 102,
            TrayState::Connected => 103,
        };
        data.hIcon = unsafe { LoadIconW(Some(module.into()), PCWSTR(id as *const u16)) }?;
        copy_text(
            &mut data.szTip,
            &format!("Mouse Pair Watch - {}", status.text),
        );
        if status.notify && action == NIM_MODIFY {
            data.uFlags |= NIF_INFO;
            data.dwInfoFlags = if status.warning {
                NIIF_WARNING
            } else {
                NIIF_INFO
            };
            copy_text(&mut data.szInfoTitle, "Mouse Pair Watch");
            copy_text(&mut data.szInfo, &status.text);
        }
    }
    unsafe { Shell_NotifyIconW(action, &data).ok()? };
    Ok(())
}

fn startup_path() -> Result<PathBuf> {
    let path = unsafe {
        use windows::Win32::System::Com::CoTaskMemFree;
        let pointer = SHGetKnownFolderPath(&FOLDERID_Startup, KNOWN_FOLDER_FLAG(0), None)?;
        let path = pointer.to_string();
        CoTaskMemFree(Some(pointer.0.cast()));
        path?
    };
    Ok(PathBuf::from(path).join("Mouse Pair Watch.lnk"))
}

fn set_startup(enabled: bool) -> Result<()> {
    let path = startup_path()?;
    if !enabled {
        match std::fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
    let exe = std::env::current_exe()?;
    let target = exe.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let destination = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(target.as_ptr()))?;
        link.SetArguments(w!("--startup"))?;
        let file: IPersistFile = link.cast()?;
        file.Save(PCWSTR(destination.as_ptr()), true)?;
    }
    Ok(())
}

fn open(hwnd: HWND, target: PCWSTR, parameters: PCWSTR, error: &'static str) -> Result<()> {
    let result = unsafe {
        ShellExecuteW(
            Some(hwnd),
            w!("open"),
            target,
            parameters,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        return Err(error.into());
    }
    Ok(())
}

fn open_bluetooth_settings(hwnd: HWND) -> Result<()> {
    diagnostics::record("bluetooth_settings_requested", "");
    open(
        hwnd,
        w!("ms-settings:bluetooth"),
        PCWSTR::null(),
        "Windows could not open Bluetooth settings.",
    )
}

impl App {
    fn update_icon(&mut self, hwnd: HWND, source: &str) {
        let action = if self.icon_visible {
            NIM_MODIFY
        } else {
            NIM_ADD
        };
        match icon(hwnd, &self.status, action) {
            Ok(()) => {
                if !self.icon_visible {
                    diagnostics::record("tray_icon_registered", format_args!("source={source}"));
                }
                self.icon_visible = true;
            }
            Err(error) => {
                if source != "retry" {
                    diagnostics::record(
                        "tray_icon_error",
                        format_args!("source={source} {error:?}"),
                    );
                }
                self.icon_visible = false;
                self.retry_icon_at = Instant::now() + Duration::from_secs(1);
            }
        }
    }

    fn show(&mut self, hwnd: HWND, status: Status) {
        let caption = wide(&format!("Mouse Pair Watch - {}", status.text));
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(caption.as_ptr()));
        }
        self.status = status;
        if self.icon_visible {
            self.update_icon(hwnd, "status_update");
        }
    }

    fn warning(&mut self, hwnd: HWND, message: String) {
        diagnostics::record("tray_warning", format_args!("{message:?}"));
        self.show(
            hwnd,
            Status {
                state: self.status.state,
                can_release: self.status.can_release,
                text: message,
                notify: true,
                warning: true,
            },
        );
    }

    fn menu(&mut self, hwnd: HWND) -> Result<()> {
        let menu = unsafe { CreatePopupMenu()? };
        let result = (|| -> Result<usize> {
            let mut cursor = POINT::default();
            let label = wide(&self.status.text.replace('&', "&&"));
            let toggle = match (
                self.status.state == TrayState::Searching,
                self.status.can_release,
                self.hotkey,
            ) {
                (true, _, true) => w!("Stop watching\tCtrl+Alt+M"),
                (false, true, true) => w!("Release mouse\tCtrl+Alt+M"),
                (false, false, true) => w!("Watch for mouse\tCtrl+Alt+M"),
                (true, _, false) => w!("Stop watching"),
                (false, true, false) => w!("Release mouse"),
                (false, false, false) => w!("Watch for mouse"),
            };
            let startup = startup_path()?.is_file();
            unsafe {
                GetCursorPos(&mut cursor)?;
                AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(label.as_ptr()))?;
                let sub = CreatePopupMenu()?;
                let mouse_label = if self.selected.is_empty() {
                    "Choose mouse".to_owned()
                } else {
                    format!("Mouse: {}", self.selected.replace('&', "&&"))
                };
                let mouse_label = wide(&mouse_label);
                if let Err(error) =
                    AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(mouse_label.as_ptr()))
                {
                    let _ = DestroyMenu(sub);
                    return Err(error.into());
                }
                if self.mice.is_empty() {
                    AppendMenuW(
                        sub,
                        MF_STRING | MF_GRAYED,
                        0,
                        w!("No paired Bluetooth LE mice found"),
                    )?;
                }
                for (index, name) in self.mice.iter().enumerate() {
                    let text = wide(&name.replace('&', "&&"));
                    let flags = if *name == self.selected {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                    AppendMenuW(
                        sub,
                        MF_STRING | flags,
                        FIRST_MOUSE + index,
                        PCWSTR(text.as_ptr()),
                    )?;
                }
                AppendMenuW(sub, MF_SEPARATOR, 0, None)?;
                AppendMenuW(sub, MF_STRING, 6, w!("Refresh paired mice"))?;
                AppendMenuW(menu, MF_STRING, 1, toggle)?;
                if !self.status.can_release {
                    AppendMenuW(menu, MF_STRING, 2, w!("Release saved pairing"))?;
                }
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
                let check = if startup { MF_CHECKED } else { MF_UNCHECKED };
                AppendMenuW(menu, MF_STRING | check, 3, w!("Launch at sign-in"))?;
                AppendMenuW(menu, MF_STRING, 5, w!("Open Bluetooth settings"))?;
                AppendMenuW(menu, MF_STRING, 7, w!("Open diagnostic log"))?;
                AppendMenuW(menu, MF_STRING, 4, w!("Exit"))?;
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
            }
        })();
        unsafe {
            let _ = DestroyMenu(menu);
        }
        let command = result?;
        if command != 0 {
            unsafe {
                PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(command), LPARAM(0))?;
            }
        }
        Ok(())
    }

    fn toggle(&self, source: &str) -> Result<()> {
        let received = Instant::now();
        diagnostics::record("toggle_received", format_args!("source={source}"));
        Ok(self.commands.send(Event::Toggle(received))?)
    }

    fn command(&self, hwnd: HWND, command: usize) -> Result<()> {
        match command {
            1 => self.toggle("tray")?,
            2 => {
                diagnostics::record("release_requested", "source=tray");
                self.commands.send(Event::Release)?;
            }
            3 => set_startup(!startup_path()?.is_file())?,
            4 => unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))? },
            5 => open_bluetooth_settings(hwnd)?,
            6 => self.commands.send(Event::RefreshMice)?,
            7 => {
                let path = diagnostics::path()?;
                if !path.is_file() {
                    return Err("The diagnostic log is unavailable.".into());
                }
                let parameters = wide(&format!("\"{}\"", path.display()));
                open(
                    hwnd,
                    w!("notepad.exe"),
                    PCWSTR(parameters.as_ptr()),
                    "Windows could not open the diagnostic log.",
                )?;
            }
            command if command >= FIRST_MOUSE => {
                if let Some(name) = self.mice.get(command - FIRST_MOUSE) {
                    self.commands.send(Event::SelectMouse(name.clone()))?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_CLOSE {
        diagnostics::record("app_close_requested", "");
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    if message == WM_ENDSESSION && wparam.0 != 0 {
        diagnostics::record(
            "windows_session_ending",
            format_args!("flags={:#x}", lparam.0),
        );
    }
    if message == WM_DESTROY {
        APP.with(|app| {
            if let Ok(mut app) = app.try_borrow_mut()
                && let Some(app) = app.take()
            {
                let _ = app.commands.send(Event::Shutdown);
                let _ = icon(hwnd, &app.status, NIM_DELETE);
            }
        });
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY);
            let _ = UnregisterHotKey(Some(hwnd), SETTINGS_HOTKEY);
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    let handled = APP.with(|app| {
        let Ok(mut app) = app.try_borrow_mut() else {
            return false;
        };
        let Some(app) = app.as_mut() else {
            return false;
        };
        match message {
            TRAY if matches!(
                lparam.0 as u32,
                WM_LBUTTONUP | WM_RBUTTONUP | WM_CONTEXTMENU
            ) =>
            {
                if let Err(error) = app.menu(hwnd) {
                    app.warning(hwnd, error.to_string());
                }
            }
            WM_HOTKEY if wparam.0 == HOTKEY as usize => {
                if let Err(error) = app.toggle("hotkey") {
                    app.warning(hwnd, error.to_string());
                }
            }
            WM_HOTKEY if wparam.0 == SETTINGS_HOTKEY as usize => {
                if let Err(error) = open_bluetooth_settings(hwnd) {
                    app.warning(hwnd, error.to_string());
                }
            }
            WM_COMMAND => {
                if let Err(error) = app.command(hwnd, wparam.0 & 0xffff) {
                    app.warning(hwnd, error.to_string());
                }
            }
            WM_TIMER if wparam.0 == TIMER => {
                while let Ok(update) = app.reports.try_recv() {
                    match update {
                        Update::State(status) => app.show(hwnd, status),
                        Update::Mice { names, selected } => {
                            app.mice = names;
                            app.selected = selected;
                        }
                    }
                }
                if !app.icon_visible && Instant::now() >= app.retry_icon_at {
                    app.update_icon(hwnd, "retry");
                }
            }
            message if message == app.taskbar_created && message != 0 => {
                app.icon_visible = false;
                app.update_icon(hwnd, "taskbar_created");
            }
            _ => return false,
        }
        true
    });
    if handled {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
}

pub fn quit() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(CLASS, None) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

struct AppMutex(windows::Win32::Foundation::HANDLE);
impl Drop for AppMutex {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn run(name: String, source: &str) -> Result<()> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\MousePairWatch.App"))?;
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let _mutex = AppMutex(mutex);
        if exists {
            diagnostics::record("app_already_running", format_args!("source={source}"));
            return Ok(());
        }
        diagnostics::record(
            "app_started",
            format_args!("version={} source={source}", env!("CARGO_PKG_VERSION")),
        );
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
            TITLE,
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
        let status = Status {
            state: TrayState::Idle,
            can_release: false,
            text: "Checking the saved mouse pairing".into(),
            notify: false,
            warning: false,
        };
        let hotkey_registration = RegisterHotKey(
            Some(hwnd),
            HOTKEY,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            u32::from(b'M'),
        );
        diagnostics::record(
            "hotkey_registration",
            format_args!("{hotkey_registration:?}"),
        );
        let hotkey = hotkey_registration.is_ok();
        let _ = RegisterHotKey(
            Some(hwnd),
            SETTINGS_HOTKEY,
            MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            u32::from(b'M'),
        );
        let (commands, incoming) = channel();
        let (reports, updates) = channel();
        let worker_commands = commands.clone();
        let worker = std::thread::spawn(move || {
            if let Err(error) = bluetooth::run(name, incoming, worker_commands, reports.clone()) {
                diagnostics::record("bluetooth_worker_error", format_args!("{error:?}"));
                let _ = reports.send(Update::State(Status {
                    state: TrayState::Idle,
                    can_release: false,
                    text: error.to_string(),
                    notify: true,
                    warning: true,
                }));
            }
        });
        let mut app = App {
            commands,
            reports: updates,
            mice: Vec::new(),
            selected: String::new(),
            status,
            hotkey,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            icon_visible: false,
            retry_icon_at: Instant::now(),
        };
        app.update_icon(hwnd, "startup");
        if !hotkey {
            app.warning(
                hwnd,
                "Ctrl+Alt+M is in use. Exit Mouse Reconnect or use the tray menu.".into(),
            );
        }
        APP.with(|slot| {
            *slot.borrow_mut() = Some(app);
        });
        SetTimer(Some(hwnd), TIMER, 200, None);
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
        // Shutdown is queued with other commands so a release already in progress can finish.
        let _ = worker.join();
        diagnostics::record("app_exited", "");
    }
    Ok(())
}
