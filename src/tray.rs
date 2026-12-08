use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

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
    wide,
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
        let file: IPersistFile = link.cast()?;
        file.Save(PCWSTR(destination.as_ptr()), true)?;
    }
    Ok(())
}

fn open_bluetooth_settings(hwnd: HWND) -> Result<()> {
    let result = unsafe {
        ShellExecuteW(
            Some(hwnd),
            w!("open"),
            w!("ms-settings:bluetooth"),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        return Err("Windows could not open Bluetooth settings.".into());
    }
    Ok(())
}
impl App {
    fn show(&mut self, hwnd: HWND, status: Status) {
        let caption = wide(&format!("Mouse Pair Watch - {}", status.text));
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(caption.as_ptr()));
        }
        self.status = status;
        let _ = icon(hwnd, &self.status, NIM_MODIFY);
    }

    fn warning(&mut self, hwnd: HWND, message: String) {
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

    fn command(&self, hwnd: HWND, command: usize) -> Result<()> {
        match command {
            1 => {
                self.commands.send(Event::Toggle)?;
            }
            2 => {
                self.commands.send(Event::Release)?;
            }
            3 => set_startup(!startup_path()?.is_file())?,
            4 => unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))? },
            5 => open_bluetooth_settings(hwnd)?,
            6 => self.commands.send(Event::RefreshMice)?,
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
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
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
                if let Err(error) = app.commands.send(Event::Toggle) {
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
            }
            message if message == app.taskbar_created && message != 0 => {
                let _ = icon(hwnd, &app.status, NIM_ADD);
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

pub fn run(name: String) -> Result<()> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\MousePairWatch.App"))?;
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let _mutex = AppMutex(mutex);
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
        icon(hwnd, &status, NIM_ADD)?;
        let hotkey = RegisterHotKey(
            Some(hwnd),
            HOTKEY,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            u32::from(b'M'),
        )
        .is_ok();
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
        };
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
    }
    Ok(())
}
