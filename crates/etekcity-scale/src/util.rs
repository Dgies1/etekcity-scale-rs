//! Small helpers shared by the protocol modules.

/// Round like Python's `round(x, ndigits)`: correctly rounded on the exact
/// binary value, ties to even. Rust's float formatting does exactly this, so
/// the result matches the Python library digit for digit.
pub(crate) fn py_round(x: f64, ndigits: usize) -> f64 {
    format!("{x:.ndigits$}").parse().unwrap_or(x)
}

/// Little-endian bytes of a colon-separated MAC address (`"CF:EA:01:28:86:45"`
/// becomes `[0x45, 0x86, 0x28, 0x01, 0xEA, 0xCF]`). Returns `None` when the
/// string is not a MAC, for example a CoreBluetooth UUID on macOS.
pub fn reversed_mac(address: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut count = 0;
    for (i, octet) in address.split(':').enumerate() {
        if i >= 6 || octet.is_empty() || octet.len() > 2 {
            return None;
        }
        out[5 - i] = u8::from_str_radix(octet, 16).ok()?;
        count += 1;
    }
    (count == 6).then_some(out)
}

/// Little-endian unsigned integer from up to 8 bytes.
pub(crate) fn le_uint(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |acc, &b| (acc << 8) | u64::from(b))
}

/// Big-endian unsigned integer from up to 8 bytes.
pub(crate) fn be_uint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |acc, &b| (acc << 8) | u64::from(b))
}

/// Case-insensitive shell-style match supporting `*` and `?`, as Python's
/// `fnmatch` is used by the detection fallbacks.
pub(crate) fn glob_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let (mut ti, mut pi) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn py_round_matches_python() {
        // Values checked against CPython's round().
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(0.375, 2), 0.38);
        assert_eq!(py_round(72.465, 2), 72.47);
        assert_eq!(py_round(1.005, 2), 1.0);
        assert_eq!(py_round(20.65, 1), 20.6);
    }

    #[test]
    fn reversed_mac_parses_and_rejects() {
        assert_eq!(
            reversed_mac("CF:EA:01:28:86:45"),
            Some([0x45, 0x86, 0x28, 0x01, 0xEA, 0xCF])
        );
        assert_eq!(reversed_mac("AF727D4C-932A-D465-3F2C-A6640868DE71"), None);
        assert_eq!(reversed_mac("CF:EA:01:28:86"), None);
        assert_eq!(reversed_mac("CF:EA:01:28:86:45:00"), None);
        assert_eq!(reversed_mac("ZZ:EA:01:28:86:45"), None);
    }

    #[test]
    fn glob() {
        assert!(glob_match(
            "Etekcity Smart Fitness Scale",
            "Etekcity *Fitness *Scale*"
        ));
        assert!(glob_match(
            "ETEKCITY SMART FITNESS SCALE",
            "etekcity *fitness *scale*"
        ));
        assert!(glob_match("cf:ea:01:28:86:45", "CF:EA:01:*"));
        assert!(!glob_match("QN-Scale", "QN-Scale1"));
        assert!(glob_match("QN-Scale1", "QN-Scale1"));
    }
}
