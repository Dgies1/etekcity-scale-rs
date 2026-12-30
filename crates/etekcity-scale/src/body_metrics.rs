//! Body-composition metrics derived from a weight and impedance measurement.
//!
//! Scales report weight and a bioelectrical impedance reading; every other
//! figure is derived. The vendor app pairs different models with different
//! algorithms:
//!
//! - [`BodyMetrics`]: the ESF-551, FIT-8S, ESF-24 and (by report) EFS-A591S.
//! - [`BodyMetricsV2`]: the EFS-C651.
//!
//! Both implement [`BodyComposition`], so they can be used interchangeably;
//! each also offers a few metrics of its own.
//!
//! The arithmetic mirrors the Python library operation by operation
//! (truncation, floor division, ties-to-even rounding), so results match the
//! vendor app's figures exactly.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{Datelike, NaiveDate};

use crate::util::py_round;

/// Biological sex, as the formulas use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sex {
    /// Male.
    Male = 0,
    /// Female.
    Female = 1,
}

impl Sex {
    fn idx(self) -> usize {
        self as usize
    }
}

/// A metric value: some metrics are whole numbers, the rest decimals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MetricValue {
    /// A whole number (scores, indices, kcal, years).
    Int(i64),
    /// A decimal (percentages, kilograms, BMI).
    Float(f64),
}

impl MetricValue {
    /// The value as a float.
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Int(v) => v as f64,
            Self::Float(v) => v,
        }
    }
}

impl fmt::Display for MetricValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(v) => write!(f, "{v}"),
            Self::Float(v) => write!(f, "{v}"),
        }
    }
}

/// Metrics every body-composition algorithm provides.
pub trait BodyComposition {
    /// Body Mass Index, from height and weight alone.
    fn body_mass_index(&self) -> f64;
    /// Body fat as a percentage of total mass.
    fn body_fat_percentage(&self) -> f64;
    /// Total weight minus body fat, in kg.
    fn fat_free_weight(&self) -> f64;
    /// Fat just beneath the skin, as a percentage.
    fn subcutaneous_fat_percentage(&self) -> f64;
    /// Unitless index of fat in the abdominal cavity (range depends on the algorithm).
    fn visceral_fat_value(&self) -> i64;
    /// Total body water as a percentage of weight.
    fn body_water_percentage(&self) -> f64;
    /// Calories needed at rest.
    fn basal_metabolic_rate(&self) -> i64;
    /// Skeletal muscle as a percentage of weight.
    fn skeletal_muscle_percentage(&self) -> f64;
    /// Muscle mass in kg (fat-free mass excluding bone).
    fn muscle_mass(&self) -> f64;
    /// Bone mass in kg.
    fn bone_mass(&self) -> f64;
    /// Protein as a percentage of weight.
    fn protein_percentage(&self) -> f64;
    /// Estimated metabolic age in years.
    fn metabolic_age(&self) -> i64;
    /// Every metric this algorithm calculates, keyed by name. Inputs (weight,
    /// height, age, sex, impedance, athlete) are not included.
    fn as_map(&self) -> BTreeMap<&'static str, MetricValue>;
}

/// Inputs shared by both algorithms.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Inputs {
    weight: f64,
    height: f64,
    age: i64,
    sex: Sex,
    impedance: i64,
    athlete: bool,
}

fn floor(x: f64) -> f64 {
    x.floor()
}

/// Python's `int(x)`: truncate toward zero.
fn trunc(x: f64) -> i64 {
    x as i64
}

fn clamp_f(lo: f64, hi: f64, x: f64) -> f64 {
    lo.max(hi.min(x))
}

fn clamp_i(lo: i64, hi: i64, x: i64) -> i64 {
    lo.max(hi.min(x))
}

/// The algorithm the vendor app pairs with the ESF-551, FIT-8S, EFS-A591S and
/// ESF-24. Not the EFS-C651's (see [`BodyMetricsV2`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyMetrics {
    i: Inputs,
}

impl BodyMetrics {
    /// A calculator for one measurement.
    ///
    /// `athlete` adjusts body fat (and so everything derived from it) for
    /// athletic body types.
    pub fn new(weight_kg: f64, height_m: f64, age: u32, sex: Sex, impedance: u32, athlete: bool) -> Self {
        Self {
            i: Inputs {
                weight: weight_kg,
                height: height_m,
                age: age.into(),
                sex,
                impedance: impedance.into(),
                athlete,
            },
        }
    }

    fn s(&self) -> usize {
        self.i.sex.idx()
    }

