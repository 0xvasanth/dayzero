//! Saying why a value could not be read, without quoting it.

/// Say why a value did not decode without quoting it, because it may be private. serde
/// writes `invalid type: string "4111 1111", expected u32`; only the end is ours.
pub(crate) fn reason(message: &str) -> String {
    if message.starts_with("missing field `") || message.starts_with("duplicate field `") {
        return message.to_owned();
    }
    // The last one, since the quoted value may contain the same words.
    match message.rfind(", expected ") {
        Some(start) => message[start + 2..].to_owned(),
        None => "unexpected value".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::reason;

    #[test]
    fn the_value_is_left_out() {
        for (message, expected) in [
            (
                "invalid type: string \"4111\", expected u32",
                "expected u32",
            ),
            (
                "invalid type: string \"a, expected b\", expected u32",
                "expected u32",
            ),
            (
                "unknown variant `4111`, expected `a` or `b`",
                "expected `a` or `b`",
            ),
            ("missing field `id`", "missing field `id`"),
            ("no card may be 4111", "unexpected value"),
        ] {
            assert_eq!(reason(message), expected);
        }
    }
}
