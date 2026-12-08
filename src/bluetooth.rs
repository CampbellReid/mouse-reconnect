use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationCustomPairing, DeviceInformationKind,
    DeviceInformationUpdate, DevicePairingKinds, DevicePairingRequestedEventArgs,
    DevicePairingResult, DevicePairingResultStatus, DeviceUnpairingResultStatus, DeviceWatcher,
    DeviceWatcherStatus,
};
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows::core::{HSTRING, IInspectable, Interface};
use windows_future::{AsyncStatus, IAsyncOperation};

use crate::{Apartment, Result, devices, settings};

const ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CONNECTABLE: &str = "System.Devices.Aep.Bluetooth.Le.IsConnectable";

pub enum Event {
    Toggle,
    Release,
    RefreshMice,
    SelectMouse(String),
    Shutdown,
    Added(u64, DeviceInformation),
    Updated(u64, DeviceInformationUpdate),
    Removed(u64, HSTRING),
    Stopped(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Searching,
    Connected,
}

pub struct Status {
    pub state: TrayState,
    pub can_release: bool,
    pub text: String,
    pub notify: bool,
    pub warning: bool,
}

pub enum Update {
    State(Status),
    Mice {
        names: Vec<String>,
        selected: String,
    },
}

fn properties() -> windows_collections::IIterable<HSTRING> {
    windows_collections::IIterable::from(vec![
        HSTRING::from(ADDRESS),
        HSTRING::from(CONNECTED),
        HSTRING::from(CONNECTABLE),
    ])
}

fn property(info: &DeviceInformation, key: &str) -> windows::core::Result<IPropertyValue> {
    info.Properties()?.Lookup(&HSTRING::from(key))?.cast()
}

fn flag(info: &DeviceInformation, key: &str) -> bool {
    property(info, key)
        .and_then(|value| value.GetBoolean())
        .unwrap_or(false)
}

fn wait<T: windows::core::RuntimeType + 'static>(
    operation: IAsyncOperation<T>,
    seconds: u64,
) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while operation.Status()? == AsyncStatus::Started {
        if Instant::now() >= deadline {
            let _ = operation.Cancel();
            return Err("Windows Bluetooth did not respond in time.".into());
        }
        std::thread::sleep(Duration::from_millis(75));
    }
    Ok(operation.GetResults()?)
}

fn paired_endpoints() -> Result<Vec<DeviceInformation>> {
    let selector = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)?;
    let operation = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &selector,
        &properties(),
        DeviceInformationKind::AssociationEndpoint,
    )?;
    Ok(wait(operation, 8)?.into_iter().collect())
}

fn paired(name: &str) -> Result<Vec<DeviceInformation>> {
    Ok(paired_endpoints()?
        .into_iter()
        .filter(|info| info.Name().is_ok_and(|value| value.to_string() == name))
        .collect())
}

fn mouse_names() -> Result<Vec<String>> {
    // Identify the mouse devices using current Windows metadata. The preference stores only the name.
    let addresses = devices::mouse_addresses()?;
    let mut names = BTreeSet::new();
    for info in paired_endpoints()? {
        let address = property(&info, ADDRESS)
            .and_then(|value| value.GetString())
            .map(|value| value.to_string().replace(':', "").to_ascii_uppercase());
        if address.is_ok_and(|value| addresses.contains(&value)) {
            let name = info.Name()?.to_string();
            if !name.trim().is_empty() {
                names.insert(name);
            }
        }
    }
    Ok(names.into_iter().collect())
}

fn known_pairing(name: &str, preferred: Option<&HSTRING>) -> Result<Option<DeviceInformation>> {
    let mut found = paired(name)?;
    if found.len() <= 1 {
        return Ok(found.pop());
    }
    if let Some(id) = preferred
        && let Some(index) = found
            .iter()
            .position(|info| info.Id().is_ok_and(|value| &value == id))
    {
        return Ok(Some(found.swap_remove(index)));
    }
    let mut connected = found.into_iter().filter(|info| flag(info, CONNECTED));
    let first = connected.next();
    if first.is_some() && connected.next().is_none() {
        return Ok(first);
    }
    Err(format!("Windows has several pairings named {name}. Remove the unwanted entries in Bluetooth settings.").into())
}

