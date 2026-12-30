//! The Bluetooth client: scans for the scale and runs its model handler over
//! a real connection (BlueZ on Linux, via btleplug).
//!
//! Behavior follows the Python library:
//!
//! - Every advertisement from the scale is a cue to connect (GATT models) or
//!   to parse (advertisement models).
//! - After a GATT session ends, advertisements are ignored for a cooldown
//!   window (5 s by default). A scale keeps advertising for a few seconds
//!   after a weigh-in while it powers down and rejects connections; without
//!   the window each of those advertisements would start a futile connect.
//! - If session setup fails (for example, service discovery comes back
//!   incomplete), the client disconnects and retries on the next
//!   advertisement, up to 3 times in a row before arming the cooldown.
//! - Advertisement models arm the cooldown (10 s) after delivering a reading,
//!   so one weigh-in gives one reading.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use btleplug::api::{
    BDAddr, Central, CentralEvent, CharPropFlags, Characteristic, Manager as _, Peripheral as _, ScanFilter,
    WriteType,
};
use btleplug::platform::{Adapter, Manager, Peripheral, PeripheralId};
use futures::StreamExt;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

use crate::data::{ScaleData, WeightUnit};
use crate::detection::{
    ETEKCITY_MANUFACTURER_ID, QN_MANUFACTURER_ID, ScaleModel, detect_model, is_etekcity_frame, is_qn_frame,
};
use crate::handler::{
    A5Handler, A5Variant, Action, AdvertisementHandler, Esf24Handler, Esf551Handler, Fit8sHandler,
    GattHandler, Reading,
};

const CONNECT_ATTEMPTS: u32 = 3;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECTION_POLL: Duration = Duration::from_secs(2);
/// A session is ended after this long even if the scale stays connected.
const MAX_SESSION: Duration = Duration::from_secs(300);
const MAX_CONSECUTIVE_SETUP_FAILURES: u32 = 3;
const CONNECT_FAILURE_BACKOFF: Duration = Duration::from_secs(2);

fn uuid(s: &str) -> Uuid {
    Uuid::parse_str(s).expect("valid UUID constant")
}

/// Errors that stop the client.
#[derive(Debug)]
pub enum ClientError {
    /// The Bluetooth stack reported an error.
    Bluetooth(btleplug::Error),
    /// No adapter, or none with the requested name.
    NoAdapter(String),
    /// The configured address is not a Bluetooth address.
    InvalidAddress(String),
    /// The adapter's event stream ended (the Bluetooth service went away).
    EventStreamEnded,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bluetooth(e) => write!(f, "Bluetooth error: {e}"),
            Self::NoAdapter(msg) => write!(f, "no Bluetooth adapter: {msg}"),
            Self::InvalidAddress(a) => write!(f, "not a Bluetooth address: {a:?}"),
            Self::EventStreamEnded => f.write_str("the Bluetooth adapter's event stream ended"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<btleplug::Error> for ClientError {
    fn from(e: btleplug::Error) -> Self {
        Self::Bluetooth(e)
    }
}

/// What to connect to and how.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// The scale's Bluetooth address, `AA:BB:CC:DD:EE:FF`.
    pub address: String,
    /// The model, or `None` to detect it from the first advertisement.
    pub model: Option<ScaleModel>,
    /// Unit the scale should display, where the model can set it.
    pub display_unit: Option<WeightUnit>,
    /// Adapter name (`hci0`), or `None` for the first adapter.
    pub adapter: Option<String>,
    /// Cooldown override; `None` uses the model's default.
    pub cooldown: Option<Duration>,
    /// ESF-24 family only: drain (and so delete) readings the scale stored
    /// while nothing was connected. Off by default so the vendor app can
    /// still import them.
    pub clear_stored_measurements: bool,
}

impl ClientConfig {
    /// A configuration for the scale at `address`, everything else default.
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            model: None,
            display_unit: None,
            adapter: None,
            cooldown: None,
            clear_stored_measurements: false,
        }
    }
}

/// A reading from the scale, with the model that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct ScaleReading {
    /// The scale model.
    pub model: ScaleModel,
    /// The reading.
    pub data: ScaleData,
}

