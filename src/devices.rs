use std::collections::BTreeSet;

use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::DEVPKEY_Device_Parent;
use windows::core::{PCWSTR, w};

use crate::{Result, wide};

pub fn valid_address(address: &str) -> bool {
    address.len() == 12 && address.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn remote_address(node: &str) -> Option<&str> {
    let rest = node.strip_prefix("BTHLE\\DEV_")?;
    let (address, _) = rest.split_once('\\')?;
    valid_address(address).then_some(address)
}

fn locate(node: &str) -> Option<u32> {
    let node = wide(node);
    let mut handle = 0;
    let status = unsafe {
        CM_Locate_DevNodeW(
            &mut handle,
            PCWSTR(node.as_ptr()),
            CM_LOCATE_DEVNODE_PHANTOM,
        )
    };
    (status == CR_SUCCESS).then_some(handle)
}

fn parent(node: &str) -> Option<String> {
    // The parent property also works for the cached HID node of a disconnected mouse.
    let handle = locate(node)?;
    let mut buffer = [0u16; 512];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let mut kind = Default::default();
    let result = unsafe {
        CM_Get_DevNode_PropertyW(
            handle,
            &DEVPKEY_Device_Parent,
            &mut kind,
            Some(buffer.as_mut_ptr().cast()),
            &mut size,
            0,
        )
    };
    if result != CR_SUCCESS {
        return None;
    }
    Some(String::from_utf16_lossy(buffer.split(|&ch| ch == 0).next()?).to_ascii_uppercase())
}

pub fn mouse_addresses() -> Result<BTreeSet<String>> {
    let class = w!("{4d36e96f-e325-11ce-bfc1-08002be10318}");
    let mut size = 0;
    let mut buffer;
    loop {
        let result =
            unsafe { CM_Get_Device_ID_List_SizeW(&mut size, class, CM_GETIDLIST_FILTER_CLASS) };
        if result != CR_SUCCESS {
            return Err(format!("Windows could not list mouse devices ({:#x}).", result.0).into());
        }
        buffer = vec![0u16; size as usize];
        let result =
            unsafe { CM_Get_Device_ID_ListW(class, &mut buffer, CM_GETIDLIST_FILTER_CLASS) };
        if result == CR_BUFFER_SMALL {
            continue;
        }
        if result != CR_SUCCESS {
            return Err(format!("Windows could not read mouse devices ({:#x}).", result.0).into());
        }
        break;
    }

    let mut nodes = BTreeSet::new();
    for item in buffer
        .split(|&ch| ch == 0)
        .take_while(|item| !item.is_empty())
    {
        let mut id = String::from_utf16_lossy(item).to_ascii_uppercase();
        for _ in 0..12 {
            if let Some(address) = remote_address(&id) {
                nodes.insert(address.to_owned());
                break;
            }
            let Some(next) = parent(&id) else { break };
            id = next;
        }
    }
    Ok(nodes)
}