fn unpair(info: &DeviceInformation) -> Result<()> {
    let state = wait(info.Pairing()?.UnpairAsync()?, 20)?.Status()?;
    if matches!(
        state,
        DeviceUnpairingResultStatus::Unpaired | DeviceUnpairingResultStatus::AlreadyUnpaired
    ) {
        Ok(())
    } else {
        Err(format!(
            "Windows could not remove the mouse pairing ({}). Try Release mouse again.",
            state.0
        )
        .into())
    }
}

struct Watch {
    device_watcher: DeviceWatcher,
    added: i64,
    updated: i64,
    removed: i64,
    stopped: i64,
}

impl Watch {
    fn start(generation: u64, sender: &Sender<Event>) -> Result<Self> {
        let selector = BluetoothLEDevice::GetDeviceSelectorFromPairingState(false)?;
        let device_watcher =
            DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
                &selector,
                &properties(),
                DeviceInformationKind::AssociationEndpoint,
            )?;
        let events = sender.clone();
        let added = device_watcher.Added(
            &TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, info| {
                if let Some(info) = info.as_ref() {
                    let _ = events.send(Event::Added(generation, info.clone()));
                }
                Ok(())
            }),
        )?;
        let events = sender.clone();
        let updated = device_watcher.Updated(&TypedEventHandler::<
            DeviceWatcher,
            DeviceInformationUpdate,
        >::new(move |_, update| {
            if let Some(update) = update.as_ref() {
                let _ = events.send(Event::Updated(generation, update.clone()));
            }
            Ok(())
        }))?;
        let events = sender.clone();
        let removed = device_watcher.Removed(&TypedEventHandler::<
            DeviceWatcher,
            DeviceInformationUpdate,
        >::new(move |_, update| {
            if let Some(update) = update.as_ref()
                && let Ok(id) = update.Id()
            {
                let _ = events.send(Event::Removed(generation, id));
            }
            Ok(())
        }))?;
        let events = sender.clone();
        let stopped = device_watcher.Stopped(
            &TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
                let _ = events.send(Event::Stopped(generation));
                Ok(())
            }),
        )?;
        let watch = Self {
            device_watcher,
            added,
            updated,
            removed,
            stopped,
        };
        watch.device_watcher.Start()?;
        Ok(watch)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.device_watcher.RemoveAdded(self.added);
        let _ = self.device_watcher.RemoveUpdated(self.updated);
        let _ = self.device_watcher.RemoveRemoved(self.removed);
        let _ = self.device_watcher.RemoveStopped(self.stopped);
        if matches!(
            self.device_watcher.Status(),
            Ok(DeviceWatcherStatus::Started | DeviceWatcherStatus::EnumerationCompleted)
        ) {
            let _ = self.device_watcher.Stop();
        }
    }
}

struct PairAttempt {
    info: DeviceInformation,
    operation: IAsyncOperation<DevicePairingResult>,
    deadline: Instant,
    ceremony: DeviceInformationCustomPairing,
    requested: i64,
    confirmation_callback: Arc<AtomicBool>,
}

impl PairAttempt {
    fn start(info: DeviceInformation) -> Result<Self> {
        let ceremony = info.Pairing()?.Custom()?;
        let confirmation_callback = Arc::new(AtomicBool::new(false));
        let confirmation = confirmation_callback.clone();
        let requested = ceremony.PairingRequested(&TypedEventHandler::<
            DeviceInformationCustomPairing,
            DevicePairingRequestedEventArgs,
        >::new(move |_, args| {
            // On desktop Windows shows its own system consent dialog for ConfirmOnly.
            if let Some(args) = args.as_ref()
                && args.PairingKind()? == DevicePairingKinds::ConfirmOnly
            {
                confirmation.store(true, Ordering::Relaxed);
                args.Accept()?;
            }
            Ok(())
        }))?;
        let operation = match ceremony.PairAsync(DevicePairingKinds::ConfirmOnly) {
            Ok(operation) => operation,
            Err(error) => {
                let _ = ceremony.RemovePairingRequested(requested);
                return Err(error.into());
            }
        };
        Ok(Self {
            info,
            operation,
            deadline: Instant::now() + Duration::from_secs(75),
            ceremony,
            requested,
            confirmation_callback,
        })
    }
}