enum Handler {
    Gatt(Box<dyn GattHandler>),
    Advertisement(Box<dyn AdvertisementHandler>),
}

fn make_handler(model: ScaleModel, cfg: &ClientConfig) -> Handler {
    let unit = cfg.display_unit;
    match model {
        ScaleModel::Esf551 => Handler::Gatt(Box::new(Esf551Handler::new(unit, false))),
        ScaleModel::Esf551Jp => Handler::Gatt(Box::new(Esf551Handler::new(unit, true))),
        ScaleModel::Esf24 | ScaleModel::Esf17 | ScaleModel::Esf18 => {
            Handler::Gatt(Box::new(Esf24Handler::new(unit, cfg.clear_stored_measurements)))
        }
        ScaleModel::EfsA591s => Handler::Gatt(Box::new(A5Handler::new(A5Variant::EfsA591s, unit))),
        ScaleModel::EfsC651 => Handler::Gatt(Box::new(A5Handler::new(A5Variant::EfsC651, unit))),
        ScaleModel::Fit8s => Handler::Advertisement(Box::new(Fit8sHandler::new(&cfg.address))),
    }
}

/// How a GATT session ended.
enum Outcome {
    /// Could not connect; retry on a later advertisement.
    ConnectFailed(String),
    /// Connected, but setup failed; counts toward the failure limit.
    SetupFailed(String),
    /// A normal session that ended in a disconnection.
    Disconnected,
}

struct SessionResult {
    handler: Box<dyn GattHandler>,
    versions: Versions,
    outcome: Outcome,
}

#[derive(Debug, Clone, Default)]
struct Versions {
    hw: Option<String>,
    sw: Option<String>,
}

/// Reads one scale, forever.
pub struct ScaleClient {
    cfg: ClientConfig,
    target: BDAddr,
}

impl ScaleClient {
    /// A client for the configured scale.
    pub fn new(cfg: ClientConfig) -> Result<Self, ClientError> {
        let target = BDAddr::from_str_delim(&cfg.address)
            .map_err(|_| ClientError::InvalidAddress(cfg.address.clone()))?;
        Ok(Self {
            cfg: ClientConfig {
                address: target.to_string().to_uppercase(),
                ..cfg
            },
            target,
        })
    }

