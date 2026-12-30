//! Ported from upstream tests/unit/test_detection.py. Fixtures are real
//! captured manufacturer-data values (company ID stripped) unless noted.

use std::collections::HashMap;

use super::*;

fn h(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

const MFR: u16 = ETEKCITY_MANUFACTURER_ID;
const QN: u16 = QN_MANUFACTURER_ID;

const ESF551_PAYLOAD: &str = "0162291c004dd00002"; // D0:4D:00:1C:29:62, code 2
const FIT8S_PAYLOAD: &str = "0163a0ed5d89a9c0a901563a0100000100020300"; // code 49321
const PURIFIER_PAYLOAD: &str = "018e31e5519140c623020202"; // air purifier, code 0xC623
const ESF24_PAYLOAD: &str = "012601000607aa0b44ac04"; // QN, code 0x0126
const ESF17_PAYLOAD: &str = "00d30100005b0d1cfefefe"; // QN, code 0x00D3
const RENPHO_QN_PAYLOAD: &str = "09e900000003aa670003ff"; // foreign QN, code 0x09E9
const EFSA591S_PAYLOAD: &str = "0145862801eacf0005"; // synthetic, code 5
const EFSC651_PAYLOAD: &str = "32469a1706e9cf0088030201";
const ESF24_REV2_PAYLOAD: &str = "012600000151301ecb0bd8";
const ESF551_JP_PAYLOAD: &str = "01ccbbaa004dd0000c";
/// Synthetic ESF-551 frame with model code 1 (MAC D0:5C:00:AA:BB:CC), the
/// code reported by the unit this port was tested on.
const ESF551_CODE1_PAYLOAD: &str = "01ccbbaa005cd00001";

const SHARED_NAME: &str = "Etekcity Smart Fitness Scale";

fn md(id: u16, payload: &str) -> HashMap<u16, Vec<u8>> {
    HashMap::from([(id, h(payload))])
}

fn md_bytes(id: u16, payload: &[u8]) -> HashMap<u16, Vec<u8>> {
    HashMap::from([(id, payload.to_vec())])
}

fn none() -> HashMap<u16, Vec<u8>> {
    HashMap::new()
}

#[test]
fn manufacturer_id_constants() {
    assert_eq!(ETEKCITY_MANUFACTURER_ID, 1744);
    assert_eq!(QN_MANUFACTURER_ID, 65535);
}

#[test]
fn scale_model_values_are_stable() {
    assert_eq!(ScaleModel::Esf551.as_str(), "ESF-551");
    assert_eq!(ScaleModel::Esf24.as_str(), "ESF-24");
    assert_eq!(ScaleModel::Fit8s.as_str(), "FIT-8S");
    assert_eq!(ScaleModel::EfsA591s.as_str(), "EFS-A591S");
    assert_eq!(ScaleModel::EfsC651.as_str(), "EFS-C651");
    assert_eq!(ScaleModel::Esf17.as_str(), "ESF-17");
    assert_eq!(ScaleModel::Esf18.as_str(), "ESF-18");
}

#[test]
fn scale_model_from_str() {
    for model in ScaleModel::ALL {
        assert_eq!(model.as_str().parse::<ScaleModel>(), Ok(model));
    }
    assert_eq!("esf551".parse::<ScaleModel>(), Ok(ScaleModel::Esf551));
    assert_eq!("esf-551-jp".parse::<ScaleModel>(), Ok(ScaleModel::Esf551Jp));
    assert!("esf-999".parse::<ScaleModel>().is_err());
}

#[test]
fn parse_model_code_reads_be16_at_offset_7() {
    assert_eq!(parse_model_code(&h(ESF551_PAYLOAD)), Some(2));
    assert_eq!(parse_model_code(&h(FIT8S_PAYLOAD)), Some(49321));
    assert_eq!(parse_model_code(&h(PURIFIER_PAYLOAD)), Some(0xC623));
    assert_eq!(parse_model_code(&h(EFSA591S_PAYLOAD)), Some(5));
    assert_eq!(parse_model_code(&h(EFSC651_PAYLOAD)), Some(136));
}

#[test]
fn registry_covers_known_variants() {
    let mac = "AA:BB:CC:11:22:33";
    let rmac = reversed_mac(mac).unwrap();
    let expected: [(ScaleModel, u16, &[u16]); 6] = [
        (ScaleModel::Esf551, MFR, &[1, 2]),
        (ScaleModel::EfsA591s, MFR, &[3, 5, 127, 134]),
        (ScaleModel::Fit8s, MFR, &[49321]),
        (ScaleModel::Esf24, QN, &[294, 946]),
        (ScaleModel::Esf17, QN, &[211]),
        (ScaleModel::Esf18, QN, &[671]),
    ];
    for (model, id, codes) in expected {
        for &code in codes {
            let payload: Vec<u8> = if id == MFR {
                [&[0x01][..], &rmac, &code.to_be_bytes()].concat()
            } else {
                [&code.to_be_bytes()[..], &[0x01, 0x00, 0x06], &rmac].concat()
            };
            assert_eq!(
                detect_model(None, &md_bytes(id, &payload), Some(mac)),
                Some(model),
                "code {code}"
            );
        }
    }
}

#[test]
fn parse_model_code_rejects_short_payloads() {
    assert_eq!(parse_model_code(&[]), None);
    assert_eq!(parse_model_code(&h("0162291c004dd000")), None);
}

#[test]
fn detect_esf551_by_model_code() {
    assert_eq!(
        detect_model(Some(SHARED_NAME), &md(MFR, ESF551_PAYLOAD), None),
        Some(ScaleModel::Esf551)
    );
}

#[test]
fn detect_esf551_code_1() {
    assert_eq!(
        detect_model(
            Some(SHARED_NAME),
            &md(MFR, ESF551_CODE1_PAYLOAD),
            Some("D0:5C:00:AA:BB:CC")
        ),
        Some(ScaleModel::Esf551)
    );
}

#[test]
fn detect_efsa591s_by_code_despite_esf551_name() {
    assert_eq!(
        detect_model(Some(SHARED_NAME), &md(MFR, EFSA591S_PAYLOAD), None),
        Some(ScaleModel::EfsA591s)
    );
    assert_eq!(
        detect_model(None, &md(MFR, EFSA591S_PAYLOAD), None),
        Some(ScaleModel::EfsA591s)
    );
}

#[test]
fn detect_efsc651() {
    let data = md(MFR, EFSC651_PAYLOAD);
    assert_eq!(
        detect_model(Some(SHARED_NAME), &data, Some("CF:E9:06:17:9A:46")),
        Some(ScaleModel::EfsC651)
    );
    assert_eq!(
        detect_model(Some(SHARED_NAME), &data, None),
        Some(ScaleModel::EfsC651)
    );
    assert_eq!(
        detect_model(
            Some(SHARED_NAME),
            &data,
            Some("AF727D4C-932A-D465-3F2C-A6640868DE71")
        ),
        Some(ScaleModel::EfsC651)
    );
    assert_eq!(detect_model(None, &data, Some("AA:BB:CC:DD:EE:FF")), None);
    assert_eq!(
        detect_model(Some(SHARED_NAME), &data, Some("AA:BB:CC:DD:EE:FF")),
        None
    );
}

#[test]
fn detect_fit8s_by_model_code() {
    assert_eq!(
        detect_model(None, &md(MFR, FIT8S_PAYLOAD), None),
        Some(ScaleModel::Fit8s)
    );
}

#[test]
fn detect_esf24_family() {
    assert_eq!(
        detect_model(None, &md(QN, ESF24_PAYLOAD), Some("04:AC:44:0B:AA:07")),
        Some(ScaleModel::Esf24)
    );
    // The MAC echo is the trust anchor for the catch-all company ID.
    assert_eq!(
        detect_model(None, &md(QN, ESF24_PAYLOAD), Some("AA:BB:CC:DD:EE:FF")),
        None
    );
    assert_eq!(
        detect_model(
            Some("QN-Scale"),
            &md(QN, RENPHO_QN_PAYLOAD),
            Some("FF:03:00:67:AA:03")
        ),
        None
    );
    // Without manufacturer data the name says ESF-24.
    assert_eq!(
        detect_model(Some("QN-Scale1"), &none(), None),
        Some(ScaleModel::Esf24)
    );
    // ESF-17.
    let esf17 = md(QN, ESF17_PAYLOAD);
    assert_eq!(
        detect_model(Some("QN-Scale1"), &esf17, Some("FE:FE:FE:1C:0D:5B")),
        Some(ScaleModel::Esf17)
    );
    assert_eq!(
        detect_model(None, &esf17, Some("FE:FE:FE:1C:0D:5B")),
        Some(ScaleModel::Esf17)
    );
    assert_eq!(
        detect_model(Some("QN-Scale1"), &esf17, Some("AA:BB:CC:DD:EE:FF")),
        Some(ScaleModel::Esf24)
    );
    assert_eq!(detect_model(None, &esf17, Some("AA:BB:CC:DD:EE:FF")), None);
}

#[test]
fn rejects_non_scale_1744_device() {
    assert_eq!(
        detect_model(Some("Core200s"), &md(MFR, PURIFIER_PAYLOAD), None),
        None
    );
}

#[test]
fn address_prefix_fallbacks() {
    let truncated = md_bytes(MFR, &[0x01, 0x45]);
    assert_eq!(
        detect_model(None, &truncated, Some("CF:EA:01:28:86:45")),
        Some(ScaleModel::EfsA591s)
    );
    for (address, model) in [
        ("CF:EA:01:28:86:45", ScaleModel::EfsA591s),
        ("CF:E9:06:17:9A:46", ScaleModel::EfsC651),
        ("A9:89:5D:ED:A0:63", ScaleModel::Fit8s),
        ("D0:4D:00:1C:29:62", ScaleModel::Esf551),
    ] {
        assert_eq!(
            detect_model(Some(SHARED_NAME), &truncated, Some(address)),
            Some(model),
            "{address}"
        );
    }
    // A known OUI without the required manufacturer ID does not match.
    assert_eq!(detect_model(None, &none(), Some("CF:EA:01:28:86:45")), None);
}

#[test]
fn shared_name_resolves_by_generation() {
    let gen2 = md_bytes(MFR, &[0x32, 0x45]);
    let gen1 = md_bytes(MFR, &[0x01, 0x45]);
    assert_eq!(
        detect_model(Some(SHARED_NAME), &gen2, Some("AA:BB:CC:DD:EE:FF")),
        Some(ScaleModel::EfsC651)
    );
    assert_eq!(
        detect_model(Some(SHARED_NAME), &gen1, Some("AA:BB:CC:DD:EE:FF")),
        None
    );
    assert_eq!(
        detect_model(
            Some(SHARED_NAME),
            &gen2,
            Some("AF727D4C-932A-D465-3F2C-A6640868DE71")
        ),
        Some(ScaleModel::EfsC651)
    );
    assert_eq!(detect_model(Some(SHARED_NAME), &md_bytes(MFR, &[]), None), None);
}

#[test]
fn unknown_device_returns_none() {
    let mut payload = vec![0x02, 0x15];
    payload.extend([0u8; 20]);
    assert_eq!(
        detect_model(Some("SomeHeadphones"), &md_bytes(76, &payload), None),
        None
    );
    assert_eq!(detect_model(None, &none(), None), None);
}

#[test]
fn qn_frame_dynamic_bytes_ignored() {
    for payload in ["012601010107aa0b44ac04", "012601000207aa0b44ac04"] {
        assert_eq!(
            detect_model(None, &md(QN, payload), Some("04:AC:44:0B:AA:07")),
            Some(ScaleModel::Esf24)
        );
    }
}

#[test]
fn is_etekcity_frame_cases() {
    assert!(is_etekcity_frame(&h(ESF551_PAYLOAD), Some("D0:4D:00:1C:29:62")));
    assert!(is_etekcity_frame(&h(PURIFIER_PAYLOAD), Some("40:91:51:E5:31:8E")));
    assert!(is_etekcity_frame(&h(EFSC651_PAYLOAD), Some("CF:E9:06:17:9A:46")));
    assert!(is_etekcity_frame(&h("01be213329e74800b1"), None));
    assert!(!is_etekcity_frame(&h(ESF551_PAYLOAD), Some("AA:BB:CC:DD:EE:FF")));
    assert!(!is_etekcity_frame(&h(EFSC651_PAYLOAD), Some("AA:BB:CC:DD:EE:FF")));
    assert!(!is_etekcity_frame(
        &h(RENPHO_QN_PAYLOAD),
        Some("FF:03:00:67:AA:03")
    ));
    assert!(!is_etekcity_frame(&[0x01, 0x62], None));
    let mut bad_gen = h(ESF551_PAYLOAD);
    bad_gen[0] = 0x03;
    assert!(!is_etekcity_frame(&bad_gen, Some("D0:4D:00:1C:29:62")));
}

#[test]
fn efsc651_header_flag_variants_accepted() {
    for header in [0x32u8, 0xB2, 0x12, 0x22, 0x02] {
        let mut payload = h(EFSC651_PAYLOAD);
        payload[0] = header;
        assert_eq!(
            detect_model(None, &md_bytes(MFR, &payload), Some("CF:E9:06:17:9A:46")),
            Some(ScaleModel::EfsC651),
            "{header:#x}"
        );
    }
}

#[test]
fn etekcity_registry_requires_frame_shape() {
    let mut bad_header = h(ESF551_PAYLOAD);
    bad_header[0] = 0x03;
    assert_eq!(detect_model(None, &md_bytes(MFR, &bad_header), None), None);
    assert_eq!(
        detect_model(None, &md(MFR, ESF551_PAYLOAD), Some("AA:BB:CC:DD:EE:FF")),
        None
    );
    assert_eq!(
        detect_model(None, &md(MFR, ESF551_PAYLOAD), Some("D0:4D:00:1C:29:62")),
        Some(ScaleModel::Esf551)
    );
}

#[test]
fn qn_frame_without_address_accepts_registered_code() {
    assert_eq!(
        detect_model(None, &md(QN, ESF24_PAYLOAD), None),
        Some(ScaleModel::Esf24)
    );
    assert_eq!(detect_model(None, &md(QN, RENPHO_QN_PAYLOAD), None), None);
}

#[test]
fn name_matching_is_case_insensitive() {
    assert_eq!(
        detect_model(Some("qn-scale1"), &none(), None),
        Some(ScaleModel::Esf24)
    );
    assert_eq!(
        detect_model(
            Some("ETEKCITY SMART FITNESS SCALE"),
            &md_bytes(MFR, &[0x32, 0x62]),
            None
        ),
        Some(ScaleModel::EfsC651)
    );
}

#[test]
fn every_model_has_capabilities() {
    for model in ScaleModel::ALL {
        assert_eq!(
            CAPABILITIES.iter().filter(|(m, _)| *m == model).count(),
            1,
            "{model}"
        );
    }
}

#[test]
fn capability_flags() {
    for model in [
        ScaleModel::Esf24,
        ScaleModel::Esf17,
        ScaleModel::Esf18,
        ScaleModel::Esf551,
        ScaleModel::Fit8s,
        ScaleModel::EfsA591s,
        ScaleModel::EfsC651,
    ] {
        assert!(model.capabilities().has_impedance, "{model}");
    }
    assert!(ScaleModel::Esf17.capabilities().display_unit_settable);
    assert!(ScaleModel::Esf18.capabilities().display_unit_settable);
    let hr: Vec<_> = ScaleModel::ALL
        .into_iter()
        .filter(|m| m.capabilities().has_heart_rate)
        .collect();
    assert_eq!(hr, vec![ScaleModel::EfsA591s]);
    assert!(!ScaleModel::Fit8s.capabilities().display_unit_settable);
    let jp = ScaleModel::Esf551Jp.capabilities();
    assert!(jp.has_impedance && !jp.has_heart_rate && !jp.display_unit_settable);
}

#[test]
fn detect_esf24_second_revision_real_advertisement() {
    assert_eq!(
        detect_model(
            Some("QN-Scale"),
            &md(QN, ESF24_REV2_PAYLOAD),
            Some("D8:0B:CB:1E:30:51")
        ),
        Some(ScaleModel::Esf24)
    );
}

#[test]
fn is_qn_frame_requires_validated_mac_echo() {
    assert!(is_qn_frame(&h(ESF24_REV2_PAYLOAD), Some("D8:0B:CB:1E:30:51")));
    assert!(is_qn_frame(&h(RENPHO_QN_PAYLOAD), Some("FF:03:00:67:AA:03")));
    assert!(!is_qn_frame(&h(ESF24_REV2_PAYLOAD), Some("AA:BB:CC:DD:EE:FF")));
    assert!(!is_qn_frame(&h(ESF24_REV2_PAYLOAD), None));
    assert!(!is_qn_frame(
        &h(ESF24_REV2_PAYLOAD),
        Some("1A2B3C4D-0000-0000-0000-000000000000")
    ));
    assert!(!is_qn_frame(
        &h(ESF24_REV2_PAYLOAD)[..8],
        Some("D8:0B:CB:1E:30:51")
    ));
}

#[test]
fn detect_esf551_jp_by_model_code() {
    assert_eq!(
        detect_model(Some(SHARED_NAME), &md(MFR, ESF551_JP_PAYLOAD), None),
        Some(ScaleModel::Esf551Jp)
    );
}

/// The "please report this identifier" bookkeeping. One test, run in order,
/// because the reported set is process-wide.
#[test]
fn unregistered_identifier_reporting() {
    // Generation-1 frame, unregistered identifier 4, shared name: not
    // classifiable, but reported.
    clear_reported();
    assert_eq!(
        detect_model(Some(SHARED_NAME), &md(MFR, "0162291c004dd00004"), None),
        None
    );
    assert!(was_reported(MFR, 4));

    // A generation-2 sibling resolves to the EFS-C651 and is reported.
    clear_reported();
    assert_eq!(
        detect_model(
            Some(SHARED_NAME),
            &md(MFR, "32332211ccbbaa0089"),
            Some("AA:BB:CC:11:22:33")
        ),
        Some(ScaleModel::EfsC651)
    );
    assert!(was_reported(MFR, 137));

    // An identifier read off a frame whose MAC echo fails is not reported.
    clear_reported();
    assert_eq!(
        detect_model(
            Some(SHARED_NAME),
            &md(MFR, "0162291c004dd00063"),
            Some("AA:BB:CC:DD:EE:FF")
        ),
        None
    );
    assert!(!was_reported(MFR, 99));

    // An unregistered QN code identified by the OUI fallback is reported.
    clear_reported();
    assert_eq!(
        detect_model(None, &md(QN, "022602000065b30b44ac04"), Some("04:AC:44:0B:B3:65")),
        Some(ScaleModel::Esf24)
    );
    assert!(was_reported(QN, 550));

    // An unregistered QN code with a valid MAC echo is reported even though
    // nothing classifies it ...
    clear_reported();
    assert_eq!(
        detect_model(
            Some("QN-Scale"),
            &md(QN, RENPHO_QN_PAYLOAD),
            Some("FF:03:00:67:AA:03")
        ),
        None
    );
    assert!(was_reported(QN, 2537));

    // ... but not without one.
    clear_reported();
    assert_eq!(detect_model(None, &md(QN, RENPHO_QN_PAYLOAD), None), None);
    assert!(!was_reported(QN, 2537));

    // A registered code is never reported.
    clear_reported();
    detect_model(Some(SHARED_NAME), &md(MFR, ESF551_JP_PAYLOAD), None);
    assert!(!was_reported(MFR, 12));
}