impl Drop for PairAttempt {
    fn drop(&mut self) {
        let _ = self.ceremony.RemovePairingRequested(self.requested);
    }
}

struct Link {
    id: HSTRING,
    was_connected: bool,
    disconnected_since: Option<Instant>,
    settling_until: Option<Instant>,
}

impl Link {
    fn is_connected(&self) -> bool {
        self.was_connected && self.disconnected_since.is_none()
    }
    fn observe(&mut self, connected: bool, now: Instant) -> bool {
        if connected {
            self.was_connected = true;
            self.settling_until = None;
            self.disconnected_since = None;
            return false;
        }
        if !self.was_connected {
            return false;
        }

        // A short dip in the link state must not remove a healthy Windows pairing.
        let since = *self.disconnected_since.get_or_insert(now);
        now.duration_since(since) >= Duration::from_millis(1200)
    }
}
struct Monitor {
    name: String,
    events: Sender<Event>,
    status: Sender<Update>,
    generation: u64,
    watch: Option<Watch>,
    candidates: HashMap<HSTRING, DeviceInformation>,
    attempted: HashSet<HSTRING>,
    retry: Option<(HSTRING, Instant)>,
    retried: HashSet<HSTRING>,
    candidate_since: Option<Instant>,
    link: Option<Link>,
    next_link_check: Instant,
    pending: Option<PairAttempt>,
    release_after_pair: bool,
    watch_after_pair: bool,
    last_warning: Option<String>,
}

impl Monitor {
    fn report(&self, text: impl Into<String>, notify: bool, warning: bool) {
        let _ = self.status.send(Update::State(Status {
            state: if self.watch.is_some() {
                TrayState::Searching
            } else if self.link.as_ref().is_some_and(Link::is_connected) {
                TrayState::Connected
            } else {
                TrayState::Idle
            },
            can_release: self.link.as_ref().is_some_and(|link| link.was_connected),
            text: text.into(),
            notify,
            warning,
        }));
    }

    fn refresh_mice(&self) -> Result<()> {
        let _ = self.status.send(Update::Mice {
            names: mouse_names()?,
            selected: self.name.clone(),
        });
        Ok(())
    }

    fn select_mouse(&mut self, name: String) -> Result<()> {
        if self.pending.is_some() {
            return Err("Finish the current Windows pairing before choosing another mouse.".into());
        }
        let names = mouse_names()?;
        if !names.contains(&name) {
            return Err(
                "Windows no longer lists that paired Bluetooth mouse. Refresh the mouse list."
                    .into(),
            );
        }
        let existing = known_pairing(&name, None)?;
        settings::save(&name)?;
        self.stop_search();
        self.link = None;
        self.last_warning = None;
        self.name = name;
        let _ = self.status.send(Update::Mice {
            names,
            selected: self.name.clone(),
        });
        if let Some(info) = existing {
            self.track(&info, true, false)?;
        } else {
            self.report(
                format!("Selected {}. Search is off.", self.name),
                true,
                false,
            );
        }
        Ok(())
    }
    fn warning(&mut self, error: impl ToString) {
        let text = error.to_string();
        if self.last_warning.as_ref() != Some(&text) {
            self.report(text.clone(), true, true);
            self.last_warning = Some(text);
        }
    }

    fn stop_search(&mut self) {
        self.watch = None;
        self.candidates.clear();
        self.attempted.clear();
        self.retry = None;
        self.retried.clear();
        self.candidate_since = None;
    }