    /// Scan, connect and deliver readings to `tx` until an error stops the
    /// client or the receiver is dropped.
    pub async fn run(self, tx: mpsc::Sender<ScaleReading>) -> Result<(), ClientError> {
        let adapter = select_adapter(self.cfg.adapter.as_deref()).await?;
        log::info!(
            "Using Bluetooth adapter {}",
            adapter.adapter_info().await.unwrap_or_default()
        );
        let mut events = adapter.events().await?;
        adapter.start_scan(ScanFilter::default()).await?;
        log::info!("Scanning for scale {}", self.cfg.address);

        let mut model = self.cfg.model;
        let mut handler: Option<Handler> = model.map(|m| make_handler(m, &self.cfg));
        let mut warned_undetected = false;
        let mut cooldown_until = Instant::now();
        let mut setup_failures = 0u32;
        let mut versions = Versions::default();
        let mut our_id: Option<PeripheralId> = None;
        let mut session: Option<(JoinHandle<SessionResult>, Arc<Notify>)> = None;

        loop {
            if tx.is_closed() {
                return Ok(());
            }
            tokio::select! {
                event = events.next() => {
                    let Some(event) = event else { return Err(ClientError::EventStreamEnded) };
                    let id = match &event {
                        CentralEvent::DeviceDisconnected(id) => {
                            if our_id.as_ref() == Some(id) {
                                if let Some((_, notify)) = &session {
                                    notify.notify_one();
                                }
                            }
                            continue;
                        }
                        CentralEvent::DeviceDiscovered(id)
                        | CentralEvent::DeviceUpdated(id)
                        | CentralEvent::RssiUpdate { id, .. }
                        | CentralEvent::ManufacturerDataAdvertisement { id, .. }
                        | CentralEvent::ServicesAdvertisement { id, .. } => id.clone(),
                        _ => continue,
                    };
                    if our_id.as_ref().is_some_and(|ours| *ours != id) {
                        continue;
                    }
                    let Ok(peripheral) = adapter.peripheral(&id).await else { continue };
                    if peripheral.address() != self.target {
                        continue;
                    }
                    our_id = Some(id);
                    if session.is_some() || Instant::now() < cooldown_until {
                        continue;
                    }
                    let Ok(Some(props)) = peripheral.properties().await else { continue };
                    let name = props.local_name.clone().unwrap_or_default();

                    if model.is_none() {
                        model = detect_model(props.local_name.as_deref(), &props.manufacturer_data, Some(&self.cfg.address));
                        match model {
                            Some(m) => {
                                log::info!("Detected scale model {m} at {}", self.cfg.address);
                                handler = Some(make_handler(m, &self.cfg));
                            }
                            None => {
                                if !warned_undetected {
                                    warned_undetected = true;
                                    log::warn!(
                                        "Cannot tell which model the scale at {} is from its advertisement; \
                                         set the model in the configuration",
                                        self.cfg.address
                                    );
                                }
                                continue;
                            }
                        }
                    }
                    let model = model.expect("set above");

                    match handler.take() {
                        Some(Handler::Advertisement(mut adv)) => {
                            for payload in props.manufacturer_data.values() {
                                if let Some(reading) = adv.on_manufacturer_data(payload) {
                                    let data = to_scale_data(reading, &name, &self.cfg.address, &Versions::default());
                                    let _ = tx.send(ScaleReading { model, data }).await;
                                    cooldown_until = Instant::now() + self.cooldown(10);
                                    break;
                                }
                            }
                            handler = Some(Handler::Advertisement(adv));
                        }
                        Some(Handler::Gatt(gatt)) => {
                            let notify = Arc::new(Notify::new());
                            let task = tokio::spawn(run_session(SessionArgs {
                                peripheral,
                                handler: gatt,
                                versions: versions.clone(),
                                disconnected: notify.clone(),
                                address: self.cfg.address.clone(),
                                name,
                                model,
                                tx: tx.clone(),
                            }));
                            session = Some((task, notify));
                        }
                        None => {}
                    }
                }
                result = async { (&mut session.as_mut().expect("guarded").0).await }, if session.is_some() => {
                    session = None;
                    let result = match result {
                        Ok(result) => result,
                        Err(e) => {
                            log::error!("Scale session task failed: {e}");
                            handler = model.map(|m| make_handler(m, &self.cfg));
                            continue;
                        }
                    };
                    versions = result.versions;
                    handler = Some(Handler::Gatt(result.handler));
                    match result.outcome {
                        Outcome::Disconnected => {
                            log::debug!("Scale disconnected");
                            setup_failures = 0;
                            cooldown_until = Instant::now() + self.cooldown(5);
                        }
                        Outcome::ConnectFailed(reason) => {
                            log::debug!("Could not connect to scale {}: {reason}", self.cfg.address);
                            cooldown_until = Instant::now() + CONNECT_FAILURE_BACKOFF;
                        }
                        Outcome::SetupFailed(reason) => {
                            setup_failures += 1;
                            if setup_failures >= MAX_CONSECUTIVE_SETUP_FAILURES {
                                setup_failures = 0;
                                cooldown_until = Instant::now() + self.cooldown(5);
                                log::error!(
                                    "Session setup failed {MAX_CONSECUTIVE_SETUP_FAILURES} consecutive times ({reason}); \
                                     giving up until the cooldown window closes"
                                );
                            } else {
                                log::warn!(
                                    "Session setup failed ({reason}); disconnected, will retry on the next \
                                     advertisement (attempt {setup_failures}/{MAX_CONSECUTIVE_SETUP_FAILURES})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn cooldown(&self, default_secs: u64) -> Duration {
        self.cfg.cooldown.unwrap_or(Duration::from_secs(default_secs))
    }
}

fn to_scale_data(reading: Reading, name: &str, address: &str, versions: &Versions) -> ScaleData {
    ScaleData {
        name: name.to_owned(),
        address: address.to_owned(),
        hw_version: versions.hw.clone(),
        sw_version: versions.sw.clone(),
        display_unit: reading.display_unit,
        measurements: reading.measurements,
    }
}

struct SessionArgs {
    peripheral: Peripheral,
    handler: Box<dyn GattHandler>,
    versions: Versions,
    disconnected: Arc<Notify>,
    address: String,
    name: String,
    model: ScaleModel,
    tx: mpsc::Sender<ScaleReading>,
}

async fn run_session(mut args: SessionArgs) -> SessionResult {
    let outcome = session(&mut args).await;
    if !matches!(outcome, Outcome::ConnectFailed(_)) {
        // Best effort: the scale has usually gone already.
        let _ = args.peripheral.disconnect().await;
    }
    SessionResult {
        handler: args.handler,
        versions: args.versions,
        outcome,
    }
}

async fn connect(peripheral: &Peripheral) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 1..=CONNECT_ATTEMPTS {
        match tokio::time::timeout(CONNECT_TIMEOUT, peripheral.connect()).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => last = e.to_string(),
            Err(_) => last = "timed out".to_owned(),
        }
        if peripheral.is_connected().await.unwrap_or(false) {
            return Ok(());
        }
        log::debug!("Connect attempt {attempt}/{CONNECT_ATTEMPTS} failed: {last}");
        tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
    }
    Err(last)
}

fn find(chars: &[Characteristic], id: Uuid) -> Option<Characteristic> {
    chars.iter().find(|c| c.uuid == id).cloned()
}

async fn read_string(peripheral: &Peripheral, ch: &Characteristic) -> Option<String> {
    match peripheral.read(ch).await {
        Ok(bytes) => Some(String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_owned()),
        Err(e) => {
            log::warn!("Could not read {}: {e}", ch.uuid);
            None
        }
    }
}

async fn session(args: &mut SessionArgs) -> Outcome {
    let peripheral = &args.peripheral;
    log::debug!("Connecting to scale {}", args.address);
    if let Err(e) = connect(peripheral).await {
        return Outcome::ConnectFailed(e);
    }
    log::info!("Connected to scale {} ({})", args.address, args.model);

    match tokio::time::timeout(DISCOVERY_TIMEOUT, peripheral.discover_services()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Outcome::SetupFailed(format!("service discovery failed: {e}")),
        Err(_) => return Outcome::SetupFailed("service discovery timed out".to_owned()),
    }
    let chars: Vec<Characteristic> = peripheral.characteristics().into_iter().collect();
    let Some(notify_char) = find(&chars, uuid(crate::WEIGHT_CHARACTERISTIC_UUID_NOTIFY)) else {
        return Outcome::SetupFailed("weight notification characteristic not found".to_owned());
    };
    let write_char = find(&chars, uuid(crate::ALIRO_CHARACTERISTIC_UUID));

    if args.handler.reads_version_info() {
        if args.versions.hw.is_none() {
            if let Some(ch) = find(&chars, uuid(crate::HW_REVISION_STRING_CHARACTERISTIC_UUID)) {
                args.versions.hw = read_string(peripheral, &ch).await;
            }
        }
        if let Some(ch) = find(&chars, uuid(crate::SW_REVISION_STRING_CHARACTERISTIC_UUID)) {
            args.versions.sw = read_string(peripheral, &ch).await;
        }
        log::debug!(
            "Scale versions: hw={:?} sw={:?}",
            args.versions.hw,
            args.versions.sw
        );
    }

    let mut notifications = match peripheral.notifications().await {
        Ok(stream) => stream,
        Err(e) => return Outcome::SetupFailed(format!("cannot listen for notifications: {e}")),
    };
    if let Err(e) = peripheral.subscribe(&notify_char).await {
        return Outcome::SetupFailed(format!("cannot enable notifications: {e}"));
    }

    let actions = match args.handler.start(&args.address) {
        Ok(actions) => actions,
        Err(e) => return Outcome::SetupFailed(e.0),
    };
    if write_char.is_none() && actions.iter().any(|a| matches!(a, Action::Write(_))) {
        return Outcome::SetupFailed("command characteristic not found".to_owned());
    }
    perform(args, &write_char, actions).await;

    let deadline = tokio::time::sleep(MAX_SESSION);
    tokio::pin!(deadline);
    let mut poll = tokio::time::interval(CONNECTION_POLL);
    poll.tick().await;
    loop {
        tokio::select! {
            notification = notifications.next() => {
                let Some(n) = notification else { break };
                if n.uuid != notify_char.uuid {
                    continue;
                }
                let actions = args.handler.on_notification(&n.value);
                perform(args, &write_char, actions).await;
            }
            _ = args.disconnected.notified() => break,
            _ = poll.tick() => {
                if !args.peripheral.is_connected().await.unwrap_or(false) {
                    break;
                }
            }
            _ = &mut deadline => {
                log::debug!("Ending a session that lasted {MAX_SESSION:?}");
                break;
            }
        }
    }
    Outcome::Disconnected
}

async fn perform(args: &SessionArgs, write_char: &Option<Characteristic>, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::Write(data) => {
                let Some(ch) = write_char else {
                    log::warn!("Command characteristic not found; skipping write");
                    continue;
                };
                let write_type = if ch.properties.contains(CharPropFlags::WRITE_WITHOUT_RESPONSE) {
                    WriteType::WithoutResponse
                } else {
                    WriteType::WithResponse
                };
                let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
                match args.peripheral.write(ch, &data, write_type).await {
                    Ok(()) => log::debug!("Sent command {hex}"),
                    Err(e) => log::error!("Failed to send command {hex}: {e}"),
                }
            }
            Action::Emit(reading) => {
                let data = to_scale_data(reading, &args.name, &args.address, &args.versions);
                log::debug!("Reading from {}: {:?}", args.address, data.measurements);
                let _ = args
                    .tx
                    .send(ScaleReading {
                        model: args.model,
                        data,
                    })
                    .await;
            }
        }
    }
}

async fn select_adapter(name: Option<&str>) -> Result<Adapter, ClientError> {
    let manager = Manager::new().await?;
    let adapters = manager.adapters().await?;
    if adapters.is_empty() {
        return Err(ClientError::NoAdapter(
            "none found; is the Bluetooth service running?".to_owned(),
        ));
    }
    let Some(name) = name else {
        return Ok(adapters.into_iter().next().expect("not empty"));
    };
    for adapter in adapters {
        let info = adapter.adapter_info().await.unwrap_or_default();
        if info.split_whitespace().next() == Some(name) {
            return Ok(adapter);
        }
    }
    Err(ClientError::NoAdapter(format!("no adapter named {name:?}")))
}

/// A device seen during a [`scan`].
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredDevice {
    /// Bluetooth address.
    pub address: String,
    /// Advertised name.
    pub name: Option<String>,
    /// Signal strength.
    pub rssi: Option<i16>,
    /// The scale model, when the advertisement identifies one.
    pub model: Option<ScaleModel>,
    /// Manufacturer data, by company ID.
    pub manufacturer_data: HashMap<u16, Vec<u8>>,
}

/// Scan for `duration` and return the devices that look like Etekcity
/// scales: a recognized model, or Etekcity/QN-platform manufacturer data.
pub async fn scan(adapter: Option<&str>, duration: Duration) -> Result<Vec<DiscoveredDevice>, ClientError> {
    let adapter = select_adapter(adapter).await?;
    adapter.start_scan(ScanFilter::default()).await?;
    tokio::time::sleep(duration).await;
    let _ = adapter.stop_scan().await;
    let mut found = Vec::new();
    for peripheral in adapter.peripherals().await? {
        let Ok(Some(props)) = peripheral.properties().await else {
            continue;
        };
        let address = peripheral.address().to_string().to_uppercase();
        let model = detect_model(
            props.local_name.as_deref(),
            &props.manufacturer_data,
            Some(&address),
        );
        let etekcity = props
            .manufacturer_data
            .get(&ETEKCITY_MANUFACTURER_ID)
            .is_some_and(|p| is_etekcity_frame(p, Some(&address)));
        let qn = props
            .manufacturer_data
            .get(&QN_MANUFACTURER_ID)
            .is_some_and(|p| is_qn_frame(p, Some(&address)));
        if model.is_some() || etekcity || qn {
            found.push(DiscoveredDevice {
                address,
                name: props.local_name,
                rssi: props.rssi,
                model,
                manufacturer_data: props.manufacturer_data,
            });
        }
    }
    found.sort_by_key(|d| std::cmp::Reverse(d.rssi));
    Ok(found)
}
