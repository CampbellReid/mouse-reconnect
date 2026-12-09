use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use windows::Win32::System::SystemInformation::GetSystemTime;

use crate::{Result, settings};

const MAX_LOG_BYTES: u64 = 256 * 1024;
static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn path() -> Result<PathBuf> {
    Ok(settings::data_dir()?.join("diagnostics.log"))
}

pub fn record(event: &str, details: impl Display) {
    let now = unsafe { GetSystemTime() };
    let line = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z pid={} {event} {details}\r\n",
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
        now.wMilliseconds,
        std::process::id(),
    );
    if let (Ok(_guard), Ok(folder)) = (LOG_LOCK.lock(), settings::data_dir()) {
        // A full or unavailable log must not interfere with Bluetooth or the tray.
        let _ = append(&folder, &line);
    }
}

pub fn elapsed(event: &str, started: Instant, details: impl Display) {
    record(
        event,
        format_args!("elapsed_ms={} {details}", started.elapsed().as_millis()),
    );
}

fn append(folder: &Path, line: &str) -> io::Result<()> {
    let path = folder.join("diagnostics.log");
    match fs::metadata(&path) {
        Ok(info) if info.len() + line.len() as u64 > MAX_LOG_BYTES => {
            fs::rename(&path, folder.join("diagnostics.previous.log"))?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir_all(folder)?,
        Err(error) => return Err(error),
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_preserves_the_latest_previous_log() -> io::Result<()> {
        let folder =
            std::env::temp_dir().join(format!("mouse-pair-watch-log-{}", std::process::id()));
        fs::create_dir_all(&folder)?;
        let current = folder.join("diagnostics.log");
        let previous = folder.join("diagnostics.previous.log");
        fs::write(&previous, "older log\r\n")?;
        let full = "x".repeat(MAX_LOG_BYTES as usize);
        fs::write(&current, &full)?;
        append(&folder, "new event\r\n")?;
        let saved = fs::read_to_string(&previous)?;
        let active = fs::read_to_string(&current)?;
        fs::remove_file(current)?;
        fs::remove_file(previous)?;
        fs::remove_dir(folder)?;
        assert_eq!(saved, full);
        assert_eq!(active, "new event\r\n");
        Ok(())
    }
}