    fn track(&mut self, info: &DeviceInformation, notify: bool, newly_paired: bool) -> Result<()> {
        let id = info.Id()?;
        let connected = flag(info, CONNECTED);
        self.stop_search();
        self.link = Some(Link {
            id,
            was_connected: connected,
            disconnected_since: None,
            settling_until: newly_paired.then(|| Instant::now() + Duration::from_secs(12)),
        });
        self.next_link_check = Instant::now();
        let text = if connected {
            format!("Connected to {}", self.name)
        } else {
            format!("Paused. Waiting for {} to connect.", self.name)
        };
        self.report(text, notify, false);
        Ok(())
    }

    fn start_search(&mut self) -> Result<()> {
        if self.name.is_empty() {
            return Err("Choose a paired Bluetooth mouse from the tray menu first.".into());
        }
        self.last_warning = None;
        if let Some(info) = known_pairing(&self.name, self.link.as_ref().map(|l| &l.id))? {
            if flag(&info, CONNECTED) {
                return self.track(&info, true, false);
            }
            unpair(&info)?;
        }
        self.link = None;
        self.generation = self.generation.wrapping_add(1);
        self.watch = Some(Watch::start(self.generation, &self.events)?);
        self.next_link_check = Instant::now();
        self.report(format!("Searching for {}", self.name), true, false);
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if self.name.is_empty() {
            return Err("Choose a paired Bluetooth mouse from the tray menu first.".into());
        }
        self.stop_search();
        self.last_warning = None;
        if self.pending.is_some() {
            self.release_after_pair = true;
            self.watch_after_pair = false;
            self.report(
                "Paused. Waiting for Windows pairing to finish before releasing the mouse.",
                true,
                false,
            );
            return Ok(());
        }
        let found = if let Some(link) = self.link.take() {
            paired(&self.name)?
                .into_iter()
                .find(|info| info.Id().is_ok_and(|id| id == link.id))
        } else {
            known_pairing(&self.name, None)?
        };
        if let Some(info) = found {
            unpair(&info)?;
            self.report(
                format!("Paused. Windows removed the {} pairing.", self.name),
                true,
                false,
            );
        } else {
            self.report("Paused. No local mouse pairing.", true, false);
        }
        Ok(())
    }

    fn toggle(&mut self) -> Result<()> {
        self.last_warning = None;
        if self.release_after_pair {
            self.watch_after_pair = !self.watch_after_pair;
            self.report(
                if self.watch_after_pair {
                    "Watching will resume after Windows releases the mouse."
                } else {
                    "Paused. Windows is finishing the release."
                },
                true,
                false,
            );
            Ok(())
        } else if self.watch.is_some() || self.link.as_ref().is_some_and(|link| link.was_connected)
        {
            self.release()
        } else {
            self.start_search()
        }
    }

    fn check_link(&mut self) -> Result<()> {
        if self.pending.is_some()
            || (self.link.is_none() && self.watch.is_none())
            || Instant::now() < self.next_link_check
        {
            return Ok(());
        }
        self.next_link_check = Instant::now() + Duration::from_secs(1);

        // The paired selector reads Windows' saved endpoints without starting inquiry.
        let devices = paired(&self.name)?;
        if self.watch.is_some() {
            // A pairing completed through Swift Pair or Settings also satisfies this search.
            if let [info] = devices.as_slice() {
                self.track(info, true, false)?;
            }
            return Ok(());
        }

        let Some(link) = self.link.as_mut() else {
            return Ok(());
        };
        let mut info = devices
            .iter()
            .find(|info| info.Id().is_ok_and(|id| id == link.id));
        let settling = link
            .settling_until
            .is_some_and(|until| Instant::now() < until);
        if info.is_none() && settling && devices.len() == 1 {
            // The advertising ID can be replaced by Windows' bonded endpoint ID.
            link.id = devices[0].Id()?;
            info = devices.first();
        }
        let connected = info.is_some_and(|info| flag(info, CONNECTED));
        let previously_connected = link.is_connected();
        let disconnected = link.observe(connected, Instant::now());
        if !link.was_connected && info.is_none() && !settling {
            self.link = None;
            self.report("Paused", false, false);
            return Ok(());
        }
        if !disconnected {
            if connected != previously_connected {
                let text = if connected {
                    format!("Connected to {}", self.name)
                } else {
                    format!("Paused. {} lost its connection.", self.name)
                };
                self.report(text, false, false);
            }
            return Ok(());
        }
        self.link = None;
        if let Some(info) = info {
            unpair(info)?;
        }
        self.report(
            format!(
                "{} disconnected. Pairing removed. Watching is off.",
                self.name
            ),
            true,
            false,
        );
        Ok(())
    }

