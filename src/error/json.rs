//! Saying why JSON could not be read.

use serde::de::IgnoredAny;

use crate::Error;
use crate::error::ErrorCode;

/// Whether the text is JSON, whatever is in it. For text that did not decode, because the kind of
/// the error does not tell: `serde_json` calls a number in the place of an enum a mistake of syntax,
/// and reports a wrong type before it has looked at the rest.
pub(crate) fn is_json(text: &[u8]) -> bool {
    // `IgnoredAny` does not look into strings.
    str::from_utf8(text).is_ok() && serde_json::from_slice::<IgnoredAny>(text).is_ok()
}

/// The answer to a caller whose JSON cannot be used: a 400 if it is no JSON, and a 422 if it does
/// not fit. The message can quote a value, which is their own.
pub(crate) fn unusable_json(text: &[u8], error: &serde_json::Error) -> Error {
    let code = match is_json(text) {
        true => ErrorCode::ValidationError,
        false => ErrorCode::InvalidFormat,
    };
    Error::new(code, error.to_string())
}

/// Why JSON did not decode, without quoting any of it. `serde_json` puts the offending value in its
/// messages, and that value may be private.
pub(crate) fn describe_json(error: &serde_json::Error) -> String {
    let text = error.to_string();
    let place = match (error.line(), error.column()) {
        (0, _) => String::new(),
        (line, column) => format!(" at line {line} column {column}"),
    };
    if !error.is_data() {
        format!("payload is not valid JSON{place}")
    } else if text.starts_with("missing field `") {
        format!("payload does not have the expected shape: {text}")
    } else {
        format!("payload does not have the expected shape{place}")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Deserialize)]
    enum Kind {
        Note,
    }

    #[derive(Debug, Deserialize)]
    #[expect(dead_code, reason = "only its shape counts")]
    struct Item {
        kind: Kind,
        size: f64,
        #[serde(default)]
        pages: HashMap<u32, String>,
    }

    /// A body and a message on a WebSocket are told apart in the same way.
    #[test]
    fn what_is_no_json_is_a_400_and_what_does_not_fit_is_a_422() {
        let deep = format!(r#"{{"kind": {}{}}}"#, "[".repeat(200), "]".repeat(200));
        let no_json: [&[u8]; 6] = [
            b"",
            b"tomorrow",
            br#"{"kind": "Note", "size": 1"#,
            br#"{"kind": "Note", "size": 1} 2"#,
            // The type is wrong before the text is.
            br#"{"kind": 5, "size": oops}"#,
            b"{\"kind\": \"\xff\", \"size\": 1}",
        ];
        let does_not_fit: [&[u8]; 7] = [
            br#"{"kind": "Note", "size": "large"}"#,
            br#"{"kind": "Letter", "size": 1}"#,
            br#"{"kind": null, "size": 1}"#,
            br#"{"kind": 5, "size": 1}"#,
            br#"{"kind": "Note", "size": 1e999}"#,
            br#"{"kind": "Note", "size": 1, "pages": {"first": "a"}}"#,
            deep.as_bytes(),
        ];
        let expected = [
            (&no_json[..], 400, "INVALID_FORMAT"),
            (&does_not_fit[..], 422, "VALIDATION_ERROR"),
        ];
        for (texts, status, code) in expected {
            for text in texts {
                let error = serde_json::from_slice::<Item>(text).unwrap_err();
                let error = unusable_json(text, &error);
                let text = String::from_utf8_lossy(text);
                assert_eq!(
                    (error.status, error.code.as_ref()),
                    (status, code),
                    "{text}"
                );
            }
        }
    }
}
