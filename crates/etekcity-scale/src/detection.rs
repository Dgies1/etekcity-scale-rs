//! Classify a scale model from its advertisement.
//!
//! Two manufacturer-data frame families are recognized.
//!
//! Company ID 1744 (Etekcity platform):
//!
//! ```text
//! [0]    header: the low nibble is the frame-format generation (0-2 share
//!        this layout); the upper bits are flags that may vary. Generation-1
//!        devices advertise exactly 0x01 (ESF-551, EFS-A591S, FIT-8S); the
//!        EFS-C651 is the only known generation-2 scale (0x32).
//! [1..7] device MAC address, little-endian
//! [7..9] model identifier, uint16 BE
//! [9..]  model-specific payload
//! ```
//!
//! Company ID 65535 (QN platform: ESF-24, ESF-17, ESF-18):
//!
//! ```text
//! [0..2]  model identifier, uint16 BE
//! [2]     0x01 in most captures
//! [3]     undecoded
//! [4]     pending stored-record count
//! [5..11] device MAC address, little-endian
//! ```
//!
//! 65535 is a catch-all company ID used by many vendors, so for that family
//! the embedded MAC is checked against the device address before the
//! identifier is trusted.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;
use std::sync::{Mutex, OnceLock};

use crate::util::{be_uint, glob_match, reversed_mac};

/// Company ID of the Etekcity platform.
pub const ETEKCITY_MANUFACTURER_ID: u16 = 1744;
/// Company ID of the QN platform (a catch-all ID shared by many vendors).
pub const QN_MANUFACTURER_ID: u16 = 65535;

const ETEKCITY_MODEL_START: usize = 7;
const QN_MAC_RANGE: std::ops::Range<usize> = 5..11;
const KNOWN_GENERATIONS: [u8; 3] = [0, 1, 2];
const EFSC651_GENERATION: u8 = 2;
/// Retail name shared by the ESF-551, EFS-A591S and EFS-C651.
const SHARED_NAME_PATTERN: &str = "Etekcity *Fitness *Scale*";

/// Supported scale models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScaleModel {
    /// ESF-551.
    Esf551,
    /// Japan-market ESF-551 (kg only; the unit cannot be set).
    Esf551Jp,
    /// ESF-24.
    Esf24,
    /// FIT-8S (advertisement-only).
    Fit8s,
    /// EFS-A591S (Apex HR).
    EfsA591s,
    /// EFS-C651.
    EfsC651,
    /// ESF-17 (protocol-identical to the ESF-24).
    Esf17,
    /// ESF-18 (protocol-identical to the ESF-24).
    Esf18,
}

impl ScaleModel {
    /// Every supported model.
    pub const ALL: [ScaleModel; 8] = [
        Self::Esf551,
        Self::Esf551Jp,
        Self::Esf24,
        Self::Fit8s,
        Self::EfsA591s,
        Self::EfsC651,
        Self::Esf17,
        Self::Esf18,
    ];

    /// The model's name, as the Python library spells it (`"ESF-551"`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Esf551 => "ESF-551",
            Self::Esf551Jp => "ESF-551 (Japan)",
            Self::Esf24 => "ESF-24",
            Self::Fit8s => "FIT-8S",
            Self::EfsA591s => "EFS-A591S",
            Self::EfsC651 => "EFS-C651",
            Self::Esf17 => "ESF-17",
            Self::Esf18 => "ESF-18",
        }
    }

    /// What this model measures and supports.
    pub fn capabilities(self) -> ScaleCapabilities {
        CAPABILITIES
            .iter()
            .find(|(m, _)| *m == self)
            .map(|(_, c)| *c)
            .expect("every model listed")
    }
}

impl fmt::Display for ScaleModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ScaleModel {
    type Err = String;

    /// Accepts the display name (`"ESF-551"`) or a loose spelling
    /// (`"esf551"`, `"esf551jp"`), case-insensitive.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let key: String = s
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_lowercase();
        let key = key.replace("japan", "jp");
        Self::ALL
            .into_iter()
            .find(|m| {
                let name: String = m.as_str().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                name.to_lowercase().replace("japan", "jp") == key
            })
            .ok_or_else(|| {
                let names: Vec<_> = Self::ALL.iter().map(|m| m.as_str()).collect();
                format!("unknown scale model {s:?}; expected one of {}", names.join(", "))
            })
    }
}

/// What a scale model measures and supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScaleCapabilities {
    /// Body-metrics capable (weight and impedance).
    pub has_impedance: bool,
    /// Measures heart rate.
    pub has_heart_rate: bool,
    /// The display unit can be set; otherwise it is only observed.
    pub display_unit_settable: bool,
}