    fn finish_pair(&mut self) -> Result<()> {
        let Some(pending) = &self.pending else {
            return Ok(());
        };
        let state = pending.operation.Status()?;
        if state == AsyncStatus::Started && Instant::now() < pending.deadline {
            return Ok(());
        }
        let pending = self.pending.take().expect("pair operation was present");
        let result: Result<_> = if state == AsyncStatus::Started {
            let _ = pending.operation.Cancel();
            Err("Windows pairing timed out.".into())
        } else {
            pending
                .operation
                .GetResults()
                .and_then(|result| result.Status())
                .map_err(Into::into)
        };
        if self.release_after_pair {
            self.release_after_pair = false;
            let resume = std::mem::take(&mut self.watch_after_pair);
            if matches!(
                result,
                Ok(DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired)
            ) {
                unpair(&pending.info)?;
                self.report(
                    format!("Paused. Windows removed the {} pairing.", self.name),
                    true,
                    false,
                );
            } else {
                self.release()?;
            }
            if resume {
                self.start_search()?;
            }
            return Ok(());
        }
        match result {
            Ok(DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired) => {
                self.track(&pending.info, true, true)?;
            }
            Ok(DevicePairingResultStatus::OperationAlreadyInProgress) => {
                self.report(
                    "Windows is already pairing the mouse. Follow its prompt.",
                    true,
                    false,
                );
            }
            Ok(status) => {
                let id = pending.info.Id()?;
                let confirmation_callback = pending.confirmation_callback.load(Ordering::Relaxed);
                if self.watch.is_some()
                    && !confirmation_callback
                    && matches!(
                        status,
                        DevicePairingResultStatus::Failed
                            | DevicePairingResultStatus::NotReadyToPair
                    )
                    && !self.retried.contains(&id)
                {
                    self.retry = Some((id, Instant::now() + Duration::from_secs(2)));
                    self.report(
                        "Windows could not start pairing. Retrying once.",
                        false,
                        false,
                    );
                } else {
                    self.warning(format!(
                        "Windows pairing failed ({}). Click Connect in the Windows notification or press Ctrl+Alt+Shift+M.",
                        status.0
                    ));
                }
            }
            Err(error) => self.warning(error),
        }
        Ok(())
    }

    fn try_pair(&mut self) -> Result<()> {
        if self.watch.is_none() || self.pending.is_some() {
            return Ok(());
        }
        let mut found = self.candidates.iter().filter(|(_, info)| {
            info.Name().is_ok_and(|name| name.to_string() == self.name)
                && flag(info, CONNECTABLE)
                && info.Pairing().and_then(|p| p.CanPair()).unwrap_or(false)
        });
        let Some((id, candidate)) = found.next() else {
            self.candidate_since = None;
            return Ok(());
        };
        if found.next().is_some() {
            self.candidate_since = None;
            self.warning(format!("Several nearby devices are advertising as {}. Put only your mouse in pairing mode.", self.name));
            return Ok(());
        }
        let retrying = self
            .retry
            .as_ref()
            .is_some_and(|(target, after)| target == id && Instant::now() >= *after);
        if self.attempted.contains(id) && !retrying {
            return Ok(());
        }
        if self
            .candidate_since
            .get_or_insert_with(Instant::now)
            .elapsed()
            < Duration::from_millis(600)
        {
            return Ok(());
        }
        let id = id.clone();
        let info = candidate.clone();
        self.candidate_since = None;
        if retrying {
            self.retry = None;
            self.retried.insert(id.clone());
        }
        self.attempted.insert(id);
        if let Some(existing) = known_pairing(&self.name, None)? {
            return self.track(&existing, true, false);
        }
        self.pending = Some(PairAttempt::start(info)?);
        self.report(
            format!("Found {}. Follow any Windows pairing prompt.", self.name),
            true,
            false,
        );
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Toggle => self.toggle()?,
            Event::Release => self.release()?,
            Event::RefreshMice => self.refresh_mice()?,
            Event::SelectMouse(name) => self.select_mouse(name)?,
            Event::Added(generation, info)
                if self.watch.is_some() && generation == self.generation =>
            {
                self.candidates.insert(info.Id()?, info);
            }
            Event::Updated(generation, update)
                if self.watch.is_some() && generation == self.generation =>
            {
                if let Some(info) = self.candidates.get(&update.Id()?) {
                    info.Update(&update)?;
                }
            }
            Event::Removed(generation, id) if generation == self.generation => {
                self.candidates.remove(&id);
                self.attempted.remove(&id);
            }
            Event::Stopped(generation) if self.watch.is_some() && generation == self.generation => {
                self.stop_search();
                self.warning("Bluetooth discovery stopped. Turn Bluetooth on and press Ctrl+Alt+M to try again.");
            }
            _ => {}
        }
        Ok(())
    }
}

