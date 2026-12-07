use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::{
    BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice,
    GenericAttributeProfile::GattSession,
};
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationKind, DevicePairingResultStatus,
    DeviceUnpairingResultStatus,
};
use windows::Foundation::IPropertyValue;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::DEVPKEY_Device_Parent;
use windows::core::{HSTRING, Interface, PCWSTR, w};

use crate::{Result, wide};

const ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CONNECTABLE: &str = "System.Devices.Aep.Bluetooth.Le.IsConnectable";

#[derive(Clone, Debug)]
pub struct Mouse {
    pub address: String,
    pub name: String,
    pub node: String,
    pub connected: bool,
    pub disabled: bool,
    low_energy: bool,
    endpoint: Option<DeviceInformation>,
}

pub fn valid_address(address: &str) -> bool {
    address.len() == 12 && address.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn formatted_address(address: &str) -> String {
    address
        .as_bytes()
        .chunks(2)
        .map(|p| std::str::from_utf8(p).unwrap_or("?"))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn remote_address(node: &str) -> Option<&str> {
    let (bus, rest) = node.split_once('\\')?;
    if !matches!(bus, "BTHLE" | "BTHENUM") {
        return None;
    }
    let (device, instance) = rest.split_once('\\')?;
    let address = device.strip_prefix("DEV_")?;
    if !valid_address(address)
        || instance.is_empty()
        || !instance
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'&' || b == b'_')
    {
        return None;
    }
    Some(address)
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

fn problem(node: &str) -> Option<CM_PROB> {
    let mut flags = CM_DEVNODE_STATUS_FLAGS(0);
    let mut problem = CM_PROB(0);
    let status = unsafe { CM_Get_DevNode_Status(&mut flags, &mut problem, locate(node)?, 0) };
    (status == CR_SUCCESS).then_some(problem)
}

pub fn node_in_state(node: &str, enabled: bool) -> bool {
    let expected = if enabled {
        CM_PROB(0)
    } else {
        CM_PROB_DISABLED
    };
    problem(node) == Some(expected)
}

pub fn node_disabled(node: &str) -> bool {
    node_in_state(node, false)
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

fn mouse_nodes() -> Result<BTreeMap<String, String>> {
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

    let mut nodes = BTreeMap::new();
    for item in buffer
        .split(|&ch| ch == 0)
        .take_while(|item| !item.is_empty())
    {
        let mut id = String::from_utf16_lossy(item).to_ascii_uppercase();
        for _ in 0..12 {
            if let Some(address) = remote_address(&id) {
                nodes.insert(address.to_owned(), id);
                break;
            }
            let Some(next) = parent(&id) else { break };
            id = next;
        }
    }
    Ok(nodes)
}

pub fn verified_node(address: &str) -> Result<String> {
    if !valid_address(address) {
        return Err("Invalid Bluetooth address.".into());
    }
    mouse_nodes()?
        .remove(&address.to_ascii_uppercase())
        .ok_or_else(|| "Windows has no saved Bluetooth mouse at this address.".into())
}

fn property(info: &DeviceInformation, name: &str) -> Option<IPropertyValue> {
    info.Properties()
        .ok()?
        .Lookup(&HSTRING::from(name))
        .ok()?
        .cast()
        .ok()
}

fn endpoint_address(info: &DeviceInformation) -> Option<String> {
    let address = property(info, ADDRESS)?
        .GetString()
        .ok()?
        .to_string()
        .replace(':', "")
        .to_ascii_uppercase();
    valid_address(&address).then_some(address)
}

fn flag(info: &DeviceInformation, name: &str) -> bool {
    property(info, name)
        .and_then(|value| value.GetBoolean().ok())
        .unwrap_or(false)
}

fn scan(selector: &HSTRING, timeout: Duration) -> Result<Vec<DeviceInformation>> {
    let properties = windows_collections::IIterable::from(vec![
        HSTRING::from(ADDRESS),
        HSTRING::from(CONNECTED),
        HSTRING::from(CONNECTABLE),
    ]);
    let operation = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        selector,
        &properties,
        DeviceInformationKind::AssociationEndpoint,
    )?;
    Ok(wait(operation, timeout)?.into_iter().collect())
}

pub fn wait<T: windows::core::RuntimeType + 'static>(
    operation: windows_future::IAsyncOperation<T>,
    timeout: Duration,
) -> Result<T> {
    let timer = Instant::now();
    while operation.Status()? == windows_future::AsyncStatus::Started {
        if timer.elapsed() >= timeout {
            let _ = operation.Cancel();
            return Err("Windows Bluetooth did not respond in time.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(operation.GetResults()?)
}

pub fn list() -> Result<Vec<Mouse>> {
    let nodes = mouse_nodes()?;
    let mut found = BTreeMap::new();
    for low_energy in [true, false] {
        let selector = if low_energy {
            BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)?
        } else {
            BluetoothDevice::GetDeviceSelectorFromPairingState(true)?
        };
        for info in scan(&selector, Duration::from_secs(8))? {
            let Some(address) = endpoint_address(&info) else {
                continue;
            };
            let Some(node) = nodes.get(&address) else {
                continue;
            };
            let mouse = Mouse {
                address: address.clone(),
                name: info.Name()?.to_string(),
                node: node.clone(),
                connected: flag(&info, CONNECTED) && !node_disabled(node),
                disabled: node_disabled(node),
                low_energy,
                endpoint: Some(info),
            };
            if !found
                .get(&address)
                .is_some_and(|existing: &Mouse| existing.connected)
            {
                found.insert(address, mouse);
            }
        }
    }
    // A disabled node can vanish from WinRT enumeration. Keep it selectable for re-enabling.
    for (address, node) in nodes {
        if found.contains_key(&address) || problem(&node) != Some(CM_PROB_DISABLED) {
            continue;
        }
        found.insert(
            address.clone(),
            Mouse {
                address,
                name: "Bluetooth mouse".into(),
                low_energy: node.starts_with("BTHLE\\"),
                node,
                connected: false,
                disabled: true,
                endpoint: None,
            },
        );
    }
    Ok(found.into_values().collect())
}

pub fn connected(address: &str) -> Result<bool> {
    Ok(list()?
        .iter()
        .any(|mouse| mouse.address == address && mouse.connected))
}

pub fn connect(mouse: &Mouse) -> Result<bool> {
    if let Some(info) = &mouse.endpoint
        && mouse.low_energy
    {
        let device = wait(
            BluetoothLEDevice::FromIdAsync(&info.Id()?)?,
            Duration::from_secs(8),
        )?;
        if device.ConnectionStatus()? == BluetoothConnectionStatus::Connected {
            return Ok(true);
        }
        let session = wait(
            GattSession::FromDeviceIdAsync(&device.BluetoothDeviceId()?)?,
            Duration::from_secs(8),
        )?;
        if session.CanMaintainConnection()? {
            session.SetMaintainConnection(true)?;
            let timer = Instant::now();
            while timer.elapsed() < Duration::from_secs(8) {
                if device.ConnectionStatus()? == BluetoothConnectionStatus::Connected {
                    return Ok(true);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        return Ok(false);
    }

    let timer = Instant::now();
    while timer.elapsed() < Duration::from_secs(8) {
        if connected(&mouse.address)? {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(false)
}

pub fn pair(mouse: &Mouse) -> Result<Option<String>> {
    if !mouse.low_energy {
        return Err("Open Windows Bluetooth settings to pair this mouse again.".into());
    }
    if !crate::confirm(
        "Pair mouse",
        "Hold the pairing button on the mouse until its light blinks, then click OK. Windows may ask you to confirm pairing.",
    ) {
        return Ok(None);
    }
    let selector = BluetoothLEDevice::GetDeviceSelectorFromPairingState(false)?;
    let find = |address: Option<&str>| -> Result<Option<DeviceInformation>> {
        let mut results = Vec::new();
        for info in scan(&selector, Duration::from_secs(36))? {
            if !flag(&info, CONNECTABLE) || !info.Pairing()?.CanPair()? {
                continue;
            }
            let matches = endpoint_address(&info).is_some_and(|id| {
                address.map_or_else(|| id == mouse.address, |expected| id == expected)
            });
            if matches {
                return Ok(Some(info));
            }
            if address.is_none() && info.Name()?.to_string() == mouse.name {
                results.push(info);
            }
        }
        match results.len() {
            0 | 1 => Ok(results.pop()),
            _ => Err("Several nearby devices have this mouse name.".into()),
        }
    };

    let mut candidate = find(None)?;
    if candidate.is_none() {
        let saved = list()?
            .into_iter()
            .find(|entry| entry.address == mouse.address);
        if saved.as_ref().is_some_and(|entry| entry.connected) {
            return Ok(Some(mouse.address.clone()));
        }
        if let Some(saved) = saved.and_then(|entry| entry.endpoint)
            && flag(&saved, CONNECTABLE)
            && crate::confirm(
                "Replace saved pairing",
                "Windows sees this mouse nearby but still has an old pairing. Replace that pairing on this PC?",
            )
        {
            let result =
                wait(saved.Pairing()?.UnpairAsync()?, Duration::from_secs(20))?.Status()?;
            if !matches!(
                result,
                DeviceUnpairingResultStatus::Unpaired
                    | DeviceUnpairingResultStatus::AlreadyUnpaired
            ) {
                return Err(
                    format!("Windows could not remove the old pairing ({}).", result.0).into(),
                );
            }
            candidate = find(Some(&mouse.address))?;
        }
    }
    let Some(candidate) = candidate else {
        return Err("Windows did not find the mouse in pairing mode.".into());
    };
    let address =
        endpoint_address(&candidate).ok_or("Windows did not report the new Bluetooth address.")?;
    let result = wait(candidate.Pairing()?.PairAsync()?, Duration::from_secs(60))?.Status()?;
    if matches!(
        result,
        DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired
    ) {
        Ok(Some(address))
    } else {
        Err(format!("Windows could not pair the mouse ({}).", result.0).into())
    }
}