    /// How close weight is to the ideal, 0-100.
    pub fn weight_score(&self) -> i64 {
        let s = self.s();
        let (height_factor, constant, factor) = ([100.0, 137.0], [80.0, 110.0], [0.7, 0.45]);
        let w = self.i.weight;
        let res = factor[s] * (height_factor[s] * self.i.height - constant[s]);
        if res <= w {
            if res * 1.3 < w {
                return 50;
            }
            return trunc(100.0 - 50.0 * (w - res) / (0.3 * res));
        }
        if res * 0.7 < w {
            return trunc(100.0 - 50.0 * (res - w) / (0.3 * res));
        }
        for x in 0..6 {
            if res * x as f64 / 10.0 > w {
                return x * 10;
            }
        }
        0
    }

    /// How close body fat is to the ideal range, 0-100.
    pub fn fat_score(&self) -> i64 {
        let constant = [16.0, 26.0][self.s()];
        let bfp = self.body_fat_percentage();
        if constant < bfp {
            if bfp >= 45.0 {
                return 50;
            }
            return trunc(100.0 - 50.0 * (bfp - constant) / (45.0 - constant));
        }
        trunc(100.0 - 50.0 * (constant - bfp) / (constant - 5.0))
    }

    /// How close BMI is to the ideal range.
    pub fn bmi_score(&self) -> i64 {
        let bmi = self.body_mass_index();
        if bmi >= 22.0 {
            if bmi >= 35.0 {
                return 50;
            }
            return trunc(100.0 - 3.85 * (bmi - 22.0));
        }
        if bmi >= 15.0 {
            return trunc(100.0 - 3.85 * (22.0 - bmi));
        }
        if bmi >= 10.0 {
            40
        } else if bmi >= 5.0 {
            30
        } else {
            20
        }
    }

    /// Overall score from the weight, fat and BMI scores, 0-100.
    pub fn health_score(&self) -> i64 {
        (self.weight_score() + self.fat_score() + self.bmi_score()).div_euclid(3)
    }

    fn ff1(&self, factors: [f64; 2]) -> f64 {
        1f64.max(factors[self.s()] * self.fat_free_weight())
    }
}

impl BodyComposition for BodyMetrics {
    fn body_mass_index(&self) -> f64 {
        floor(self.i.weight / (self.i.height * self.i.height) * 100.0) / 100.0
    }

    fn body_fat_percentage(&self) -> f64 {
        let s = self.s();
        let bmi = self.body_mass_index();
        let mut bfp = [0.103, 0.097][s] * self.i.age as f64 + [1.524, 1.545][s] * bmi
            - 500.0 / self.i.impedance as f64
            - [22.0, 12.7][s];
        if self.i.athlete {
            bfp = bfp / [3.5, 3.0][s] + bmi / [3.0, 2.4][s];
        }
        clamp_f(5.0, 75.0, floor(bfp * 10.0) / 10.0)
    }

    fn fat_free_weight(&self) -> f64 {
        py_round(self.i.weight * (1.0 - self.body_fat_percentage() / 100.0), 2)
    }

    fn subcutaneous_fat_percentage(&self) -> f64 {
        let s = self.s();
        py_round(
            [0.965, 0.983][s] * self.body_fat_percentage()
                - [0.22, 0.303][s] * self.visceral_fat_value() as f64,
            1,
        )
    }

    fn visceral_fat_value(&self) -> i64 {
        let s = self.s();
        let vfv = trunc(
            [0.8666, 0.8895][s] * self.body_mass_index()
                + [0.0082, 0.0943][s] * self.body_fat_percentage()
                + [0.026, -0.0534][s] * (self.i.weight - self.fat_free_weight())
                - [14.2692, 16.215][s],
        );
        clamp_i(1, 30, vfv)
    }

    fn body_water_percentage(&self) -> f64 {
        let ff1 = self.ff1([0.05, 0.06]);
        let bwp = py_round(
            [0.76, 0.73][self.s()] * (self.fat_free_weight() - ff1) / self.i.weight * 100.0,
            1,
        );
        clamp_f(10.0, 80.0, bwp)
    }

    fn basal_metabolic_rate(&self) -> i64 {
        clamp_i(900, 2500, trunc(self.fat_free_weight() * 21.6 + 370.0))
    }

    fn skeletal_muscle_percentage(&self) -> f64 {
        let ff1 = self.ff1([0.05, 0.06]);
        py_round(
            [0.68, 0.62][self.s()] * (self.fat_free_weight() - ff1) / self.i.weight * 100.0,
            1,
        )
    }

