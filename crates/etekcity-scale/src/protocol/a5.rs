//! The "A5" encrypted transport of the EFS-A591S (Apex HR) and EFS-C651.
//!
//! The scale uses an RPC framing over GATT FFF1 (notify) / FFF2 (write).
//! Measurement data is AES-128-CBC encrypted with a key established by a
//! small-number Diffie-Hellman handshake:
//!
//! 1. The client sends KEY_EXCHANGE (0x4201) carrying a prime modulus `d`
//!    (40000-46340), a prime base `e` (10-100) and `f = e^g mod d`, where `g`
//!    is the client's secret exponent (5-20).
//! 2. The scale replies with its public value `h`.
//! 3. `shared = h^g mod d`; `key = SHA-256("{shared}," + reversed_mac)[..16]`.
//! 4. The client sends a random 16-byte IV in KEY_VERIFY (0x4202), encrypted
//!    with (key, zero IV).
//! 5. Measurement frames are AES-CBC(key, iv).
//!
//! Some Apex firmwares never answer the key exchange and stream the same
//! content unencrypted under opcodes 0x4121 (live) and 0x413C (final); see
//! [`plain_payload`].
//!
//! These parameters are far too small to be secure; they are what the scale
//! speaks.

use aes::Aes128;
use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use rand::RngExt;
use sha2::{Digest, Sha256};

use crate::util::{le_uint, py_round, reversed_mac};

/// First byte of every frame.
pub const A5_MAGIC: u8 = 0xA5;
/// Flags byte on frames the app writes.
pub const FLAG_APP_WRITE: u8 = 0x23;

/// Diffie-Hellman key exchange.
pub const OPCODE_KEY_EXCHANGE: u16 = 0x4201;
/// Delivers the session IV.
pub const OPCODE_KEY_VERIFY: u16 = 0x4202;
/// Live weight push, encrypted.
pub const OPCODE_MEASUREMENT: u16 = 0x4421;
/// EFS-A591S final result (weight, impedance, heart rate), encrypted.
pub const OPCODE_RESULT: u16 = 0x443A;
/// EFS-C651 final result, encrypted.
pub const OPCODE_RESULT_C651: u16 = 0x4422;
/// Set the display unit.
pub const OPCODE_SET_UNIT: u16 = 0xA163;
/// Live weight push on firmwares that skip encryption.
pub const OPCODE_MEASUREMENT_PLAIN: u16 = 0x4121;
/// Final result on firmwares that skip encryption.
pub const OPCODE_RESULT_PLAIN: u16 = 0x413C;

/// Channel byte of plaintext frames.
pub const CHANNEL_PLAINTEXT: u8 = 0x00;
/// Channel byte of AES-encrypted frames.
pub const CHANNEL_AES: u8 = 0x01;

/// Range of the prime modulus `d`.
pub const DH_MOD_RANGE: (u32, u32) = (40000, 46340);
/// Range of the prime base `e`.
pub const DH_BASE_RANGE: (u32, u32) = (10, 100);
/// Range of the secret exponent `g`.
pub const DH_EXP_RANGE: (u32, u32) = (5, 20);

type Aes128CbcEnc = cbc::Encryptor<Aes128>;
type Aes128CbcDec = cbc::Decryptor<Aes128>;

/// Errors from building A5 frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The address is not a colon-separated MAC.
    InvalidMac(String),
    /// The display unit is not 0 (kg), 1 (lb) or 2 (st).
    InvalidUnit(u8),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidMac(mac) => write!(f, "not a MAC address: {mac:?}"),
            Self::InvalidUnit(unit) => {
                write!(f, "unit must be 0 (kg), 1 (lb) or 2 (st); got {unit}")
            }
        }
    }
}

impl std::error::Error for Error {}

// ---- framing ---------------------------------------------------------------

