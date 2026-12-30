//! Ported from upstream tests/unit/test_esf24_protocol.py.

use etekcity_scale::WeightUnit;
use etekcity_scale::protocol::esf24::*;
use etekcity_scale::{BodyComposition, BodyMetrics, Sex};

fn h(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

const V15: u8 = DEFAULT_VENDOR_BYTE;

fn reading(weight_kg: f64, impedance: Option<u32>, impedance_500khz: Option<u32>) -> Reading {
    Reading {
        weight_kg,
        impedance,
        impedance_500khz,
    }
}

#[test]
fn unit_update_command() {
    assert_eq!(
        hex::encode(build_unit_update_command(WeightUnit::Kg, V15)),
        "1309150110283700a1"
    );
    assert_eq!(
        hex::encode(build_unit_update_command(WeightUnit::Lb, V15)),
        "1309150210283700a2"
    );
    assert_eq!(
        hex::encode(build_unit_update_command(WeightUnit::St, V15)),
        "1309150810283700a8"
    );
}

#[test]
fn measurement_initiation_command() {
    let fixed = 1_700_000_000;
    let cmd = build_measurement_initiation_command_at(V15, fixed);
    assert_eq!(cmd.len(), 8);
    assert_eq!(cmd[0..3], [0x20, 0x08, 0x15]);
    assert_eq!(
        u32::from_le_bytes(cmd[3..7].try_into().unwrap()) as u64,
        fixed - EPOCH_OFFSET
    );
    assert_eq!(cmd[7], cmd[..7].iter().fold(0u8, |a, &b| a.wrapping_add(b)));
}

#[test]
fn parse_weight_basic() {
    assert_eq!(
        parse_weight(&h("100b152710010000000000"), V15).unwrap().weight_kg,
        100.0
    );
    assert_eq!(
        parse_weight(&h("100b151b90010000000000"), V15).unwrap().weight_kg,
        70.56
    );
}

#[test]
fn final_frame_surfaces_both_impedances() {
    assert_eq!(
        parse_weight(&h("100b152b4801016b013445"), V15),
        Some(reading(110.80, Some(363), Some(308)))
    );
}

#[test]
fn is_measurement_frame_cases() {
    assert!(is_measurement_frame(&h("100b152b4801016b013445"), V15));
    assert!(is_measurement_frame(&h("100b152b4800016b013445"), V15));
    assert!(!is_measurement_frame(&h("100e1504540100016b0134000045"), V15));
    assert!(!is_measurement_frame(&h("140b150000000000000000"), V15));
    assert!(!is_measurement_frame(&h("120f15000000000000000000000000"), V15));
}

#[test]
fn parse_weight_rejects_settling_frame() {
    assert!(parse_weight(&h("100b152b4800016b013445"), V15).is_none());
}

#[test]
fn parse_weight_omits_unmeasured_resistances_per_value() {
    assert_eq!(
        parse_weight(&h("100b152b4801016b000045"), V15),
        Some(reading(110.80, Some(363), None))
    );
    assert_eq!(
        parse_weight(&h("100b152b48010000013445"), V15),
        Some(reading(110.80, None, Some(308)))
    );
}

#[test]
fn parsed_frame_feeds_body_metrics() {
    let data = parse_weight(&h("100b152b4801016b013445"), V15).unwrap();
    let metrics = BodyMetrics::new(
        data.weight_kg,
        1.85,
        40,
        Sex::Male,
        data.impedance.unwrap(),
        false,
    );
    assert!((5.0..=75.0).contains(&metrics.body_fat_percentage()));
    assert!(metrics.basal_metabolic_rate() > 900);
}

// ---- stored offline measurements ------------------------------------------------

#[test]
fn stored_measurement_query_matches_capture() {
    let cmd = build_stored_measurement_query(V15);
    assert_eq!(hex::encode(&cmd), "2204153b");
}

#[test]
fn parse_stored_measurement_decodes_captured_records() {
    let cases: [(&str, u8, u8, u64, f64, u32, u32); 7] = [
        (
            "2314150601013d5b302bb60000000000000000fd",
            6,
            1,
            0x305B3D01,
            111.90,
            0,
            0,
        ),
        (
            "231415060232a15c3002d0000000000000000085",
            6,
            2,
            0x305CA132,
            7.20,
            0,
            0,
        ),
        (
            "231415060387105e3002b200000000000000002e",
            6,
            3,
            0x305E1087,
            6.90,
            0,
            0,
        ),
        (
            "231415060443836a3002c600000000000000007e",
            6,
            4,
            0x306A8343,
            7.10,
            0,
            0,
        ),
        (
            "231415060509806e3002cb00000000000000004b",
            6,
            5,
            0x306E8009,
            7.15,
            0,
            0,
        ),
        (
            "2314150606b9eb6e3002300000000000000000cc",
            6,
            6,
            0x306EEBB9,
            5.60,
            0,
            0,
        ),
        (
            "23141501016e6e73302b48016b013400000000e1",
            1,
            1,
            0x30736E6E,
            110.80,
            363,
            308,
        ),
    ];
    for (hx, count, index, ts_raw, weight, r1, r2) in cases {
        let f = parse_stored_measurement(&h(hx), V15).unwrap();
        assert_eq!(
            (
                f.count,
                f.index,
                f.timestamp,
                f.weight_kg,
                f.resistance_1,
                f.resistance_2
            ),
            (count, index, ts_raw + EPOCH_OFFSET, weight, r1, r2),
            "{hx}"
        );
    }
}

#[test]
fn parse_stored_measurement_empty_store() {
    let f = parse_stored_measurement(&h("231415000000000000000000000000000000004c"), V15).unwrap();
    assert_eq!(f.count, 0);
}

#[test]
fn stored_record_measurements_match_live_final_frame() {
    let stored = parse_stored_measurement(&h("23141501016e6e73302b48016b013400000000e1"), V15).unwrap();
    let live = parse_weight(&h("100b152b4801016b013445"), V15).unwrap();
    assert_eq!(stored.measurements(), live);
}

#[test]
fn stored_record_measurements_omit_unmeasured_resistances() {
    let f = parse_stored_measurement(&h("2314150601013d5b302bb60000000000000000fd"), V15).unwrap();
    assert_eq!(f.measurements(), reading(111.90, None, None));
}

#[test]
fn parse_stored_measurement_rejects_bad_checksum() {
    let good = h("23141501016e6e73302b48016b013400000000e1");
    assert!(parse_stored_measurement(&good, V15).is_some());
    let mut bad_trailer = good.clone();
    *bad_trailer.last_mut().unwrap() ^= 0xFF;
    assert!(parse_stored_measurement(&bad_trailer, V15).is_none());
    let mut bad_body = good.clone();
    bad_body[9] ^= 0x01;
    assert!(parse_stored_measurement(&bad_body, V15).is_none());
}

#[test]
fn parse_stored_measurement_rejects_non_stored_frames() {
    assert!(parse_stored_measurement(&h("100b152b4801016b013445"), V15).is_none());
    assert!(parse_stored_measurement(&h("23141501016e6e7330"), V15).is_none());
    assert!(parse_stored_measurement(&h("2313ff04015dcdb6311cd901fc01f00000002e"), V15).is_none());
}

#[test]
fn is_stored_measurement_frame_cases() {
    assert!(is_stored_measurement_frame(
        &h("23141501016e6e73302b48016b013400000000e1"),
        V15
    ));
    assert!(is_stored_measurement_frame(
        &h("231415000000000000000000000000000000004c"),
        V15
    ));
    assert!(!is_stored_measurement_frame(&h("100b152b4801016b013445"), V15));
    assert!(!is_stored_measurement_frame(&h("23141501016e6e7330"), V15));
    assert!(!is_stored_measurement_frame(
        &h("2313ff04015dcdb6311cd901fc01f00000002e"),
        V15
    ));
}

#[test]
fn parse_weight_rejects_other_qn_frame_variants() {
    let es30m_like = h("100e1504540100016b0134000045");
    assert_eq!(es30m_like.len(), 14);
    assert!(parse_weight(&es30m_like, V15).is_none());
    assert!(parse_weight(&h("120b152b4801016b013445"), V15).is_none());
    assert!(parse_weight(&h("100b16"), V15).is_none());
}

// ---- short-frame firmware variant -------------------------------------------------

#[test]
fn measurement_frame_12_byte_variant() {
    assert!(is_measurement_frame(&h("100b152378010000000000cc"), V15));
    assert!(is_measurement_frame(&h("100b15221000000000000062"), V15));
    assert_eq!(
        parse_weight(&h("100b152378010000000000cc"), V15),
        Some(reading(90.80, None, None))
    );
    assert_eq!(
        parse_weight(&h("100b15230f01022501f80083"), V15),
        Some(reading(89.75, Some(549), Some(504)))
    );
    assert!(parse_weight(&h("100b15221000000000000062"), V15).is_none());
    assert!(parse_weight(&h("100b1522fb0000000000004d"), V15).is_none());
}

#[test]
fn stored_measurement_16_byte_variant() {
    let cases: [(&str, u8, u8, u64, f64, u32, u32); 4] = [
        ("2310150a0613ee0c3221e3000000009b", 10, 6, 0x320CEE13, 86.75, 0, 0),
        ("2310150a07e5a4243221d4000000002d", 10, 7, 0x3224A4E5, 86.60, 0, 0),
        (
            "231015020112213932238c023c0216ee",
            2,
            1,
            0x32392112,
            91.00,
            572,
            534,
        ),
        (
            "2310150202a2213932238c023a0242a9",
            2,
            2,
            0x323921A2,
            91.00,
            570,
            578,
        ),
    ];
    for (hx, count, index, ts_raw, weight, r1, r2) in cases {
        let payload = h(hx);
        assert!(is_stored_measurement_frame(&payload, V15));
        let f = parse_stored_measurement(&payload, V15).unwrap();
        assert_eq!(
            (
                f.count,
                f.index,
                f.timestamp,
                f.weight_kg,
                f.resistance_1,
                f.resistance_2
            ),
            (count, index, ts_raw + EPOCH_OFFSET, weight, r1, r2),
            "{hx}"
        );
    }
    let mut bad = h("231015020112213932238c023c0216ee");
    bad[9] ^= 0x01;
    assert!(parse_stored_measurement(&bad, V15).is_none());
}

// ---- vendor byte ----------------------------------------------------------------------

#[test]
fn unit_request_accepts_every_length_and_vendor_byte() {
    for hx in [
        "120f159ea50b44ac043905320000e8",
        "1210ff7720760003ff040505000a054d",
        "1211ff230a670003ff03030500000507cf",
    ] {
        assert!(is_unit_request_frame(&h(hx)), "{hx}");
    }
}

#[test]
fn unit_request_rejects_other_frames() {
    assert!(!is_unit_request_frame(&h("120f15")));
    assert!(!is_unit_request_frame(&h("140b150000000000000000")));
    assert!(!is_unit_request_frame(&h("100b152b4801016b013445")));
}

#[test]
fn commands_echo_vendor_byte() {
    assert_eq!(
        hex::encode(build_unit_update_command(WeightUnit::Kg, 0xFF)),
        "1309ff01102837008b"
    );
    assert_eq!(
        hex::encode(build_unit_update_command(WeightUnit::Lb, 0xFF)),
        "1309ff02102837008c"
    );
    let cmd = build_measurement_initiation_command(0xFF);
    assert_eq!(cmd[0..3], [0x20, 0x08, 0xff]);
    assert_eq!(cmd[7], cmd[..7].iter().fold(0u8, |a, &b| a.wrapping_add(b)));
    assert_eq!(hex::encode(build_end_measurement_command(V15)), "1f05151049");
    assert_eq!(hex::encode(build_end_measurement_command(0xFF)), "1f05ff1033");
    assert_eq!(hex::encode(build_stored_measurement_query(0xFF)), "2204ff25");
}

#[test]
fn measurement_init_request() {
    assert!(is_measurement_init_request(&h("140b150000010000000035"), 0x15));
    assert!(is_measurement_init_request(&h("140bff000001000000001f"), 0xFF));
    assert!(is_measurement_init_request(&h("140b15000001000000000035"), 0x15));
    assert!(!is_measurement_init_request(&h("140b1500000100"), V15));
    assert!(!is_measurement_init_request(&h("140bff000001000000001f"), V15));
    assert!(!is_measurement_init_request(&h("100b152b4801016b013445"), V15));
}

#[test]
fn set_time_ack() {
    assert!(is_set_time_ack(&h("210515013c"), V15));
    assert!(is_set_time_ack(&h("2104ff0125"), 0xFF));
    assert!(is_set_time_ack(&h("2105ff0126"), 0xFF));
    assert!(is_set_time_ack(&h("2104150124"), V15));
    assert!(!is_set_time_ack(&h("2106ff01547b"), 0xFF));
    assert!(!is_set_time_ack(&h("21051501"), V15));
    assert!(!is_set_time_ack(&h("2104ff0125"), V15));
}

#[test]
fn frames_match_the_sessions_vendor_byte() {
    let final_ = h("100bff14f00101fb01f30f");
    assert!(is_measurement_frame(&final_, 0xFF));
    assert_eq!(
        parse_weight(&final_, 0xFF),
        Some(reading(53.60, Some(507), Some(499)))
    );
    assert!(!is_measurement_frame(&final_, V15));
    assert!(parse_weight(&final_, V15).is_none());

    let record = h("2313ff04015dcdb6311cd901fc01f00000002e");
    assert!(is_stored_measurement_frame(&record, 0xFF));
    let f = parse_stored_measurement(&record, 0xFF).unwrap();
    assert_eq!((f.count, f.index), (4, 1));
    assert_eq!(f.measurements(), reading(73.85, Some(508), Some(496)));
}