pub fn run(
    name: String,
    incoming: Receiver<Event>,
    events: Sender<Event>,
    status: Sender<Update>,
) -> Result<()> {
    let _apartment = Apartment::enter(false)?;
    let mut monitor = Monitor {
        name,
        events,
        status,
        generation: 0,
        watch: None,
        candidates: HashMap::new(),
        attempted: HashSet::new(),
        retry: None,
        retried: HashSet::new(),
        candidate_since: None,
        link: None,
        next_link_check: Instant::now(),
        pending: None,
        release_after_pair: false,
        watch_after_pair: false,
        last_warning: None,
    };
    if let Err(error) = monitor.refresh_mice() {
        monitor.warning(error);
    }
    if monitor.name.is_empty() {
        monitor.report(
            "Choose a paired Bluetooth mouse in the tray menu.",
            false,
            false,
        );
    } else {
        match known_pairing(&monitor.name, None) {
            Ok(Some(info)) => {
                if let Err(error) = monitor.track(&info, false, false) {
                    monitor.warning(error);
                }
            }
            Ok(None) => monitor.report(
                format!("Paused. Ready to search for {}.", monitor.name),
                false,
                false,
            ),
            Err(error) => monitor.warning(error),
        }
    }

    loop {
        // The one worker serializes Windows pairing and unpairing. Tray hotkeys remain responsive.
        match incoming.recv_timeout(Duration::from_millis(150)) {
            Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(pending) = &monitor.pending {
                    let _ = pending.operation.Cancel();
                }
                return Ok(());
            }
            Ok(event) => {
                if let Err(error) = monitor.event(event) {
                    monitor.warning(error);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let result = monitor
            .finish_pair()
            .and_then(|()| monitor.check_link())
            .and_then(|()| monitor.try_pair());
        if let Err(error) = result {
            monitor.warning(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> Link {
        Link {
            id: HSTRING::from("test"),
            was_connected: false,
            disconnected_since: None,
            settling_until: None,
        }
    }

    #[test]
    fn saved_pairing_survives_startup_without_a_connection() {
        let mut link = link();
        let boot = Instant::now();
        assert!(!link.observe(false, boot));
        assert!(!link.is_connected());
        assert!(!link.observe(false, boot + Duration::from_secs(10)));
    }

    #[test]
    fn only_a_sustained_loss_after_connection_requests_unpairing() {
        let mut link = link();
        let boot = Instant::now();
        assert!(!link.observe(true, boot));
        assert!(link.is_connected());
        assert!(!link.observe(false, boot + Duration::from_secs(1)));
        assert!(!link.is_connected());
        assert!(!link.observe(true, boot + Duration::from_secs(2)));
        assert!(link.is_connected());
        assert!(!link.observe(false, boot + Duration::from_secs(3)));
        assert!(!link.observe(false, boot + Duration::from_secs(4)));
        assert!(link.observe(false, boot + Duration::from_secs(5)));
    }
}