/// Byte 5 is set so the sum of all frame bytes is 0xFF (mod 256).
fn checksum(frame_without_checksum: &[u8]) -> u8 {
    0xFF - frame_without_checksum
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Assemble a frame:
///
/// ```text
/// [0]=0xA5 [1]=flags [2]=seq [3..5]=len (LE) [5]=checksum
/// [6]=0x01 [7..9]=opcode (LE) [9]=0x00 [10]=channel [11..]=payload
/// ```
///
/// where `len` is the total length minus 6.
pub fn build_frame(seq: u8, opcode: u16, payload: &[u8], channel: u8) -> Vec<u8> {
    let mut body = vec![0x01];
    body.extend_from_slice(&opcode.to_le_bytes());
    body.extend_from_slice(&[0x00, channel]);
    body.extend_from_slice(payload);
    let mut frame = vec![A5_MAGIC, FLAG_APP_WRITE, seq];
    frame.extend_from_slice(&(body.len() as u16).to_le_bytes());
    frame.push(0x00); // checksum placeholder
    frame.extend_from_slice(&body);
    frame[5] = checksum(&frame);
    frame
}

/// A complete frame split into its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFrame {
    /// Flags byte.
    pub flags: u8,
    /// Sequence number.
    pub seq: u8,
    /// Opcode.
    pub opcode: u16,
    /// Channel byte (for 0x41xx plaintext opcodes this is the first data byte).
    pub channel: u8,
    /// Everything after the channel byte.
    pub payload: Vec<u8>,
}

/// Parse a complete frame (after reassembly). Returns `None` if malformed.
pub fn parse_frame(data: &[u8]) -> Option<ParsedFrame> {
    if data.len() < 11 || data[0] != A5_MAGIC {
        return None;
    }
    let length = le_uint(&data[3..5]) as usize;
    if data.len() != length + 6 {
        return None;
    }
    Some(ParsedFrame {
        flags: data[1],
        seq: data[2],
        opcode: le_uint(&data[7..9]) as u16,
        channel: data[10],
        payload: data[11..].to_vec(),
    })
}

/// Reassembles frames from notification fragments (total length = len + 6).
#[derive(Debug, Default, Clone)]
pub struct FrameReassembler {
    buf: Vec<u8>,
    expected: usize,
}

impl FrameReassembler {
    /// A reassembler with an empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one notification payload; returns each frame it completes.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for &b in chunk {
            if self.buf.is_empty() {
                if b != A5_MAGIC {
                    continue;
                }
                self.buf.push(b);
            } else {
                self.buf.push(b);
                if self.buf.len() == 5 {
                    self.expected = le_uint(&self.buf[3..5]) as usize + 6;
                }
                if self.expected != 0 && self.buf.len() == self.expected {
                    frames.push(std::mem::take(&mut self.buf));
                    self.expected = 0;
                }
            }
        }
        frames
    }
}

// ---- AES -------------------------------------------------------------------

fn aes_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    debug_assert!(plaintext.len() % 16 == 0);
    let mut buf = plaintext.to_vec();
    let len = buf.len();
    Aes128CbcEnc::new(key.into(), iv.into())
        .encrypt_padded::<NoPadding>(&mut buf, len)
        .expect("block-aligned input")
        .to_vec()
}

fn aes_cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], ciphertext: &[u8]) -> Vec<u8> {
    debug_assert!(ciphertext.len() % 16 == 0);
    let mut buf = ciphertext.to_vec();
    Aes128CbcDec::new(key.into(), iv.into())
        .decrypt_padded::<NoPadding>(&mut buf)
        .expect("block-aligned input")
        .to_vec()
}

fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
    let pad = 16 - data.len() % 16;
    let mut out = data.to_vec();
    out.resize(data.len() + pad, pad as u8);
    out
}

/// Strip PKCS#7 padding if it is well formed; otherwise return the data as is.
fn pkcs7_unpad(mut data: Vec<u8>) -> Vec<u8> {
    if let Some(&pad) = data.last() {
        let n = usize::from(pad);
        if (1..=16).contains(&n) && data.len() >= n && data[data.len() - n..].iter().all(|&b| b == pad) {
            data.truncate(data.len() - n);
        }
    }
    data
}

