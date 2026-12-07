use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HLOCAL, LocalFree, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
};
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    IShellLinkW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId, SW_HIDE};
use windows::core::{BSTR, Interface, PCWSTR, PWSTR, w};

use crate::{Result, bluetooth, wide};

const TASK_PREFIX: &str = "Mouse Reconnect Tray ";

fn task_folder() -> Result<ITaskFolder> {
    unsafe {
        let scheduler: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        scheduler.Connect(&empty, &empty, &empty, &empty)?;
        Ok(scheduler.GetFolder(&BSTR::from("\\"))?)
    }
}

fn pnp_path() -> Result<String> {
    // Resolve the system directory through Windows, without environment overrides.
    let mut buffer = [0u16; 512];
    let size = unsafe {
        windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buffer))
    };
    if size == 0 || size as usize >= buffer.len() {
        return Err("Windows did not return its system directory.".into());
    }
    Ok(format!(
        "{}\\pnputil.exe",
        String::from_utf16_lossy(&buffer[..size as usize])
    ))
}

fn task_name(address: &str, enable: bool) -> String {
    format!(
        "{TASK_PREFIX}{} {address}",
        if enable { "enable" } else { "disable" }
    )
}

fn task_arguments(node: &str, enable: bool) -> String {
    format!(
        "/{}-device \"{node}\"",
        if enable { "enable" } else { "disable" }
    )
}

fn matches_task(task: &IRegisteredTask, executable: &str, arguments: &str) -> Result<bool> {
    unsafe {
        let definition = task.Definition()?;
        let actions = definition.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        if count != 1 {
            return Ok(false);
        }
        let action: IExecAction = actions.get_Item(1)?.cast()?;
        definition.Triggers()?.Count(&mut count)?;
        let (mut path, mut args) = (BSTR::new(), BSTR::new());
        action.Path(&mut path)?;
        action.Arguments(&mut args)?;
        Ok(count == 0
            && path.to_string().eq_ignore_ascii_case(executable)
            && args.to_string().eq_ignore_ascii_case(arguments))
    }
}

pub fn authorized(address: &str, node: &str) -> Result<bool> {
    let executable = pnp_path()?;
    let folder = task_folder()?;
    for enable in [true, false] {
        let task = unsafe { folder.GetTask(&BSTR::from(task_name(address, enable))) };
        match task {
            Ok(task) if matches_task(&task, &executable, &task_arguments(node, enable))? => {}
            _ => return Ok(false),
        }
    }
    Ok(true)
}

pub fn register(address: &str, sid: &str) -> Result<()> {
    if !sid.starts_with("S-1-")
        || sid.len() > 128
        || !sid[4..]
            .split('-')
            .all(|segment| !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("Invalid Windows user SID.".into());
    }
    let node = bluetooth::verified_node(address)?;
    let executable = pnp_path()?;
    let folder = task_folder()?;
    let user = VARIANT::from("SYSTEM");
    let empty = VARIANT::default();
    // The caller can read and run the task. Only Administrators and SYSTEM can edit it.
    let security =
        VARIANT::from(format!("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;{sid})").as_str());
    unsafe {
        let scheduler: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        scheduler.Connect(&empty, &empty, &empty, &empty)?;
        for enable in [true, false] {
            let definition = scheduler.NewTask(0)?;
            definition.RegistrationInfo()?.SetDescription(&BSTR::from(
                "On-demand enable or disable for one Bluetooth mouse.",
            ))?;
            let settings = definition.Settings()?;
            settings.SetAllowDemandStart(VARIANT_TRUE)?;
            settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
            settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
            settings.SetExecutionTimeLimit(&BSTR::from("PT30S"))?;
            settings.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW)?;
            let action: IExecAction = definition.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            action.SetPath(&BSTR::from(executable.as_str()))?;
            action.SetArguments(&BSTR::from(task_arguments(&node, enable)))?;
            folder.RegisterTaskDefinition(
                &BSTR::from(task_name(address, enable)),
                &definition,
                (TASK_CREATE_OR_UPDATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0) as i32,
                &user,
                &empty,
                TASK_LOGON_SERVICE_ACCOUNT,
                &security,
            )?;
        }
    }
    Ok(())
}

pub fn unregister() -> Result<()> {
    let folder = task_folder()?;
    unsafe {
        let tasks = folder.GetTasks(0)?;
        let mut remove = Vec::new();
        for i in 1..=tasks.Count()? {
            let task = tasks.get_Item(&VARIANT::from(i))?;
            let name = task.Name()?.to_string();
            let Some(suffix) = name.strip_prefix(TASK_PREFIX) else {
                continue;
            };
            let Some((verb, address)) = suffix.split_once(' ') else {
                continue;
            };
            if !matches!(verb, "enable" | "disable") || !bluetooth::valid_address(address) {
                continue;
            }
            if verb == "disable"
                && let Ok(restore) = folder.GetTask(&BSTR::from(task_name(address, true)))
                && task.LastRunTime()? > restore.LastRunTime()?
                && let Ok(node) = bluetooth::verified_node(address)
                && bluetooth::node_disabled(&node)
            {
                // Leave a mouse released by this app usable after uninstall.
                run_device_task(address, &node, true)?;
            }
            remove.push(name);
        }
        for name in remove {
            folder.DeleteTask(&BSTR::from(name), 0)?;
        }
    }
    Ok(())
}

