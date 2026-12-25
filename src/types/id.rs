//! Random and time-ordered ids.

use uuid::Uuid;

const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// A random ID of 22 letters and digits, which is 130 bits: enough for an unguessable
/// link or token.
///
/// It has no `-` or `_`, so it is safe in URLs, file names and selected by a double click.
pub fn random_id() -> String {
    random_id_of(22)
}

/// A random ID of `length` letters and digits. Each one adds 5.95 bits, so short IDs can
/// collide or be guessed: 8 characters reach an even chance of a collision after about
/// 17 million IDs.
///
/// Every character is equally likely. The randomness comes from the operating system.
pub fn random_id_of(length: usize) -> String {
    let mut id = String::with_capacity(length);
    while id.len() < length {
        let characters = random_bytes()
            .into_iter()
            // Six bits give 64 values for 62 characters. Dropping the extra two, rather
            // than wrapping them around, keeps every character equally likely.
            .filter_map(|byte| ALPHABET.get(usize::from(byte & 63)))
            .map(|&character| char::from(character));
        id.extend(characters.take(length - id.len()));
    }
    id
}

/// The bytes of a v4 UUID that are fully random. Two others hold its version and variant.
fn random_bytes() -> impl IntoIterator<Item = u8> {
    let bytes = Uuid::new_v4().into_bytes();
    bytes
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !matches!(index, 6 | 8))
        .map(|(_, byte)| byte)
}

/// A UUID version 7, such as `019b4f0e-7d3c-7c1a-9f59-2f5d3c1e8a44`. IDs sort by creation
/// time, which keeps database indexes compact, and fit a `uuid` column.
///
/// IDs from one process are strictly increasing. Anyone can read the creation time from
/// the ID, so use [`random_id`] where that or guessing matters.
pub fn time_ordered_id() -> String {
    Uuid::now_v7().to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    #[test]
    fn random_ids_have_the_asked_length_and_do_not_repeat() {
        for length in [0, 1, 13, 14, 15, 22, 500] {
            let id = random_id_of(length);
            assert_eq!(id.len(), length);
            assert!(id.bytes().all(|byte| byte.is_ascii_alphanumeric()), "{id}");
        }
        let ids: HashSet<String> = (0..10_000).map(|_| random_id()).collect();
        assert_eq!(ids.len(), 10_000);
    }

    /// Taking a byte modulo 62 would make the first eight characters 25% more likely.
    #[test]
    fn every_character_is_equally_likely() {
        const EACH: usize = 10_000;
        let mut counts: HashMap<char, usize> = HashMap::new();
        for character in random_id_of(62 * EACH).chars() {
            *counts.entry(character).or_default() += 1;
        }
        assert_eq!(counts.len(), 62);
        for (character, count) in counts {
            // Eight standard deviations, so chance alone practically never fails this.
            assert!(count.abs_diff(EACH) < 800, "{character}: {count}");
        }
    }

    #[test]
    fn time_ordered_ids_sort_in_creation_order() {
        let ids: Vec<String> = (0..10_000).map(|_| time_ordered_id()).collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(Uuid::parse_str(&ids[0]).unwrap().get_version_num(), 7);
    }
}