    fn muscle_mass(&self) -> f64 {
        let ff = self.ff1([0.05, 0.06]);
        py_round(self.fat_free_weight() - ff, 2)
    }

    fn bone_mass(&self) -> f64 {
        1f64.max(py_round([0.05, 0.06][self.s()] * self.fat_free_weight(), 2))
    }

    fn protein_percentage(&self) -> f64 {
        let bpp = py_round(
            100.0
                - [1.0, 1.05][self.s()] * self.body_fat_percentage()
                - self.bone_mass() / self.i.weight * 100.0
                - self.body_water_percentage(),
            1,
        );
        5f64.max(bpp)
    }

    fn metabolic_age(&self) -> i64 {
        let hs = self.health_score();
        const STEPS: [(i64, i64); 16] = [
            (50, 0),
            (60, 1),
            (65, 2),
            (68, 3),
            (70, 4),
            (73, 5),
            (75, 6),
            (80, 7),
            (85, 8),
            (88, 9),
            (90, 10),
            (93, 11),
            (95, 12),
            (97, 13),
            (98, 14),
            (99, 15),
        ];
        let adjustment = STEPS
            .iter()
            .find(|(limit, _)| hs < *limit)
            .map_or(16, |(_, adj)| *adj);
        18.max(self.i.age + 8 - adjustment)
    }

    fn as_map(&self) -> BTreeMap<&'static str, MetricValue> {
        use MetricValue::{Float, Int};
        BTreeMap::from([
            ("basal_metabolic_rate", Int(self.basal_metabolic_rate())),
            ("bmi_score", Int(self.bmi_score())),
            ("body_fat_percentage", Float(self.body_fat_percentage())),
            ("body_mass_index", Float(self.body_mass_index())),
            ("body_water_percentage", Float(self.body_water_percentage())),
            ("bone_mass", Float(self.bone_mass())),
            ("fat_free_weight", Float(self.fat_free_weight())),
            ("fat_score", Int(self.fat_score())),
            ("health_score", Int(self.health_score())),
            ("metabolic_age", Int(self.metabolic_age())),
            ("muscle_mass", Float(self.muscle_mass())),
            ("protein_percentage", Float(self.protein_percentage())),
            (
                "skeletal_muscle_percentage",
                Float(self.skeletal_muscle_percentage()),
            ),
            (
                "subcutaneous_fat_percentage",
                Float(self.subcutaneous_fat_percentage()),
            ),
            ("visceral_fat_value", Int(self.visceral_fat_value())),
            ("weight_score", Int(self.weight_score())),
        ])
    }
}

/// Every V2 metric in the algorithm's own fixed-point units: masses in tenths
/// of a kg, rates in tenths of a percent.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RawV2 {
    bmi: i64,
    fat_rate: i64,
    fat_kg: i64,
    ffm: i64,
    bone: i64,
    muscle: i64,
    muscle_rate: i64,
    water_rate: i64,
    skeletal_kg: i64,
    protein_rate: i64,
    bmr: i64,
    body_age: i64,
    vfal: i64,
    subcut_rate: i64,
}

/// Scale and round half up to an integer, as the algorithm does throughout.
fn func1(value: f64, factor: f64) -> i64 {
    trunc(value * factor + 0.5)
}

/// Tenths of a percent to tenths of a kg, truncating.
fn rate2kg(rate: i64, weight_dg: i64) -> i64 {
    (rate * weight_dg).div_euclid(1000)
}

/// Tenths of a kg to tenths of a percent, truncating.
fn kg2rate(mass_dg: i64, weight_dg: i64) -> i64 {
    (mass_dg * 1000).div_euclid(weight_dg)
}

/// The algorithm the vendor app pairs with the EFS-C651.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyMetricsV2 {
    i: Inputs,
    raw: RawV2,
}

impl BodyMetricsV2 {
    /// A calculator for one measurement. Height is taken to the nearest cm.
    pub fn new(weight_kg: f64, height_m: f64, age: u32, sex: Sex, impedance: u32, athlete: bool) -> Self {
        let i = Inputs {
            weight: weight_kg,
            height: height_m,
            age: age.into(),
            sex,
            impedance: impedance.into(),
            athlete,
        };
        Self {
            i,
            raw: Self::compute(&i),
        }
    }

