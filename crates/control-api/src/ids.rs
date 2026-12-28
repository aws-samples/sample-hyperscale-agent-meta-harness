//! Run and event identifiers, timestamps and digests.

pub use harness_protocol::direct::sha256_hex;

const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A ULID (48-bit millisecond time, 80 random bits, Crockford base32): run ids and event ids, so
/// both sort by creation.
pub fn new_ulid() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut rnd = [0u8; 10];
    // getrandom fails only when the OS has no entropy source.
    getrandom::fill(&mut rnd).unwrap_or_else(|e| panic!("no OS entropy: {e}"));
    let v = ((ms & ((1 << 48) - 1)) << 80)
        | rnd.iter().fold(0u128, |acc, b| (acc << 8) | u128::from(*b));
    (0..26)
        .map(|k| CROCKFORD[((v >> (125 - 5 * k)) & 31) as usize] as char)
        .collect()
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds.
pub fn rfc3339(secs: u64) -> String {
    harness_protocol::common::rfc3339_of_unix(i64::try_from(secs).unwrap_or(i64::MAX))
}

pub fn now_rfc3339() -> String {
    rfc3339(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` for Unix milliseconds: fixed width UTC to the millisecond, so such times sort as text.
pub fn rfc3339_millis(ms: u64) -> String {
    let secs = rfc3339(ms / 1000);
    format!("{}.{:03}Z", &secs[..secs.len() - 1], ms % 1000)
}

/// The clock now as [`rfc3339_millis`].
pub fn now_rfc3339_millis() -> String {
    rfc3339_millis(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0),
    )
}