// ---- MAC / Diffie-Hellman / key derivation ---------------------------------

/// `"CF:EA:01:28:86:45"` becomes `[0x45, 0x86, 0x28, 0x01, 0xEA, 0xCF]`.
pub fn reversed_mac_bytes(mac: &str) -> Result<[u8; 6], Error> {
    reversed_mac(mac).ok_or_else(|| Error::InvalidMac(mac.to_owned()))
}

fn is_prime(n: u32) -> bool {
    if n < 2 {
        return false;
    }
    if n % 2 == 0 {
        return n == 2;
    }
    let mut i = 3;
    while i * i <= n {
        if n % i == 0 {
            return false;
        }
        i += 2;
    }
    true
}

fn rand_prime(lo: u32, hi: u32) -> u32 {
    let mut rng = rand::rng();
    loop {
        let n = rng.random_range(lo..=hi);
        if is_prime(n) {
            return n;
        }
    }
}

fn mod_pow(base: u64, exp: u64, modulus: u64) -> u64 {
    let (mut result, mut base, mut exp) = (1 % modulus, base % modulus, exp);
    while exp > 0 {
        if exp & 1 == 1 {
            result = result * base % modulus;
        }
        base = base * base % modulus;
        exp >>= 1;
    }
    result
}

/// Diffie-Hellman parameters for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DhParams {
    /// Prime modulus.
    pub d: u32,
    /// Prime base.
    pub e: u32,
    /// Secret exponent.
    pub g: u32,
    /// Public value, `e^g mod d`.
    pub f: u32,
}

impl DhParams {
    /// Parameters from a known modulus, base and exponent.
    pub fn new(d: u32, e: u32, g: u32) -> Self {
        Self {
            d,
            e,
            g,
            f: mod_pow(e.into(), g.into(), d.into()) as u32,
        }
    }
}

/// Fresh random parameters in the ranges the app uses.
pub fn generate_dh() -> DhParams {
    let d = rand_prime(DH_MOD_RANGE.0, DH_MOD_RANGE.1);
    let e = rand_prime(DH_BASE_RANGE.0, DH_BASE_RANGE.1);
    let g = rand::rng().random_range(DH_EXP_RANGE.0..=DH_EXP_RANGE.1);
    DhParams::new(d, e, g)
}

/// The shared secret, `h^g mod d`.
pub fn compute_shared(scale_public_h: u32, g: u32, d: u32) -> u32 {
    mod_pow(scale_public_h.into(), g.into(), d.into()) as u32
}

/// The session key: the first 16 bytes of `SHA-256("{shared}," + reversed_mac)`.
pub fn derive_key(shared: u32, mac: &str) -> Result<[u8; 16], Error> {
    let mut hasher = Sha256::new();
    hasher.update(shared.to_string().as_bytes());
    hasher.update(b",");
    hasher.update(reversed_mac_bytes(mac)?);
    let digest = hasher.finalize();
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    Ok(key)
}

// ---- handshake messages ----------------------------------------------------

/// The local UTC offset encoded as the app does: `offset_seconds * 2 / 3600`.
fn tz_byte(utc_offset_seconds: i32) -> u8 {
    (i64::from(utc_offset_seconds) * 2).div_euclid(3600) as u8
}

/// KEY_EXCHANGE (0x4201) at a given Unix time and UTC offset.
pub fn build_key_exchange_at(
    seq: u8,
    mac: &str,
    dh: &DhParams,
    unix_seconds: u32,
    utc_offset_seconds: i32,
) -> Result<Vec<u8>, Error> {
    let rmac = reversed_mac_bytes(mac)?;
    let mut payload = unix_seconds.to_le_bytes().to_vec();
    payload.extend_from_slice(&[tz_byte(utc_offset_seconds), rmac.len() as u8]);
    payload.extend_from_slice(&rmac);
    payload.extend_from_slice(&(dh.d as u16).to_le_bytes());
    payload.push(dh.e as u8);
    payload.extend_from_slice(&(dh.f as u16).to_le_bytes());
    Ok(build_frame(seq, OPCODE_KEY_EXCHANGE, &payload, CHANNEL_PLAINTEXT))
}

