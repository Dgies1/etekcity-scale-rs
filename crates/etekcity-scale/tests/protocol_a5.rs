//! Ported from upstream tests/unit/test_efsa591s_protocol.py.
//!
//! Validated against frames captured from a live EFS-A591S session:
//!
//! ```text
//! MAC      = CF:EA:01:28:86:45
//! KE req   d=41983 e=31 f=9840 -> g=16
//! KE resp  h=20670
//! shared   = 20670^16 mod 41983 = 25182
//! key      = ef10cd7eeb72a06dc93c5b51da301e11
//! iv       = 09470abfaefc72cb9b5ab1ae0b865218 (from the VERIFY frame)
//! ```

use etekcity_scale::protocol::a5 as p;

fn h(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

fn arr16(s: &str) -> [u8; 16] {
    h(s).try_into().unwrap()
}

const MAC: &str = "CF:EA:01:28:86:45";
const REV_MAC: [u8; 6] = [0x45, 0x86, 0x28, 0x01, 0xea, 0xcf];
const KE_REQ: &str = "a52314160088010142000055592f6af00645862801eacfffa31f7026";
const KE_RESP: &str = "a513140f001f0101420000000645862801eacfbe50";
const VERIFY: &str = "a523152500860102420001f146fa4ff79667f73e080119110e0cddbfe3655b8794cb46664b14c9d9c73969";
const MEAS: &str = "a5033825008a012144000150242bf17c291c80514cf20804c2b26a627dfa6324a2c9dd53c449d800add65c";
const KEY: &str = "ef10cd7eeb72a06dc93c5b51da301e11";
const IV: &str = "09470abfaefc72cb9b5ab1ae0b865218";
const SHARED: u32 = 25182;

// ---- framing ----------------------------------------------------------------

#[test]
fn checksum_total_is_ff() {
    for frame in [KE_REQ, KE_RESP, VERIFY, MEAS] {
        let sum = h(frame).iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert_eq!(sum, 0xFF, "{frame}");
    }
}

#[test]
fn build_frame_matches_checksum() {
    let req = h(KE_REQ);
    let frame = p::build_frame(0x14, p::OPCODE_KEY_EXCHANGE, &req[11..], p::CHANNEL_PLAINTEXT);
    assert_eq!(frame, req);
}

#[test]
fn parse_frame() {
    let req = h(KE_REQ);
    let f = p::parse_frame(&req).unwrap();
    assert_eq!(f.opcode, p::OPCODE_KEY_EXCHANGE);
    assert_eq!(f.seq, 0x14);
    assert_eq!(f.channel, p::CHANNEL_PLAINTEXT);
    assert_eq!(f.payload, req[11..]);
}

#[test]
fn parse_frame_rejects_bad() {
    assert!(p::parse_frame(&[0, 1, 2]).is_none());
    let req = h(KE_REQ);
    assert!(p::parse_frame(&req[..req.len() - 1]).is_none());
}

#[test]
fn reassembler() {
    let meas = h(MEAS);
    let mut r = p::FrameReassembler::new();
    let frames: Vec<_> = meas.chunks(20).flat_map(|chunk| r.feed(chunk)).collect();
    assert_eq!(frames, vec![meas]);
}

// ---- MAC and Diffie-Hellman --------------------------------------------------

#[test]
fn reversed_mac() {
    assert_eq!(p::reversed_mac_bytes(MAC).unwrap(), REV_MAC);
}

#[test]
fn dh_public_value() {
    assert_eq!(p::DhParams::new(41983, 31, 16).f, 9840);
}

#[test]
fn compute_shared() {
    assert_eq!(p::compute_shared(20670, 16, 41983), SHARED);
}

#[test]
fn derive_key_matches_capture() {
    assert_eq!(p::derive_key(SHARED, MAC).unwrap(), arr16(KEY));
}

#[test]
fn generate_dh_is_valid() {
    for _ in 0..50 {
        let dh = p::generate_dh();
        assert!((p::DH_MOD_RANGE.0..=p::DH_MOD_RANGE.1).contains(&dh.d));
        assert!((p::DH_BASE_RANGE.0..=p::DH_BASE_RANGE.1).contains(&dh.e));
        assert!((p::DH_EXP_RANGE.0..=p::DH_EXP_RANGE.1).contains(&dh.g));
        assert_eq!(dh, p::DhParams::new(dh.d, dh.e, dh.g));
    }
}

// ---- key exchange -------------------------------------------------------------

#[test]
fn parse_ke_response() {
    assert_eq!(p::parse_key_exchange_response(&h(KE_RESP)), Some(20670));
}

#[test]
fn build_ke_request_roundtrip() {
    let dh = p::DhParams {
        d: 41983,
        e: 31,
        g: 16,
        f: 9840,
    };
    let frame = p::build_key_exchange(0x14, MAC, &dh).unwrap();
    let parsed = p::parse_frame(&frame).unwrap();
    assert_eq!(parsed.opcode, p::OPCODE_KEY_EXCHANGE);
    let pl = &parsed.payload;
    assert_eq!(pl[5], 6);
    assert_eq!(pl[6..12], REV_MAC);
    assert_eq!(u16::from_le_bytes([pl[12], pl[13]]), 41983);
    assert_eq!(pl[14], 31);
    assert_eq!(u16::from_le_bytes([pl[15], pl[16]]), 9840);
}

#[test]
fn build_ke_request_matches_capture_exactly() {
    // The captured request, rebuilt from its own timestamp and timezone byte.
    let req = h(KE_REQ);
    let parsed = p::parse_frame(&req).unwrap();
    let ts = u32::from_le_bytes(parsed.payload[0..4].try_into().unwrap());
    let tz = parsed.payload[4] as i8 as i32; // half-hours
    let dh = p::DhParams::new(41983, 31, 16);
    let frame = p::build_key_exchange_at(0x14, MAC, &dh, ts, tz * 1800).unwrap();
    assert_eq!(frame, req);
}

// ---- verify and decrypt -------------------------------------------------------

#[test]
fn verify_frame_yields_iv() {
    let parsed = p::parse_frame(&h(VERIFY)).unwrap();
    let pt = p::decrypt_frame_payload(&arr16(KEY), &[0; 16], &parsed);
    assert_eq!(pt[1..7], REV_MAC);
    assert_eq!(pt[7], 16);
    assert_eq!(pt[8..24], arr16(IV));
}

#[test]
fn build_verify_roundtrip() {
    let frame = p::build_key_verify(0x15, MAC, &arr16(IV), &arr16(KEY)).unwrap();
    let parsed = p::parse_frame(&frame).unwrap();
    assert_eq!(parsed.opcode, p::OPCODE_KEY_VERIFY);
    assert_eq!(parsed.channel, p::CHANNEL_AES);
    let pt = p::decrypt_frame_payload(&arr16(KEY), &[0; 16], &parsed);
    assert_eq!(pt[1..7], REV_MAC);
    assert_eq!(pt[8..24], arr16(IV));
}

#[test]
fn build_verify_matches_capture_exactly() {
    assert_eq!(
        p::build_key_verify(0x15, MAC, &arr16(IV), &arr16(KEY)).unwrap(),
        h(VERIFY)
    );
}

#[test]
fn decrypt_measurement() {
    let parsed = p::parse_frame(&h(MEAS)).unwrap();
    let pt = p::decrypt_frame_payload(&arr16(KEY), &arr16(IV), &parsed);
    let m = p::parse_measurement(&pt).unwrap();
    assert_eq!(m.weight_kg, 11.2);
    assert_eq!(m.impedance, None);
    assert!(!m.final_);
}

// ---- encrypted result frame ---------------------------------------------------

const RESULT_PT: &str = "32323239313131325f5f5f5f5f5f5f5f5f5f5f5f000092b201a801000080592f6a0101015803";

#[test]
fn parse_result() {
    let m = p::parse_result(&h(RESULT_PT)).unwrap();
    assert_eq!(m.weight_kg, 111.25);
    assert_eq!(m.impedance, Some(424));
    assert!(m.final_);
    assert_eq!(m.heart_rate, Some(88));
    assert_eq!(m.display_unit, Some(1));
}

#[test]
fn parse_result_display_unit_mapping() {
    for (raw, expected) in [(0u8, Some(0u8)), (1, Some(1)), (2, Some(2)), (7, None)] {
        let mut pt = h(RESULT_PT);
        pt[35] = raw;
        assert_eq!(p::parse_result(&pt).unwrap().display_unit, expected, "raw {raw}");
    }
}

#[test]
fn parse_result_heart_rate_zero_is_none() {
    let mut pt = h(RESULT_PT);
    pt[36] = 0;
    assert_eq!(p::parse_result(&pt).unwrap().heart_rate, None);
}

// ---- plaintext opcodes ----------------------------------------------------------
//
// From an Etekcity_Apex session where the scale never answered the key
// exchange and streamed unencrypted 0x4121 / 0x413C frames.

const PLAIN_LIVE: &str = "a5020712003401214100981502000042d6756a0001010000";
const PLAIN_RESULT: &str =
    "a5020e2700a8013c4100373939323836315f5f5f5f5f5f5f5f5f5f5f5f5f0000981502000049d6756a01010100";
const PLAIN_LIVE_ZERO: &str = "a502101200bc0121410000000000005ad6756a0000000008";

#[test]
fn plain_live_opcode_and_weight() {
    let parsed = p::parse_frame(&h(PLAIN_LIVE)).unwrap();
    assert_eq!(parsed.opcode, p::OPCODE_MEASUREMENT_PLAIN);
    let m = p::parse_measurement(&p::plain_payload(&parsed)).unwrap();
    assert_eq!(m.weight_kg, 136.6);
    assert!(!m.final_);
    assert_eq!(m.impedance, None);
}

#[test]
fn plain_result_opcode_and_weight() {
    let parsed = p::parse_frame(&h(PLAIN_RESULT)).unwrap();
    assert_eq!(parsed.opcode, p::OPCODE_RESULT_PLAIN);
    let pt = p::plain_payload(&parsed);
    let m = p::parse_result_plain(&pt).unwrap();
    assert_eq!(m.weight_kg, 136.6);
    assert!(m.final_);
    assert_eq!(m.impedance, None);
    assert_eq!(&pt[0..7], b"7992861");
    assert_eq!(m.display_unit, Some(1));
    assert_eq!(m.heart_rate, None);
}

#[test]
fn plaintext_result_layout_differs_from_encrypted() {
    let pt = p::plain_payload(&p::parse_frame(&h(PLAIN_RESULT)).unwrap());
    let plain = p::parse_result_plain(&pt).unwrap();
    let encrypted_layout = p::parse_result(&pt).unwrap();
    assert_eq!(plain.weight_kg, encrypted_layout.weight_kg);
    assert_eq!(plain.display_unit, Some(1));
    assert_eq!(encrypted_layout.display_unit, None);
}

#[test]
fn barefoot_result_impedance_and_heart_rate() {
    let cases = [
        (
            "373939323836315f5f5f5f5f5f5f5f5f5f5f5f5f0000021502ef00d4107b6a01010162",
            136.45,
            239,
            98,
        ),
        (
            "373939323836315f5f5f5f5f5f5f5f5f5f5f5f5f0000541802ee00be117b6a0101013a",
            137.3,
            238,
            58,
        ),
    ];
    for (pt, weight, impedance, heart_rate) in cases {
        let m = p::parse_result_plain(&h(pt)).unwrap();
        assert!(m.final_);
        assert_eq!(m.weight_kg, weight);
        assert_eq!(m.impedance, Some(impedance));
        assert_eq!(m.heart_rate, Some(heart_rate));
        assert_eq!(m.display_unit, Some(1));
    }
}

#[test]
fn plain_live_zero_weight_is_parseable() {
    let parsed = p::parse_frame(&h(PLAIN_LIVE_ZERO)).unwrap();
    assert_eq!(parsed.opcode, p::OPCODE_MEASUREMENT_PLAIN);
    assert_eq!(
        p::parse_measurement(&p::plain_payload(&parsed))
            .unwrap()
            .weight_kg,
        0.0
    );
}

#[test]
fn plain_payload_reassembles_channel_byte() {
    let parsed = p::parse_frame(&h(PLAIN_LIVE)).unwrap();
    assert_eq!(parsed.channel, 0x98);
    let pt = p::plain_payload(&parsed);
    assert_eq!(pt[0], 0x98);
    assert_eq!(pt[1..3], [0x15, 0x02]);
}

// ---- set unit ---------------------------------------------------------------------
//
// Captured from the app: session key/iv and the exact ciphertext of each
// unit's 0xA163 write.

const UNIT_KEY: &str = "c7780d30ff1e531cd89258386b4b9b0b";
const UNIT_IV: &str = "bdbd7f418b52652c4fc29552736b1051";

#[test]
fn build_set_unit_ciphertext_matches_app() {
    let cases = [
        (0u8, "7b31dfe6f1db7baf68402299cbd934c0"),
        (1, "2f8010a5274df10d308c1544cda350c5"),
        (2, "6e06d4ad2e18dda2c0791628258cec91"),
    ];
    for (unit, ct) in cases {
        let frame = p::build_set_unit(0x03, unit, &arr16(UNIT_KEY), &arr16(UNIT_IV)).unwrap();
        let parsed = p::parse_frame(&frame).unwrap();
        assert_eq!(parsed.opcode, p::OPCODE_SET_UNIT);
        assert_eq!(parsed.channel, p::CHANNEL_AES);
        assert_eq!(hex::encode(&parsed.payload), ct);
    }
}

#[test]
fn build_set_unit_full_frame_matches_capture() {
    let frame = p::build_set_unit(0x03, 1, &arr16(UNIT_KEY), &arr16(UNIT_IV)).unwrap();
    assert_eq!(
        hex::encode(frame),
        "a523031500a90163a100012f8010a5274df10d308c1544cda350c5"
    );
}

#[test]
fn build_set_unit_rejects_invalid_unit() {
    assert_eq!(
        p::build_set_unit(0x03, 5, &arr16(UNIT_KEY), &arr16(UNIT_IV)),
        Err(p::Error::InvalidUnit(5))
    );
}