    fn compute(i: &Inputs) -> RawV2 {
        let w = trunc(i.weight * 10.0);
        let h = (i.height * 100.0).round_ties_even() as i64;
        let (wf, hf) = (w as f64, h as f64);
        let z = i.impedance as f64;
        let age = i.age;
        let agef = age as f64;
        let male = i.sex == Sex::Male;
        let weight_kg = wf / 10.0;
        let h_m = hf / 100.0;

        // Lean body mass, and body fat as the remainder.
        let lbm_raw = 12.226 + 9.058 * (h_m * h_m) + 0.032 * wf - 0.0068 * z - 0.0542 * agef;
        let mut lbm = lbm_raw
            - if male {
                0.8
            } else if age < 50 {
                9.25
            } else {
                7.25
            };
        if male {
            // Applied twice, deliberately.
            if w < 610 {
                lbm *= 0.98;
            }
            if w < 610 {
                lbm *= 0.98;
            }
        } else {
            if w < 500 {
                lbm *= 1.02;
            }
            if w > 600 {
                lbm *= 0.96;
            }
            if h > 160 {
                lbm *= 1.03;
            }
        }

        let mut fat_mass = weight_kg - lbm;
        if i.athlete {
            fat_mass = if male {
                0.778 * fat_mass - 0.93
            } else {
                0.992 * fat_mass - 1.5
            };
        }
        let fat_rate = clamp_i(50, 750, trunc(fat_mass * 10000.0 / wf));

        let bmi = (weight_kg / (h_m * h_m) * 10.0).round_ties_even() as i64;
        let fat_kg = rate2kg(fat_rate, w);
        let ffm = w - fat_kg;

        // Bone, and muscle as what is left of fat-free mass.
        let mut bone = trunc(0.5158 * lbm_raw - if male { 1.802 } else { 2.4569 });
        bone = if bone > 22 { bone + 1 } else { bone - 1 };
        if i.athlete {
            bone += if bone < 20 {
                1
            } else if bone < 30 {
                2
            } else {
                3
            };
        }
        let muscle = ffm - bone;
        let muscle_rate = kg2rate(muscle, w);

        // Water, and skeletal muscle and protein derived from it.
        let mut water_rate = ((1000 - fat_rate) * 7).div_euclid(10);
        water_rate = func1(water_rate as f64, if water_rate > 500 { 0.98 } else { 1.02 });
        if i.athlete {
            water_rate = func1(water_rate as f64, if male { 0.996 } else { 0.985 }) + 4;
        }
        let water_rate = water_rate.max(350);
        let water_kg = rate2kg(water_rate, w);
        let skeletal_kg = trunc(0.832 * water_kg as f64 - 27.354);
        let protein_rate = clamp_i(
            20,
            300,
            kg2rate(trunc(func1(water_kg as f64, 0.275) as f64 - 1.36), w),
        );

        // Basal metabolic rate.
        let mut bmr = if male {
            func1(wf, 1.4916) + 878 - func1(hf, 0.726) - func1(agef, 8.976)
        } else {
            func1(wf, 1.0204) + 865 - func1(hf, 0.3934) - func1(agef, 6.204)
        };
        if i.athlete {
            bmr = trunc(1.16 * bmr as f64 - 149.0);
        }
        let bmr = bmr.max(500);

        // Body age, blended from two BMI-driven estimates.
        let bmif = bmi as f64;
        let a1 = clamp_i(age - 5, age + 5, trunc(agef + 28.428 - 0.1428 * bmif));
        let a2 = clamp_i(age - 8, age + 8, trunc(agef + 0.1724 * bmif - 34.931));
        let body_age = clamp_i(6, 99, trunc(0.4 * a1 as f64 + 0.6 * a2 as f64));

        // Visceral fat, on different curves above and below a
        // height-for-weight threshold.
        let h2 = (h * h) as f64;
        let mut vfal = if male {
            if hf >= 0.16 * wf + 63.0 {
                (-0.0015 * hf + 0.765) * wf / 10.0 - 0.143 * hf + 0.15 * agef - 5.0
            } else {
                30.5 * wf / (0.0826 * h2 - 0.4 * hf + 48.0) - 2.9 + 0.15 * agef
            }
        } else if w <= 5 * h - 130 {
            (-0.0024 * hf + 0.691) * wf / 10.0 - 0.027 * hf + 0.07 * agef - 10.5
        } else {
            (50 * w) as f64 / (0.1158 * h2 + 1.45 * hf - 120.0) - 6.0 + 0.07 * agef
        };
        if i.athlete {
            vfal = if vfal < 2.0 {
                1.0
            } else if vfal < 10.0 {
                vfal - 2.0
            } else if vfal < 20.0 {
                vfal * 0.8
            } else {
                vfal * 0.85
            };
        }
        let vfal = clamp_i(1, 50, trunc(vfal));

        // Subcutaneous fat.
        let subcut_index = clamp_i(10, 300, trunc(0.031 * z + 0.94 * bmif + 1.049 * agef - 210.772));
        let mut subcut_kg = fat_kg as f64 - 9.4 * subcut_index as f64 / 34.0;
        if i.athlete {
            subcut_kg *= 0.85;
        }
        let subcut_rate = clamp_i(10, 600, trunc(1000.0 * subcut_kg / wf));

        RawV2 {
            bmi,
            fat_rate,
            fat_kg,
            ffm,
            bone,
            muscle,
            muscle_rate,
            water_rate,
            skeletal_kg,
            protein_rate,
            bmr,
            body_age,
            vfal,
            subcut_rate,
        }
    }

