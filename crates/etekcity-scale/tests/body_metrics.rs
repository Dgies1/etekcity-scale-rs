//! Ported from upstream tests/unit/test_body_metrics.py.

use chrono::NaiveDate;
use etekcity_scale::{BodyComposition, BodyMetrics, BodyMetricsV2, MetricValue, Sex, calc_age};

fn v1(weight: f64, height: f64, age: u32, sex: Sex, impedance: u32) -> BodyMetrics {
    BodyMetrics::new(weight, height, age, sex, impedance, false)
}

fn athlete(weight: f64, height: f64, age: u32, sex: Sex, impedance: u32) -> BodyMetrics {
    BodyMetrics::new(weight, height, age, sex, impedance, true)
}

#[test]
fn calculations_work() {
    let m = v1(75.0, 1.80, 30, Sex::Male, 500);
    assert!(m.body_mass_index() > 0.0);
    assert!(m.body_fat_percentage() > 0.0);
    assert!(m.body_water_percentage() > 0.0);
    assert!(m.basal_metabolic_rate() > 0);
    assert!(m.health_score() >= 0);
    assert!((m.body_mass_index() - 75.0 / (1.80 * 1.80)).abs() < 1.0);
}

#[test]
fn different_sex() {
    let male = v1(70.0, 1.75, 25, Sex::Male, 550);
    let female = v1(60.0, 1.65, 25, Sex::Female, 600);
    assert_ne!(male.body_fat_percentage(), female.body_fat_percentage());
    assert_ne!(male.body_water_percentage(), female.body_water_percentage());
}

#[test]
fn body_fat_matches_vesync_app_hardware_vectors() {
    assert_eq!(v1(74.50, 1.70, 43, Sex::Male, 524).body_fat_percentage(), 20.7);
    assert_eq!(v1(80.58, 1.75, 26, Sex::Female, 525).body_fat_percentage(), 29.5);
}

#[test]
fn athlete_body_fat_matches_vesync_app_hardware_vectors() {
    assert_eq!(
        athlete(74.55, 1.70, 43, Sex::Male, 526).body_fat_percentage(),
        14.5
    );
    assert_eq!(
        athlete(80.50, 1.75, 26, Sex::Female, 525).body_fat_percentage(),
        20.7
    );
}

#[test]
fn athlete_mode_cascades_to_downstream_metrics() {
    let female = athlete(80.50, 1.75, 26, Sex::Female, 525);
    assert_eq!(female.fat_free_weight(), 63.84);
    assert_eq!(female.basal_metabolic_rate(), 1748);
    assert!(v1(80.50, 1.75, 26, Sex::Female, 525).fat_free_weight() < female.fat_free_weight());
}

#[test]
fn athlete_body_fat_shares_the_base_lower_clamp() {
    assert_eq!(
        athlete(35.65, 1.80, 20, Sex::Male, 800).body_fat_percentage(),
        5.0
    );
}

#[test]
fn as_map_returns_every_computed_metric() {
    let m = v1(74.50, 1.70, 43, Sex::Male, 524);
    let map = m.as_map();
    assert_eq!(
        map["body_fat_percentage"],
        MetricValue::Float(m.body_fat_percentage())
    );
    assert_eq!(
        map["basal_metabolic_rate"],
        MetricValue::Int(m.basal_metabolic_rate())
    );
    for key in [
        "body_mass_index",
        "fat_free_weight",
        "body_water_percentage",
        "skeletal_muscle_percentage",
        "muscle_mass",
        "bone_mass",
        "protein_percentage",
        "subcutaneous_fat_percentage",
        "visceral_fat_value",
        "health_score",
        "metabolic_age",
    ] {
        assert!(map.contains_key(key), "{key}");
    }
    for input in ["weight", "height", "age", "sex", "impedance", "athlete"] {
        assert!(!map.contains_key(input), "{input}");
    }
}

#[test]
fn as_map_reflects_athlete_mode() {
    let base = v1(74.55, 1.70, 43, Sex::Male, 526).as_map();
    let ath = athlete(74.55, 1.70, 43, Sex::Male, 526).as_map();
    assert_eq!(ath["body_fat_percentage"], MetricValue::Float(14.5));
    assert_ne!(base["body_fat_percentage"], ath["body_fat_percentage"]);
    assert!(base.keys().eq(ath.keys()));
}

#[test]
fn calc_age_is_birthday_aware() {
    let today = NaiveDate::from_ymd_opt(2026, 7, 25).unwrap();
    let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
    assert_eq!(calc_age(d(1990, 7, 24), today), 36);
    assert_eq!(calc_age(d(1990, 7, 25), today), 36);
    assert_eq!(calc_age(d(1990, 7, 26), today), 35);
    assert_eq!(calc_age(d(1990, 12, 1), today), 35);
    assert_eq!(calc_age(d(1990, 1, 1), today), 36);
}

