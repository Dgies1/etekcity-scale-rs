//! Types for readings delivered by a scale.

use std::fmt;
use std::str::FromStr;

/// Weight unit shown on the scale's display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WeightUnit {
    /// Kilograms.
    Kg = 0,
    /// Pounds.
    Lb = 1,
    /// Stones.
    St = 2,
}

impl WeightUnit {
    /// Decode the protocol value (0 = kg, 1 = lb, 2 = st).
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Kg),
            1 => Some(Self::Lb),
            2 => Some(Self::St),
            _ => None,
        }
    }

    /// The protocol value (0 = kg, 1 = lb, 2 = st).
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    /// Short lowercase name: `kg`, `lb` or `st`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kg => "kg",
            Self::Lb => "lb",
            Self::St => "st",
        }
    }
}

impl fmt::Display for WeightUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WeightUnit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "kg" | "kilogram" | "kilograms" => Ok(Self::Kg),
            "lb" | "lbs" | "pound" | "pounds" => Ok(Self::Lb),
            "st" | "stone" | "stones" => Ok(Self::St),
            other => Err(format!("unknown weight unit {other:?} (expected kg, lb or st)")),
        }
    }
}

/// The values measured in one weigh-in.
///
/// Weight is always in kilograms, whatever unit the scale displays.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Measurements {
    /// Weight in kilograms, to 0.01 kg.
    pub weight_kg: f64,
    /// Bioelectrical impedance in ohms (50 kHz on dual-band scales), when measured.
    pub impedance: Option<u32>,
    /// 500 kHz impedance in ohms (ESF-24 family only), when measured.
    pub impedance_500khz: Option<u32>,
    /// Heart rate in beats per minute (EFS-A591S only), when measured.
    pub heart_rate: Option<u32>,
}

impl Measurements {
    /// A weight-only measurement.
    pub fn weight(weight_kg: f64) -> Self {
        Self {
            weight_kg,
            ..Self::default()
        }
    }
}

/// A finished reading, with information about the scale that took it.
#[derive(Debug, Clone, PartialEq)]
pub struct ScaleData {
    /// Advertised name of the scale.
    pub name: String,
    /// Bluetooth address of the scale.
    pub address: String,
    /// Hardware revision, when the model exposes it.
    pub hw_version: Option<String>,
    /// Software revision, when the model exposes it.
    pub sw_version: Option<String>,
    /// Unit on the scale's display, when known.
    pub display_unit: Option<WeightUnit>,
    /// The measured values.
    pub measurements: Measurements,
}
