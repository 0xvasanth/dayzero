//! Where a Redis cluster keeps a key, for the tests of whatever names several keys at once. Redis
//! refuses a command whose keys are in different slots, even in a cluster of one node.

/// The slot of a key.
pub(crate) fn slot(key: &str) -> u16 {
    crc16(tag(key).unwrap_or(key).as_bytes()) % 16384
}

/// The part that decides: what stands between the first `{` and the first `}` after it, unless
/// that is nothing.
fn tag(key: &str) -> Option<&str> {
    let (_, rest) = key.split_once('{')?;
    let (tag, _) = rest.split_once('}')?;
    (!tag.is_empty()).then_some(tag)
}

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ (u16::from(*byte) << 8), |crc, _| {
            (crc << 1) ^ if crc & 0x8000 == 0 { 0 } else { 0x1021 }
        })
    })
}

/// Redis 7.4 gave these numbers for `CLUSTER KEYSLOT`.
#[test]
fn a_slot_is_the_one_that_redis_works_out() {
    for (key, expected) in [
        ("123456789", 12739),
        ("foo{bar}{zap}", 5061),
        ("foo{{bar}}zap", 4015),
        ("foo{}{bar}", 8363),
        ("a}{b}c", 3300),
        ("{notes:cache:plan:{eu}:7}:lock", 2422),
    ] {
        assert_eq!(slot(key), expected, "{key}");
    }
}