#[test]
fn edge_cases() {
    let low = v1(40.0, 1.80, 20, Sex::Male, 800);
    let high = v1(150.0, 1.60, 50, Sex::Female, 300);
    assert!(low.body_mass_index() > 0.0 && high.body_mass_index() > 0.0);
    assert!(low.body_fat_percentage() >= 0.0 && high.body_fat_percentage() >= 0.0);
}

// ---- BodyMetricsV2 (EFS-C651) ----------------------------------------------------
//
// Real measurements: weight and impedance from decrypted EFS-C651 sessions;
// every expected value is what the vendor app displayed.

fn capture_a(athlete: bool) -> BodyMetricsV2 {
    BodyMetricsV2::new(74.35, 1.75, 33, Sex::Male, 488, athlete)
}

fn capture_b() -> BodyMetricsV2 {
    BodyMetricsV2::new(60.70, 1.75, 32, Sex::Female, 528, false)
}

fn check_v2(m: &BodyMetricsV2, expected: &[(&str, f64)]) {
    let map = m.as_map();
    for (name, want) in expected {
        assert_eq!(map[name].as_f64(), *want, "{name}");
    }
}

#[test]
fn v2_matches_app_capture_a() {
    check_v2(
        &capture_a(false),
        &[
            ("body_mass_index", 24.3),
            ("body_fat_percentage", 22.1),
            ("fat_free_weight", 57.9),
            ("bone_mass", 2.9),
            ("body_water_percentage", 53.4),
            ("skeletal_muscle_mass", 30.2),
            ("protein_percentage", 14.4),
            ("basal_metabolic_rate", 1563.0),
            ("metabolic_age", 34.0),
            ("visceral_fat_value", 11.0),
            ("subcutaneous_fat_percentage", 19.5),
        ],
    );
}

#[test]
fn v2_matches_app_capture_b() {
    check_v2(
        &capture_b(),
        &[
            ("body_mass_index", 19.8),
            ("body_fat_percentage", 26.9),
            ("fat_free_weight", 44.4),
            ("bone_mass", 2.6),
            ("body_water_percentage", 50.1),
            ("skeletal_muscle_mass", 22.5),
            ("protein_percentage", 13.5),
            ("basal_metabolic_rate", 1216.0),
            ("metabolic_age", 31.0),
            ("visceral_fat_value", 3.0),
            ("subcutaneous_fat_percentage", 25.7),
        ],
    );
}

#[test]
fn v2_muscle_percentage_truncates_where_the_app_rounds() {
    assert_eq!(capture_a(false).muscle_percentage(), 74.0);
    assert_eq!(capture_b().muscle_percentage(), 68.8);
}

#[test]
fn v2_mass_identities_hold() {
    for (m, weight) in [(capture_a(false), 74.35f64), (capture_b(), 60.70)] {
        let truncated = (weight * 10.0).trunc() / 10.0;
        assert!((m.body_fat_mass() + m.fat_free_weight() - truncated).abs() <= 0.05);
        assert!((m.bone_mass() + m.muscle_mass() - m.fat_free_weight()).abs() <= 0.001);
    }
}

#[test]
fn v2_as_map_has_shared_surface_and_extras_but_no_scores() {
    let map = capture_a(false).as_map();
    for name in [
        "body_mass_index",
        "body_fat_percentage",
        "fat_free_weight",
        "subcutaneous_fat_percentage",
        "visceral_fat_value",
        "body_water_percentage",
        "basal_metabolic_rate",
        "skeletal_muscle_percentage",
        "muscle_mass",
        "bone_mass",
        "protein_percentage",
        "metabolic_age",
        "body_fat_mass",
    ] {
        assert!(map.contains_key(name), "{name}");
    }
    for name in ["weight_score", "fat_score", "bmi_score", "health_score"] {
        assert!(!map.contains_key(name), "{name}");
    }
    assert_eq!(map["body_fat_percentage"], MetricValue::Float(22.1));
}

#[test]
fn v2_athlete_mode_lowers_body_fat() {
    let (normal, ath) = (capture_a(false), capture_a(true));
    assert!(ath.body_fat_percentage() < normal.body_fat_percentage());
    assert!(ath.bone_mass() > normal.bone_mass());
    assert_ne!(ath.basal_metabolic_rate(), normal.basal_metabolic_rate());
    assert!(ath.as_map().keys().eq(normal.as_map().keys()));
}

#[test]
fn v2_height_is_taken_to_the_nearest_centimetre() {
    let a = BodyMetricsV2::new(74.35, 1.754, 33, Sex::Male, 488, false);
    assert_eq!(a.as_map(), capture_a(false).as_map());
}
