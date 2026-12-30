//! Ported from upstream tests/unit/test_esf551_protocol.py,
//! test_fit8s_protocol.py and test_efsc651_protocol.py.

use etekcity_scale::protocol::{efsc651, esf551, fit8s};

fn h(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

// ---- ESF-551 ----------------------------------------------------------------

#[test]
fn esf551_parse() {
    let with_impedance = h("a502001000000161a100e80300640000000000010100");
    let r = esf551::parse(&with_impedance).unwrap();
    assert_eq!(r.weight_kg, 1.0);
    assert_eq!(r.impedance, Some(100));
    assert_eq!(r.display_unit, 0);

    let without_impedance = h("a502001000000161a100e80300640000000000010000");
    let r = esf551::parse(&without_impedance).unwrap();
    assert_eq!(r.weight_kg, 1.0);
    assert_eq!(r.impedance, None);
    assert_eq!(r.display_unit, 0);

    assert!(esf551::parse(&[0u8; 22]).is_none());
    assert!(esf551::parse(&with_impedance[..21]).is_none());
}

const LIVE_FRAME: &str = "a502cc10004d0161a1000c1b0100003d2d3267000100";
const FINAL_FRAME: &str = "a502cd1000490161a1000c1b0100003f2d3267010100";

#[test]
fn esf551_is_frame_accepts_live_and_final() {
    assert!(esf551::is_frame(&h(LIVE_FRAME)));
    assert!(esf551::is_frame(&h(FINAL_FRAME)));
}

#[test]
fn esf551_is_frame_rejects_foreign_or_short() {
    assert!(!esf551::is_frame(&[0u8; 22]));
    assert!(!esf551::is_frame(&h(FINAL_FRAME)[..21]));
    assert!(!esf551::is_frame(&[]));
}

#[test]
fn esf551_parse_returns_none_for_live_frame() {
    assert!(esf551::parse(&h(LIVE_FRAME)).is_none());
    assert_eq!(
        esf551::parse(&h(FINAL_FRAME)),
        Some(esf551::Reading {
            display_unit: 0,
            weight_kg: 72.46,
            impedance: None
        })
    );
}

#[test]
fn esf551_unit_update_payload() {
    use etekcity_scale::WeightUnit;
    assert_eq!(
        hex::encode(esf551::build_unit_update_payload(WeightUnit::Kg)),
        "a5220305002b0163a10000"
    );
    assert_eq!(esf551::build_unit_update_payload(WeightUnit::Lb)[5], 42);
    assert_eq!(esf551::build_unit_update_payload(WeightUnit::Lb)[10], 1);
    assert_eq!(esf551::build_unit_update_payload(WeightUnit::St)[5], 41);
    assert_eq!(esf551::build_unit_update_payload(WeightUnit::St)[10], 2);
}

// ---- FIT-8S -----------------------------------------------------------------

const FIT8S_ADDRESS: &str = "A9:89:5D:ED:A0:63";
const SAMPLE_KG: &str = "0163a0ed5d89a9c0a901563a0100000100020300";
const SAMPLE_KG_WITH_IMPEDANCE: &str = "0163a0ed5d89a9c0a9017c3c0119020100020300";
const SAMPLE_LB: &str = "0163a0ed5d89a9c0a901563a0100000101020300";
const SAMPLE_ST: &str = "0163a0ed5d89a9c0a901563a0100000102020300";

#[test]
fn fit8s_parse() {
    let addr = Some(FIT8S_ADDRESS);
    let r = fit8s::parse(&h(SAMPLE_KG), addr).unwrap();
    assert_eq!(r.weight_kg, 80.47);
    assert_eq!(r.display_unit, 0);
    assert_eq!(r.impedance, None);

    let r = fit8s::parse(&h(SAMPLE_KG_WITH_IMPEDANCE), addr).unwrap();
    assert_eq!(r.weight_kg, 81.02);
    assert_eq!(r.display_unit, 0);
    assert_eq!(r.impedance, Some(537));

    assert_eq!(fit8s::parse(&h(SAMPLE_LB), addr).unwrap().display_unit, 1);
    assert_eq!(fit8s::parse(&h(SAMPLE_ST), addr).unwrap().display_unit, 2);

    // Address validation is skipped when no address is given.
    assert_eq!(fit8s::parse(&h(SAMPLE_KG), None).unwrap().weight_kg, 80.47);

    let kg = h(SAMPLE_KG);
    assert!(fit8s::parse(&kg[..kg.len() - 1], addr).is_none());
    let mut longer = kg.clone();
    longer.push(0);
    assert!(fit8s::parse(&longer, addr).is_none());

    let mut wrong_mac = kg.clone();
    wrong_mac[3] ^= 0xFF;
    assert!(fit8s::parse(&wrong_mac, addr).is_none());

    let mut unstable = kg.clone();
    unstable[15] = 0;
    assert!(fit8s::parse(&unstable, addr).is_none());

    // A CoreBluetooth UUID is not a MAC: unparseable, not unvalidated.
    assert!(fit8s::parse(&kg, Some("AF727D4C-932A-D465-3F2C-A6640868DE71")).is_none());
}

// ---- EFS-C651 ---------------------------------------------------------------
//
// Two decrypted 0x4422 result frames from a real EFS-C651. Each reproduces
// the body fat the vendor app showed for the same measurement.

const RESULT_A: &str = "32323635303933365f5f5f5f5f5f5f5f5f5f5f5f00006e2201ad3687002ed8726a0102000002";
const RESULT_B: &str = "32323635303933365f5f5f5f5f5f5f5f5f5f5f5f01001ced001b148d00338d736a0102000002";

#[test]
fn c651_decode_impedance_captures() {
    assert_eq!(efsc651::decode_impedance(&h(RESULT_A)), Some(488));
    assert_eq!(efsc651::decode_impedance(&h(RESULT_B)), Some(528));
}

#[test]
fn c651_decode_impedance_rejections() {
    let with_field = |field: [u8; 4]| {
        let mut pt = h(RESULT_A);
        pt[25..29].copy_from_slice(&field);
        efsc651::decode_impedance(&pt)
    };
    assert_eq!(
        with_field(0xFF_FFFFu32.to_le_bytes()),
        None,
        "no-measurement sentinel"
    );
    assert_eq!(with_field([0xFF; 4]), None, "sentinel with padded bytes");
    assert_eq!(with_field([0; 4]), None, "weight-only reading");
    assert_eq!(
        with_field(0x0000_0100_u32.to_le_bytes()),
        None,
        "128 ohm is under the floor"
    );
    assert_eq!(efsc651::decode_impedance(&h(RESULT_A)[..26]), None, "short frame");
}

#[test]
fn c651_parse_result() {
    let m = efsc651::parse_result(&h(RESULT_A)).unwrap();
    assert_eq!(m.weight_kg, 74.35);
    assert_eq!(m.impedance, Some(488));
    assert_eq!(m.display_unit, Some(0));
    assert!(m.final_);

    let m = efsc651::parse_result(&h(RESULT_B)).unwrap();
    assert_eq!(m.weight_kg, 60.70);
    assert_eq!(m.impedance, Some(528));
    assert_eq!(m.display_unit, Some(0));
}

#[test]
fn c651_heart_rate_always_none() {
    assert_eq!(efsc651::parse_result(&h(RESULT_A)).unwrap().heart_rate, None);
    assert_eq!(efsc651::parse_result(&h(RESULT_B)).unwrap().heart_rate, None);
}