    /// Body fat in kg.
    pub fn body_fat_mass(&self) -> f64 {
        self.raw.fat_kg as f64 / 10.0
    }

    /// Skeletal muscle in kg.
    pub fn skeletal_muscle_mass(&self) -> f64 {
        self.raw.skeletal_kg as f64 / 10.0
    }

    /// Muscle mass as a percentage of weight. Truncated by the algorithm; the
    /// app rounds instead, so this can read 0.1 lower than the app.
    pub fn muscle_percentage(&self) -> f64 {
        self.raw.muscle_rate as f64 / 10.0
    }
}

impl BodyComposition for BodyMetricsV2 {
    fn body_mass_index(&self) -> f64 {
        self.raw.bmi as f64 / 10.0
    }

    fn body_fat_percentage(&self) -> f64 {
        self.raw.fat_rate as f64 / 10.0
    }

    fn fat_free_weight(&self) -> f64 {
        self.raw.ffm as f64 / 10.0
    }

    fn subcutaneous_fat_percentage(&self) -> f64 {
        self.raw.subcut_rate as f64 / 10.0
    }

    /// Between 1 and 50 (the other algorithm reports 1-30).
    fn visceral_fat_value(&self) -> i64 {
        self.raw.vfal
    }

    fn body_water_percentage(&self) -> f64 {
        self.raw.water_rate as f64 / 10.0
    }

    fn basal_metabolic_rate(&self) -> i64 {
        self.raw.bmr
    }

    fn skeletal_muscle_percentage(&self) -> f64 {
        py_round(self.skeletal_muscle_mass() / self.i.weight * 100.0, 1)
    }

    fn muscle_mass(&self) -> f64 {
        self.raw.muscle as f64 / 10.0
    }

    fn bone_mass(&self) -> f64 {
        self.raw.bone as f64 / 10.0
    }

    fn protein_percentage(&self) -> f64 {
        self.raw.protein_rate as f64 / 10.0
    }

    fn metabolic_age(&self) -> i64 {
        self.raw.body_age
    }

    fn as_map(&self) -> BTreeMap<&'static str, MetricValue> {
        use MetricValue::{Float, Int};
        BTreeMap::from([
            ("basal_metabolic_rate", Int(self.basal_metabolic_rate())),
            ("body_fat_mass", Float(self.body_fat_mass())),
            ("body_fat_percentage", Float(self.body_fat_percentage())),
            ("body_mass_index", Float(self.body_mass_index())),
            ("body_water_percentage", Float(self.body_water_percentage())),
            ("bone_mass", Float(self.bone_mass())),
            ("fat_free_weight", Float(self.fat_free_weight())),
            ("metabolic_age", Int(self.metabolic_age())),
            ("muscle_mass", Float(self.muscle_mass())),
            ("muscle_percentage", Float(self.muscle_percentage())),
            ("protein_percentage", Float(self.protein_percentage())),
            ("skeletal_muscle_mass", Float(self.skeletal_muscle_mass())),
            (
                "skeletal_muscle_percentage",
                Float(self.skeletal_muscle_percentage()),
            ),
            (
                "subcutaneous_fat_percentage",
                Float(self.subcutaneous_fat_percentage()),
            ),
            ("visceral_fat_value", Int(self.visceral_fat_value())),
        ])
    }
}

/// Age in full years on `today`, the way the app counts it: a birthday still
/// ahead this year is not counted.
pub fn calc_age(birthdate: NaiveDate, today: NaiveDate) -> i32 {
    let mut years = today.year() - birthdate.year();
    if (today.month(), today.day()) < (birthdate.month(), birthdate.day()) {
        years -= 1;
    }
    years
}
