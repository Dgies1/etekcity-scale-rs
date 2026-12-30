//! Session-handler behavior, covering what upstream's test_scales.py checks
//! through mocked Bluetooth clients.

use etekcity_scale::handler::*;
use etekcity_scale::protocol::{a5, esf24};
use etekcity_scale::{Measurements, WeightUnit};

fn h(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

fn emits(actions: &[Action]) -> Vec<&Reading> {
    actions
        .iter()
        .filter_map(|a| if let Action::Emit(r) = a { Some(r) } else { None })
        .collect()
}

fn writes(actions: &[Action]) -> Vec<&Vec<u8>> {
    actions
        .iter()
        .filter_map(|a| if let Action::Write(w) = a { Some(w) } else { None })
        .collect()
}

// ---- ESF-551 ----------------------------------------------------------------

const ESF551_LIVE: &str = "a502cc10004d0161a1000c1b0100003d2d3267000100";
const ESF551_FINAL: &str = "a502cd1000490161a1000c1b0100003f2d3267010100";
/// The same final reading with a fresh sequence byte and checksum.
const ESF551_FINAL_REPEAT: &str = "a502ce1000480161a1000c1b0100003f2d3267010100";

#[test]
fn esf551_emits_final_once_and_ignores_live() {
    let mut handler = Esf551Handler::new(None, false);
    assert!(handler.start("AA:BB:CC:DD:EE:FF").unwrap().is_empty());
    assert!(handler.on_notification(&h(ESF551_LIVE)).is_empty());
    let actions = handler.on_notification(&h(ESF551_FINAL));
    assert_eq!(
        emits(&actions),
        vec![&Reading {
            display_unit: Some(WeightUnit::Kg),
            measurements: Measurements::weight(72.46)
        }]
    );
    // The repeat of the same final is dropped.
    assert!(handler.on_notification(&h(ESF551_FINAL_REPEAT)).is_empty());
    // A live frame starts a new weigh-in: the same reading counts again.
    handler.on_notification(&h(ESF551_LIVE));
    assert_eq!(emits(&handler.on_notification(&h(ESF551_FINAL_REPEAT))).len(), 1);
}

#[test]
fn esf551_new_session_resets_dedupe() {
    let mut handler = Esf551Handler::new(None, false);
    handler.start("x").unwrap();
    assert_eq!(emits(&handler.on_notification(&h(ESF551_FINAL))).len(), 1);
    handler.start("x").unwrap();
    assert_eq!(emits(&handler.on_notification(&h(ESF551_FINAL))).len(), 1);
}

#[test]
fn esf551_adopts_scale_unit_when_none_configured() {
    let mut handler = Esf551Handler::new(None, false);
    handler.start("x").unwrap();
    handler.on_notification(&h(ESF551_FINAL));
    assert_eq!(handler.display_unit(), Some(WeightUnit::Kg));
    assert!(handler.start("x").unwrap().is_empty(), "no unit command needed");
}

#[test]
fn esf551_sends_unit_change_on_connect_until_scale_agrees() {
    let mut handler = Esf551Handler::new(Some(WeightUnit::Lb), false);
    let actions = handler.start("x").unwrap();
    assert_eq!(writes(&actions), vec![&h("a5220305002a0163a10001")]);
    // Sent once per request.
    assert!(handler.start("x").unwrap().is_empty());
    // The scale still shows kg: ask again on the next connection.
    handler.on_notification(&h(ESF551_FINAL));
    assert_eq!(writes(&handler.start("x").unwrap()).len(), 1);
}

#[test]
fn esf551_japan_never_sends_unit_change() {
    let mut handler = Esf551Handler::new(Some(WeightUnit::Lb), true);
    assert!(handler.start("x").unwrap().is_empty());
    assert_eq!(handler.display_unit(), None);
    handler.on_notification(&h(ESF551_FINAL));
    assert!(handler.start("x").unwrap().is_empty());
}

// ---- ESF-24 -----------------------------------------------------------------

#[test]
fn esf24_full_conversation() {
    let mut handler = Esf24Handler::new(Some(WeightUnit::Kg), true);
    assert!(handler.start("x").unwrap().is_empty());

    // Unit request (from a 0xff unit): answered once, echoing its vendor byte.
    let unit_request = h("1210ff7720760003ff040505000a054d");
    assert_eq!(
        writes(&handler.on_notification(&unit_request)),
        vec![&h("1309ff01102837008b")]
    );
    assert_eq!(handler.vendor_byte(), 0xFF);
    assert!(handler.on_notification(&unit_request).is_empty());

    // Measurement-init request: answered with set-time, once.
    let init = h("140bff000001000000001f");
    let actions = handler.on_notification(&init);
    assert_eq!(writes(&actions).len(), 1);
    assert_eq!(writes(&actions)[0][0..3], [0x20, 0x08, 0xff]);
    assert!(handler.on_notification(&init).is_empty());

    // Set-time ack: query the store (clear_stored_measurements is on), once.
    assert_eq!(
        writes(&handler.on_notification(&h("2104ff0125"))),
        vec![&h("2204ff25")]
    );
    assert!(handler.on_notification(&h("2104ff0125")).is_empty());

    // Stored records are consumed silently.
    assert!(
        handler
            .on_notification(&h("2313ff04015dcdb6311cd901fc01f00000002e"))
            .is_empty()
    );

    // Final frame: end-measurement plus the reading.
    let final_ = h("100bff14f00101fb01f30f");
    let actions = handler.on_notification(&final_);
    assert_eq!(
        writes(&actions),
        vec![&esf24::build_end_measurement_command(0xFF)]
    );
    assert_eq!(
        emits(&actions),
        vec![&Reading {
            display_unit: Some(WeightUnit::Kg),
            measurements: Measurements {
                weight_kg: 53.60,
                impedance: Some(507),
                impedance_500khz: Some(499),
                heart_rate: None
            },
        }]
    );
    // Repeats of the final are dropped until a settling frame starts a new weigh-in.
    assert!(handler.on_notification(&final_).is_empty());
    assert!(handler.on_notification(&h("100bff14f00001fb01f30f")).is_empty());
    assert_eq!(emits(&handler.on_notification(&final_)).len(), 1);
}

#[test]
fn esf24_store_left_alone_by_default() {
    let mut handler = Esf24Handler::new(None, false);
    handler.start("x").unwrap();
    assert_eq!(handler.display_unit(), Some(WeightUnit::Kg));
    assert!(handler.on_notification(&h("210515013c")).is_empty());
}

#[test]
fn esf24_new_session_resets_vendor_byte() {
    let mut handler = Esf24Handler::new(None, false);
    handler.start("x").unwrap();
    handler.on_notification(&h("1210ff7720760003ff040505000a054d"));
    assert_eq!(handler.vendor_byte(), 0xFF);
    handler.start("x").unwrap();
    assert_eq!(handler.vendor_byte(), esf24::DEFAULT_VENDOR_BYTE);
}

// ---- A5 (EFS-A591S / EFS-C651) -----------------------------------------------

const MAC: &str = "CF:EA:01:28:86:45";
const KE_RESP: &str = "a513140f001f0101420000000645862801eacfbe50";
const KEY: &str = "ef10cd7eeb72a06dc93c5b51da301e11";
const IV: &str = "09470abfaefc72cb9b5ab1ae0b865218";

fn key_iv() -> ([u8; 16], [u8; 16]) {
    (h(KEY).try_into().unwrap(), h(IV).try_into().unwrap())
}

/// Encrypt a result plaintext the way the scale does.
fn encrypted_result(opcode: u16, plaintext: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
    let (key, iv) = key_iv();
    let mut buf = plaintext.to_vec();
    buf.resize(plaintext.len() + 16, 0);
    let ct = cbc::Encryptor::<aes::Aes128>::new((&key).into(), (&iv).into())
        .encrypt_padded::<Pkcs7>(&mut buf, plaintext.len())
        .unwrap()
        .to_vec();
    a5::build_frame(0x30, opcode, &ct, a5::CHANNEL_AES)
}

fn established(variant: A5Variant, unit: Option<WeightUnit>) -> (A5Handler, Vec<Action>) {
    let mut handler = A5Handler::new(variant, unit);
    let start = handler
        .start_with_dh(MAC, a5::DhParams::new(41983, 31, 16))
        .unwrap();
    assert_eq!(writes(&start).len(), 1);
    let parsed = a5::parse_frame(writes(&start)[0]).unwrap();
    assert_eq!(parsed.opcode, a5::OPCODE_KEY_EXCHANGE);
    let (_, iv) = key_iv();
    let actions = handler.on_key_exchange(&h(KE_RESP), iv);
    (handler, actions)
}

#[test]
fn a5_handshake_reproduces_captured_session() {
    let (_, actions) = established(A5Variant::EfsA591s, None);
    // The verify frame matches the captured one except for the sequence byte
    // and checksum.
    let w = writes(&actions);
    assert_eq!(w.len(), 1);
    let verify = a5::parse_frame(w[0]).unwrap();
    let captured = a5::parse_frame(&h(
        "a523152500860102420001f146fa4ff79667f73e080119110e0cddbfe3655b8794cb46664b14c9d9c73969",
    ))
    .unwrap();
    assert_eq!(
        (verify.opcode, verify.channel, &verify.payload),
        (captured.opcode, captured.channel, &captured.payload)
    );
}

#[test]
fn a5_sends_unit_after_verify_when_configured() {
    let (_, actions) = established(A5Variant::EfsA591s, Some(WeightUnit::Lb));
    let w = writes(&actions);
    assert_eq!(w.len(), 2);
    assert_eq!(a5::parse_frame(w[0]).unwrap().opcode, a5::OPCODE_KEY_VERIFY);
    assert_eq!(a5::parse_frame(w[1]).unwrap().opcode, a5::OPCODE_SET_UNIT);
}

#[test]
fn a591s_emits_encrypted_result_with_heart_rate() {
    let (mut handler, _) = established(A5Variant::EfsA591s, None);
    let pt = h("32323239313131325f5f5f5f5f5f5f5f5f5f5f5f000092b201a801000080592f6a0101015803");
    let frame = encrypted_result(a5::OPCODE_RESULT, &pt);
    // Delivered in 20-byte notification fragments.
    let actions: Vec<_> = frame
        .chunks(20)
        .flat_map(|c| handler.on_notification(c))
        .collect();
    assert_eq!(
        emits(&actions),
        vec![&Reading {
            display_unit: Some(WeightUnit::Lb),
            measurements: Measurements {
                weight_kg: 111.25,
                impedance: Some(424),
                impedance_500khz: None,
                heart_rate: Some(88)
            },
        }]
    );
}

#[test]
fn a591s_ignores_live_stream_and_handles_plaintext_result() {
    let mut handler = A5Handler::new(A5Variant::EfsA591s, None);
    handler
        .start_with_dh(MAC, a5::DhParams::new(41983, 31, 16))
        .unwrap();
    assert!(
        handler
            .on_notification(&h("a5020712003401214100981502000042d6756a0001010000"))
            .is_empty()
    );
    let actions = handler.on_notification(&h(
        "a5020e2700a8013c4100373939323836315f5f5f5f5f5f5f5f5f5f5f5f5f0000981502000049d6756a01010100",
    ));
    assert_eq!(
        emits(&actions),
        vec![&Reading {
            display_unit: Some(WeightUnit::Lb),
            measurements: Measurements::weight(136.6)
        }]
    );
}

#[test]
fn a5_result_before_handshake_is_ignored() {
    let mut handler = A5Handler::new(A5Variant::EfsA591s, None);
    handler
        .start_with_dh(MAC, a5::DhParams::new(41983, 31, 16))
        .unwrap();
    let pt = h("32323239313131325f5f5f5f5f5f5f5f5f5f5f5f000092b201a801000080592f6a0101015803");
    assert!(
        handler
            .on_notification(&encrypted_result(a5::OPCODE_RESULT, &pt))
            .is_empty()
    );
}

#[test]
fn c651_emits_decoded_impedance_and_no_heart_rate() {
    let (mut handler, _) = established(A5Variant::EfsC651, None);
    let pt = h("32323635303933365f5f5f5f5f5f5f5f5f5f5f5f00006e2201ad3687002ed8726a0102000002");
    let actions = handler.on_notification(&encrypted_result(a5::OPCODE_RESULT_C651, &pt));
    assert_eq!(
        emits(&actions),
        vec![&Reading {
            display_unit: Some(WeightUnit::Kg),
            measurements: Measurements {
                weight_kg: 74.35,
                impedance: Some(488),
                ..Measurements::default()
            },
        }]
    );
    // The C651 does not take the plaintext path.
    assert!(
        handler
            .on_notification(&h(
                "a5020e2700a8013c4100373939323836315f5f5f5f5f5f5f5f5f5f5f5f5f0000981502000049d6756a01010100"
            ))
            .is_empty()
    );
}

#[test]
fn a5_requires_a_mac_address() {
    let mut handler = A5Handler::new(A5Variant::EfsC651, None);
    assert!(handler.start("AF727D4C-932A-D465-3F2C-A6640868DE71").is_err());
}

// ---- FIT-8S -----------------------------------------------------------------

#[test]
fn fit8s_reads_advertisements() {
    let mut handler = Fit8sHandler::new("A9:89:5D:ED:A0:63");
    assert_eq!(
        handler.on_manufacturer_data(&h("0163a0ed5d89a9c0a9017c3c0119020100020300")),
        Some(Reading {
            display_unit: Some(WeightUnit::Kg),
            measurements: Measurements {
                weight_kg: 81.02,
                impedance: Some(537),
                ..Measurements::default()
            },
        })
    );
    let mut other = Fit8sHandler::new("AA:BB:CC:DD:EE:FF");
    assert_eq!(
        other.on_manufacturer_data(&h("0163a0ed5d89a9c0a9017c3c0119020100020300")),
        None
    );
}