/// KEY_EXCHANGE (0x4201) with the current time and local UTC offset.
pub fn build_key_exchange(seq: u8, mac: &str, dh: &DhParams) -> Result<Vec<u8>, Error> {
    let now = chrono::Local::now();
    build_key_exchange_at(
        seq,
        mac,
        dh,
        now.timestamp() as u32,
        now.offset().local_minus_utc(),
    )
}

/// The scale's public value `h` from its KEY_EXCHANGE response.
pub fn parse_key_exchange_response(frame: &[u8]) -> Option<u32> {
    let parsed = parse_frame(frame)?;
    if parsed.opcode != OPCODE_KEY_EXCHANGE {
        return None;
    }
    let r = &parsed.payload;
    if r.len() < 2 {
        return None;
    }
    let p = usize::from(r[1]); // MAC length
    if r.len() < p + 4 {
        return None;
    }
    Some(le_uint(&r[p + 2..p + 4]) as u32)
}

/// KEY_VERIFY (0x4202): deliver our IV to the scale.
///
/// Inner payload `[0x0c][reversed_mac(6)][0x10][iv(16)]`, encrypted with
/// (key, zero IV), sent on the AES channel.
pub fn build_key_verify(seq: u8, mac: &str, iv: &[u8; 16], key: &[u8; 16]) -> Result<Vec<u8>, Error> {
    let mut inner = vec![0x0C];
    inner.extend_from_slice(&reversed_mac_bytes(mac)?);
    inner.push(iv.len() as u8);
    inner.extend_from_slice(iv);
    let ciphertext = aes_cbc_encrypt(key, &[0u8; 16], &pkcs7_pad(&inner));
    Ok(build_frame(seq, OPCODE_KEY_VERIFY, &ciphertext, CHANNEL_AES))
}

/// Display-unit change (0xA163): one byte, the unit, encrypted with the
/// session key and IV.
pub fn build_set_unit(seq: u8, unit: u8, key: &[u8; 16], iv: &[u8; 16]) -> Result<Vec<u8>, Error> {
    if unit > 2 {
        return Err(Error::InvalidUnit(unit));
    }
    let ciphertext = aes_cbc_encrypt(key, iv, &pkcs7_pad(&[unit]));
    Ok(build_frame(seq, OPCODE_SET_UNIT, &ciphertext, CHANNEL_AES))
}

/// A random 16-byte IV.
pub fn random_iv() -> [u8; 16] {
    let mut iv = [0u8; 16];
    rand::fill(&mut iv);
    iv
}

// ---- measurement decoding --------------------------------------------------

/// A decoded measurement frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    /// Weight in kilograms, to 0.01 kg.
    pub weight_kg: f64,
    /// Whole-body impedance in ohms (final result only).
    pub impedance: Option<u32>,
    /// The scale's timestamp.
    pub timestamp: u32,
    /// True for a final result frame.
    pub final_: bool,
    /// The decrypted payload.
    pub raw: Vec<u8>,
    /// Heart rate in bpm, when measured.
    pub heart_rate: Option<u32>,
    /// Unit shown on the scale: 0 = kg, 1 = lb, 2 = st.
    pub display_unit: Option<u8>,
}

/// Decrypt a frame's payload (truncated to whole blocks, padding stripped).
pub fn decrypt_frame_payload(key: &[u8; 16], iv: &[u8; 16], parsed: &ParsedFrame) -> Vec<u8> {
    let ct = &parsed.payload[..parsed.payload.len() / 16 * 16];
    pkcs7_unpad(aes_cbc_decrypt(key, iv, ct))
}

