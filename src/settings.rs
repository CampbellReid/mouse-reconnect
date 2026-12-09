use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::PCWSTR;

use crate::Result;

pub fn data_dir() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or("Windows did not return Local AppData.")?;
    Ok(PathBuf::from(base).join("Mouse Pair Watch"))
}

pub fn load() -> Result<Option<String>> {
    load_from(&data_dir()?.join("mouse-name.txt"))
}

fn load_from(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(name) if name.trim().is_empty() => Ok(None),
        Ok(name) => Ok(Some(name)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn save(name: &str) -> Result<()> {
    save_to(&data_dir()?.join("mouse-name.txt"), name)
}

fn save_to(destination: &Path, name: &str) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or("The preference file has no parent directory.")?;
    std::fs::create_dir_all(parent)?;
    let temporary = parent.join(format!("mouse-name.{}.tmp", std::process::id()));
    std::fs::write(&temporary, name)?;
    let from: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
    let moved = unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    Ok(moved?)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_name_survives_reload_and_can_be_replaced() -> Result<()> {
        let folder =
            std::env::temp_dir().join(format!("mouse-pair-watch-test-{}", std::process::id()));
        let file = folder.join("mouse-name.txt");
        assert_eq!(load_from(&file)?, None);
        let first = "Living Room Mouse";
        save_to(&file, first)?;
        assert_eq!(load_from(&file)?.as_deref(), Some(first));
        let second = "Mouse \u{2122}";
        save_to(&file, second)?;
        let saved = load_from(&file)?;
        std::fs::remove_file(&file)?;
        std::fs::remove_dir(&folder)?;
        assert_eq!(saved.as_deref(), Some(second));
        Ok(())
    }
}