pub fn reenable_released(address: &str) -> Result<bool> {
    let folder = task_folder()?;
    let task = unsafe { folder.GetTask(&BSTR::from(task_name(address, true))) };
    let Ok(task) = task else { return Ok(false) };
    let node = unsafe {
        let action: IExecAction = task.Definition()?.Actions()?.get_Item(1)?.cast()?;
        let mut arguments = BSTR::new();
        action.Arguments(&mut arguments)?;
        let args = arguments.to_string();
        let Some(node) = args
            .strip_prefix("/enable-device \"")
            .and_then(|arg| arg.strip_suffix('"'))
        else {
            return Ok(false);
        };
        if bluetooth::remote_address(node) != Some(address) || !bluetooth::node_disabled(node) {
            return Ok(false);
        }
        node.to_owned()
    };
    run_device_task(address, &node, true)?;
    Ok(true)
}
pub fn set_device(mouse: &bluetooth::Mouse, enable: bool) -> Result<()> {
    run_device_task(&mouse.address, &mouse.node, enable)
}

fn run_device_task(address: &str, node: &str, enable: bool) -> Result<()> {
    let executable = pnp_path()?;
    let folder = task_folder()?;
    unsafe {
        let task = folder.GetTask(&BSTR::from(task_name(address, enable)))?;
        if !matches_task(&task, &executable, &task_arguments(node, enable))? {
            return Err("The Windows task does not match the selected mouse. Select it again to repair authorization.".into());
        }
        if bluetooth::node_in_state(node, enable) {
            return Ok(());
        }
        let previous_run = task.LastRunTime()?;
        task.Run(&VARIANT::default())?;
        let timer = Instant::now();
        loop {
            // Task Scheduler may still show Running after Plug and Play changes the device.
            if bluetooth::node_in_state(node, enable) {
                return Ok(());
            }
            let current = folder.GetTask(&BSTR::from(task_name(address, enable)))?;
            if !matches!(current.State()?, TASK_STATE_RUNNING | TASK_STATE_QUEUED)
                && current.LastRunTime()? > previous_run
            {
                let code = current.LastTaskResult()?;
                if code != 0 && code != 0x41301 {
                    return Err(format!(
                        "Windows could not change the mouse device (task result {code:#x})."
                    )
                    .into());
                }
            }
            if timer.elapsed() >= Duration::from_secs(32) {
                let action = if enable { "enable" } else { "disable" };
                return Err(format!(
                    "Windows did not {action} the selected mouse in time. You can retry from the tray."
                ).into());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}
fn process_sid(process: HANDLE) -> Result<String> {
    unsafe {
        let mut raw = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut raw)?;
        let token = Handle(raw);
        let mut bytes = 0;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut bytes);
        let mut buffer = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            bytes,
            &mut bytes,
        )?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid?)
    }
}

pub fn current_sid() -> Result<String> {
    process_sid(unsafe { GetCurrentProcess() })
}

pub fn desktop_sid() -> Result<String> {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let window = GetShellWindow();
        let mut process_id = 0;
        GetWindowThreadProcessId(window, Some(&mut process_id));
        if process_id != 0
            && let Ok(shell) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id)
            && let Ok(sid) = process_sid(Handle(shell).0)
        {
            return Ok(sid);
        }
    }
    current_sid()
}
pub struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn request_authorization(address: &str) -> Result<()> {
    let executable: Vec<u16> = std::env::current_exe()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let args = wide(&format!("--authorize {address} {}", current_sid()?));
    let mut request = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(executable.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut request)?;
        let process = Handle(request.hProcess);
        WaitForSingleObject(process.0, u32::MAX);
        let mut code = 1;
        GetExitCodeProcess(process.0, &mut code)?;
        if code != 0 {
            return Err("Windows did not authorize the selected mouse.".into());
        }
    }
    Ok(())
}

fn startup_path() -> Result<std::path::PathBuf> {
    let appdata =
        std::env::var_os("APPDATA").ok_or("Windows did not return the Startup folder.")?;
    Ok(Path::new(&appdata)
        .join("Microsoft/Windows/Start Menu/Programs/Startup/Mouse Reconnect Tray.lnk"))
}

pub fn startup_enabled() -> bool {
    startup_path().is_ok_and(|path| path.is_file())
}

pub fn set_startup(enabled: bool) -> Result<()> {
    let path = startup_path()?;
    if !enabled {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        return Ok(());
    }
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let exe = std::env::current_exe()?;
    let target: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let filename: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(target.as_ptr()))?;
        link.SetDescription(w!("Launch Mouse Reconnect in the notification area"))?;
        let file: IPersistFile = link.cast()?;
        file.Save(PCWSTR(filename.as_ptr()), true)?;
    }
    Ok(())
}
pub fn remove_legacy_hotkey() -> Result<()> {
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return Ok(());
    };
    let path =
        Path::new(&appdata).join("Microsoft/Windows/Start Menu/Programs/Mouse Reconnect.lnk");
    if !path.exists() {
        return Ok(());
    }
    let filename: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        file.Load(PCWSTR(filename.as_ptr()), STGM_READ)?;
        let mut target = [0u16; 1024];
        link.GetPath(&mut target, std::ptr::null_mut(), 0)?;
        let target =
            String::from_utf16_lossy(target.split(|&ch| ch == 0).next().unwrap_or_default());
        let target = Path::new(&target);
        if target
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Connect Mouse.cmd"))
            && target.with_file_name("Mouse-Reconnect.ps1").is_file()
        {
            link.SetHotkey(0)?;
            file.Save(PCWSTR(filename.as_ptr()), true)?;
        }
    }
    Ok(())
}