const fn caps(has_impedance: bool, has_heart_rate: bool, display_unit_settable: bool) -> ScaleCapabilities {
    ScaleCapabilities {
        has_impedance,
        has_heart_rate,
        display_unit_settable,
    }
}

/// Capabilities of every model.
pub const CAPABILITIES: [(ScaleModel, ScaleCapabilities); 8] = [
    (ScaleModel::Esf551, caps(true, false, true)),
    (ScaleModel::Esf551Jp, caps(true, false, false)),
    (ScaleModel::Esf24, caps(true, false, true)),
    (ScaleModel::Fit8s, caps(true, false, false)),
    (ScaleModel::EfsA591s, caps(true, true, true)),
    (ScaleModel::EfsC651, caps(true, false, true)),
    (ScaleModel::Esf17, caps(true, false, true)),
    (ScaleModel::Esf18, caps(true, false, true)),
];

/// Etekcity-platform model identifiers. Add new codes here as units are reported.
pub fn model_for_code(code: u16) -> Option<ScaleModel> {
    Some(match code {
        1 | 2 => ScaleModel::Esf551,
        12 => ScaleModel::Esf551Jp,
        3 | 5 | 127 | 134 => ScaleModel::EfsA591s,
        136 => ScaleModel::EfsC651,
        49321 => ScaleModel::Fit8s,
        _ => return None,
    })
}

/// QN-platform model identifiers.
pub fn model_for_qn_code(code: u16) -> Option<ScaleModel> {
    Some(match code {
        294 | 946 => ScaleModel::Esf24,
        211 => ScaleModel::Esf17,
        671 => ScaleModel::Esf18,
        _ => return None,
    })
}

/// Fallback matchers, checked in order when no identifier matches:
/// (model, required manufacturer ID, pattern matched against the name and
/// the address, case-insensitive).
const FALLBACK_MATCHERS: [(ScaleModel, Option<u16>, &str); 6] = [
    (ScaleModel::Esf24, None, "QN-Scale1"),
    (ScaleModel::Esf24, None, "04:AC:44:*"),
    (ScaleModel::EfsC651, Some(ETEKCITY_MANUFACTURER_ID), "CF:E9:06:*"),
    (ScaleModel::Esf551, Some(ETEKCITY_MANUFACTURER_ID), "D0:4D:00:*"),
    (ScaleModel::Fit8s, Some(ETEKCITY_MANUFACTURER_ID), "A9:89:5D:*"),
    (ScaleModel::EfsA591s, Some(ETEKCITY_MANUFACTURER_ID), "CF:EA:01:*"),
];

/// The model identifier of an Etekcity-platform (1744) payload, the
/// manufacturer-data value with the company ID stripped.
pub fn parse_model_code(payload: &[u8]) -> Option<u16> {
    payload
        .get(ETEKCITY_MODEL_START..ETEKCITY_MODEL_START + 2)
        .map(|b| be_uint(b) as u16)
}

/// True if `payload` has the Etekcity-platform frame shape: a known
/// generation nibble, and the device MAC echoed at bytes 1-6 when `address`
/// is a MAC. This says "Etekcity-platform device", not "scale".
pub fn is_etekcity_frame(payload: &[u8], address: Option<&str>) -> bool {
    if payload.len() < ETEKCITY_MODEL_START + 2 {
        return false;
    }
    if !KNOWN_GENERATIONS.contains(&(payload[0] & 0x0F)) {
        return false;
    }
    if let Some(expected) = address.filter(|a| !a.is_empty()).and_then(reversed_mac) {
        if payload[1..7] != expected {
            return false;
        }
    }
    true
}

/// True if `payload` is a QN-platform frame from `address`: the MAC echoed at
/// bytes 5-10 is the only trust signal, so without a MAC address the answer
/// is false.
pub fn is_qn_frame(payload: &[u8], address: Option<&str>) -> bool {
    if payload.len() < QN_MAC_RANGE.end {
        return false;
    }
    match address.and_then(reversed_mac) {
        Some(expected) => payload[QN_MAC_RANGE] == expected,
        None => false,
    }
}

fn parse_qn_model_code(payload: &[u8], address: Option<&str>) -> Option<u16> {
    if payload.len() < QN_MAC_RANGE.end {
        return None;
    }
    if let Some(expected) = address.filter(|a| !a.is_empty()).and_then(reversed_mac) {
        if payload[QN_MAC_RANGE] != expected {
            return None;
        }
    }
    Some(be_uint(&payload[0..2]) as u16)
}