/// The full payload of a plaintext 0x41xx frame.
///
/// [`parse_frame`] treats byte 10 as the channel; for the plaintext
/// measurement opcodes that byte is the first data byte, so put it back.
pub fn plain_payload(parsed: &ParsedFrame) -> Vec<u8> {
    let mut out = vec![parsed.channel];
    out.extend_from_slice(&parsed.payload);
    out
}

fn weight_kg(bytes: &[u8]) -> f64 {
    py_round(le_uint(bytes) as f64 / 1000.0, 2)
}

fn valid_unit(byte: Option<&u8>) -> Option<u8> {
    byte.copied().filter(|&u| u <= 2)
}

fn valid_impedance(z: u64) -> Option<u32> {
    (0 < z && z < 60000).then_some(z as u32)
}

/// Decode a live-weight frame (0x4421, or 0x4121 via [`plain_payload`]).
///
/// Layout: `[0..3]` weight in grams (uint24 LE), `[7..11]` timestamp.
pub fn parse_measurement(plaintext: &[u8]) -> Option<Measurement> {
    if plaintext.len() < 11 {
        return None;
    }
    Some(Measurement {
        weight_kg: weight_kg(&plaintext[0..3]),
        impedance: None,
        timestamp: le_uint(&plaintext[7..11]) as u32,
        final_: false,
        raw: plaintext.to_vec(),
        heart_rate: None,
        display_unit: None,
    })
}

/// Decode an encrypted final-result frame (0x443A), after decryption.
///
/// Layout: `[0..8]` serial, `[8..20]` name, `[22..25]` weight in grams,
/// `[25..27]` impedance, `[29..33]` timestamp, `[35]` display unit,
/// `[36]` heart rate (0 until measured).
pub fn parse_result(plaintext: &[u8]) -> Option<Measurement> {
    if plaintext.len() < 33 {
        return None;
    }
    Some(Measurement {
        weight_kg: weight_kg(&plaintext[22..25]),
        impedance: valid_impedance(le_uint(&plaintext[25..27])),
        timestamp: le_uint(&plaintext[29..33]) as u32,
        final_: true,
        raw: plaintext.to_vec(),
        heart_rate: plaintext.get(36).copied().filter(|&hr| hr != 0).map(u32::from),
        display_unit: valid_unit(plaintext.get(35)),
    })
}

/// Decode a plaintext final-result frame (0x413C), via [`plain_payload`].
///
/// Same as [`parse_result`] up to the impedance, then `[27..31]` timestamp,
/// `[33]` display unit, `[34]` heart rate.
pub fn parse_result_plain(plaintext: &[u8]) -> Option<Measurement> {
    if plaintext.len() < 31 {
        return None;
    }
    Some(Measurement {
        weight_kg: weight_kg(&plaintext[22..25]),
        impedance: valid_impedance(le_uint(&plaintext[25..27])),
        timestamp: le_uint(&plaintext[27..31]) as u32,
        final_: true,
        raw: plaintext.to_vec(),
        heart_rate: plaintext.get(34).copied().filter(|&hr| hr != 0).map(u32::from),
        display_unit: valid_unit(plaintext.get(33)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tz_byte_matches_python_floor_division() {
        assert_eq!(tz_byte(0), 0);
        assert_eq!(tz_byte(3600), 2);
        assert_eq!(tz_byte(-5 * 3600), (-10i32) as u8);
        // UTC-3:30: Python gives (-25200 // 3600) & 0xFF = -7 & 0xFF.
        assert_eq!(tz_byte(-12600), (-7i32) as u8);
    }

    #[test]
    fn pkcs7_unpad_leaves_malformed_padding() {
        assert_eq!(pkcs7_unpad(vec![1, 2, 3, 3]), vec![1, 2, 3, 3]);
        assert_eq!(pkcs7_unpad(vec![1, 2, 2, 2]), vec![1, 2]);
        assert_eq!(pkcs7_unpad(vec![]), Vec::<u8>::new());
    }
}