fn reported() -> &'static Mutex<HashSet<(u16, u16)>> {
    static REPORTED: OnceLock<Mutex<HashSet<(u16, u16)>>> = OnceLock::new();
    REPORTED.get_or_init(Default::default)
}

/// Log identifiers missing from the registries, once per process each.
fn report_unregistered(etekcity_code: Option<u16>, qn_code: Option<u16>, context: &str) {
    for (company, code) in [
        (ETEKCITY_MANUFACTURER_ID, etekcity_code),
        (QN_MANUFACTURER_ID, qn_code),
    ] {
        let Some(code) = code else { continue };
        let newly = reported()
            .lock()
            .map(|mut set| set.insert((company, code)))
            .unwrap_or(false);
        if newly {
            log::warn!(
                "{context} with unrecognized model identifier {code} (company ID {company}); \
                 please report this identifier so it can be added to the registry."
            );
        }
    }
}

/// Classify an advertisement. Returns `None` if it is not a known scale.
///
/// The model identifier is authoritative when present. Name and address
/// matchers are a fallback for truncated or missing manufacturer data.
/// Ambiguity is never resolved by guessing: a frame with a registered
/// identifier that fails validation returns `None`, and the retail name shared
/// by the ESF-551, EFS-A591S and EFS-C651 only resolves when the header
/// generation identifies the EFS-C651.
///
/// `manufacturer_data` maps company ID to value. Pass `address` whenever it is
/// available: it is what validates QN frames.
pub fn detect_model(
    local_name: Option<&str>,
    manufacturer_data: &HashMap<u16, Vec<u8>>,
    address: Option<&str>,
) -> Option<ScaleModel> {
    let mut etekcity_code = None;
    if let Some(payload) = manufacturer_data.get(&ETEKCITY_MANUFACTURER_ID) {
        let code = parse_model_code(payload);
        if let Some(model) = code.and_then(model_for_code) {
            return is_etekcity_frame(payload, address).then_some(model);
        }
        if is_etekcity_frame(payload, address) {
            etekcity_code = code;
        }
    }

    let mut qn_code = None;
    if let Some(payload) = manufacturer_data.get(&QN_MANUFACTURER_ID) {
        qn_code = parse_qn_model_code(payload, address);
        if let Some(model) = qn_code.and_then(model_for_qn_code) {
            return Some(model);
        }
        if qn_code.is_some() && is_qn_frame(payload, address) {
            report_unregistered(
                etekcity_code,
                qn_code,
                "Found a QN-platform scale (MAC echo valid) not in the registry",
            );
        }
    }

    for (model, required_id, pattern) in FALLBACK_MATCHERS {
        if required_id.is_some_and(|id| !manufacturer_data.contains_key(&id)) {
            continue;
        }
        if [local_name, address]
            .into_iter()
            .flatten()
            .any(|c| !c.is_empty() && glob_match(c, pattern))
        {
            report_unregistered(
                etekcity_code,
                qn_code,
                &format!("Detected likely {model} via fallback matcher {pattern:?}"),
            );
            return Some(model);
        }
    }

    // Shared retail name: the header generation separates the EFS-C651 (the
    // only generation-2 scale) from the ESF-551/EFS-A591S pair, which nothing
    // else in the advertisement tells apart.
    let payload = manufacturer_data
        .get(&ETEKCITY_MANUFACTURER_ID)
        .filter(|p| !p.is_empty());
    if let (Some(name), Some(payload)) = (local_name.filter(|n| !n.is_empty()), payload) {
        if glob_match(name, SHARED_NAME_PATTERN) {
            if payload[0] & 0x0F == EFSC651_GENERATION {
                report_unregistered(
                    etekcity_code,
                    qn_code,
                    "Detected likely EFS-C651 via the shared scale name on a generation-2 frame",
                );
                return Some(ScaleModel::EfsC651);
            }
            report_unregistered(
                etekcity_code,
                qn_code,
                "Found an Etekcity scale advertising the shared retail name \
                 (ESF-551 or EFS-A591S, indistinguishable without a registered identifier)",
            );
            log::debug!(
                "Ambiguous shared-name advertisement (header 0x{:02X}) from {:?}; not classifying",
                payload[0],
                address
            );
        }
    }
    None
}

#[cfg(test)]
fn clear_reported() {
    reported().lock().unwrap().clear();
}

#[cfg(test)]
fn was_reported(company: u16, code: u16) -> bool {
    reported().lock().unwrap().contains(&(company, code))
}

#[cfg(test)]
#[path = "detection_tests.rs"]
mod tests;
