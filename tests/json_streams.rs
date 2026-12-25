//! Reading large JSON documents and newline-delimited JSON.
#![cfg(feature = "json")]

#[path = "support/data/mod.rs"]
mod support;

use std::sync::{Arc, atomic::Ordering};

use dayzero::json::{Json, JsonArray, JsonError};
use futures::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use support::{Endless, Full, Pieces, names};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Item {
    id: u32,
    name: String,
}

/// The items before the first error, and that error's text.
async fn collect<T: DeserializeOwned>(mut array: JsonArray<'_, T>) -> (Vec<T>, Option<String>) {
    let mut items = Vec::new();
    while let Some(result) = array.next().await {
        match result {
            Ok(item) => items.push(item),
            Err(error) => return (items, Some(error.to_string())),
        }
    }
    (items, None)
}

#[tokio::test]
async fn items_survive_any_split_of_the_input() {
    let values = json!([
        {"a": [1, {"b": "]}\",\\"}], "é": null},
        "te\"xt, [",
        -1.5e3,
        true,
        null,
        [],
        {},
        [[["deep"]]],
        ""
    ]);
    let compact = values.to_string();
    let pretty = format!(
        " \r\n{}\n\t ",
        serde_json::to_string_pretty(&values).unwrap()
    );
    for input in [compact, pretty] {
        for step in [1, 2, 3, 1000] {
            let array = Json::default().array::<Value>(Pieces::new(&input, step));
            let (items, error) = collect(array).await;
            assert_eq!((Value::Array(items), error), (values.clone(), None));
        }
    }
    for empty in ["[]", " [ ] "] {
        let (items, error) = collect(Json::default().array::<Value>(empty.as_bytes())).await;
        assert_eq!((items.len(), error), (0, None));
    }
}

#[tokio::test]
async fn fields_around_the_array_are_available() {
    let input = r#"{"meta": {"items": [9], "v": "]"}, "n": 12345678901234567890,
        "items": [{"id": 1, "name": "a"}, {"id": 2, "name": "b"}], "total": 2, "n": 3}"#;
    for step in [1, 1000] {
        let mut items = Json::default().array_in::<Item>(Pieces::new(input, step), "items");
        assert_eq!(items.field::<Value>("n").unwrap(), None);
        assert_eq!(items.next().await.unwrap().unwrap().id, 1);
        let meta = items.field::<Value>("meta").unwrap();
        assert_eq!(meta, Some(json!({"items": [9], "v": "]"})));
        assert_eq!(
            items.field("n").unwrap(),
            Some(12_345_678_901_234_567_890_u64)
        );
        assert_eq!(items.field::<u32>("total").unwrap(), None);

        assert_eq!(items.next().await.unwrap().unwrap().id, 2);
        assert!(items.next().await.is_none());
        assert_eq!(items.field("total").unwrap(), Some(2));
        assert_eq!(items.field("n").unwrap(), Some(3));
        assert_eq!(items.field::<u32>("absent").unwrap(), None);
        let error = items.field::<u32>("meta").unwrap_err().to_string();
        assert_eq!(error, "json field `meta`: expected u32");
    }
}

/// Every proper prefix of a document must be an error, never a shorter result.
#[tokio::test]
async fn input_cut_anywhere_is_an_error() {
    let root = r#"[{"a": "x"}, 12, "é"]"#;
    let object = r#"{"v": 1, "items": [{"a": "x"}, 12], "w": [2]}"#;
    for (input, field) in [(root, None), (object, Some("items"))] {
        for end in 0..input.len() {
            let cut = &input.as_bytes()[..end];
            let array = match field {
                Some(field) => Json::default().array_in::<Value>(cut, field),
                None => Json::default().array::<Value>(cut),
            };
            let (_, error) = collect(array).await;
            let expected = format!("the json is cut short after {end} bytes");
            assert_eq!(error, Some(expected), "{}", String::from_utf8_lossy(cut));
        }
    }
}

#[tokio::test]
async fn invalid_documents_end_with_a_clear_error() {
    for (input, items, message) in [
        (
            "[1] x",
            1,
            "unexpected data after the end of the json, at byte 4",
        ),
        (
            "[1][2]",
            1,
            "unexpected data after the end of the json, at byte 3",
        ),
        ("[1 2]", 1, "invalid json near byte 3: expected `,` or `]`"),
        ("[1,]", 1, "invalid json near byte 3: expected a value"),
        ("[,1]", 0, "invalid json near byte 1: expected a value"),
        ("[1}", 1, "invalid json near byte 2: expected `,` or `]`"),
        ("{\"a\": 1}", 0, "expected an array as the whole document"),
        ("null", 0, "expected an array as the whole document"),
        ("false ", 0, "expected an array as the whole document"),
        // Files of another format. The header of the first begins like `null`.
        (
            "name,id\na,1",
            0,
            "invalid json near byte 0: expected a value",
        ),
        ("nullable", 0, "invalid json near byte 0: expected a value"),
        ("nul", 0, "invalid json near byte 0: expected a value"),
        ("- id: 1", 0, "invalid json near byte 0: expected a value"),
        ("-", 0, "invalid json near byte 0: expected a value"),
        ("-1", 0, "expected an array as the whole document"),
        (
            " <html></html>",
            0,
            "invalid json near byte 1: expected a value",
        ),
    ] {
        for step in [1, 1000] {
            let array = Json::default().array::<Value>(Pieces::new(input, step));
            let (found, error) = collect(array).await;
            assert_eq!(
                (found.len(), error.as_deref()),
                (items, Some(message)),
                "{input}"
            );
        }
    }
    for input in [
        "[{\"a\": 1]}, 2]",
        "[1, tru, 2]",
        "[01]",
        "[\"\\x\"]",
        "[{\"a\" 1}]",
    ] {
        let mut array = Json::default().array::<Value>(input.as_bytes());
        let error = loop {
            if let Err(error) = array.next().await.expect("an error before the end") {
                break error;
            }
        };
        assert!(
            matches!(error, JsonError::Syntax { .. }),
            "{input}: {error}"
        );
        assert!(array.next().await.is_none(), "{input}");
    }
    for (input, message) in [
        ("[]", "the json has no field `items`"),
        ("{}", "the json has no field `items`"),
        ("{\"x\": {\"items\": []}}", "the json has no field `items`"),
        ("{\"items\": null}", "expected an array in field `items`"),
        ("{\"items\": {}}", "expected an array in field `items`"),
        (
            "{\"items\": oops}",
            "invalid json near byte 10: expected a value",
        ),
        ("id,items", "invalid json near byte 0: expected a value"),
        (
            "{\"items\": [], \"items\": [1]}",
            "the json has the field `items` twice",
        ),
        (
            "{\"items\": [],}",
            "invalid json near byte 13: expected a field name",
        ),
        ("{\"items\" []}", "invalid json near byte 9: expected `:`"),
        (
            "{\"items\": []} {}",
            "unexpected data after the end of the json, at byte 14",
        ),
    ] {
        let array = Json::default().array_in::<Value>(input.as_bytes(), "items");
        assert_eq!(collect(array).await.1.as_deref(), Some(message), "{input}");
    }
}

#[tokio::test]
async fn an_item_of_the_wrong_type_can_be_skipped() {
    let input = r#"[{"id": 1, "name": "a"}, {"id": "secret-1", "name": "b"},
        {"name": "secret-2"}, {"id": 4, "name": "d"}]"#;
    let results: Vec<_> = Json::default()
        .array::<Item>(input.as_bytes())
        .collect()
        .await;
    let ids: Vec<u32> = results.iter().flatten().map(|item| item.id).collect();
    assert_eq!(ids, [1, 4]);
    let errors: Vec<String> = results
        .iter()
        .filter_map(|result| result.as_ref().err())
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        errors,
        [
            "json item 2: expected u32 (column 17)",
            "json item 3: missing field `id` (column 20)",
        ]
    );
    assert!(!format!("{results:?}").contains("secret"));

    // The wrong type comes first, but the item is not even JSON, so its end is a guess.
    let input = r#"[{"id": "x", "name": oops}, {"id": 4, "name": "d"}]"#;
    let results: Vec<_> = Json::default()
        .array::<Item>(input.as_bytes())
        .collect()
        .await;
    assert_eq!(results.len(), 1);
    assert!(matches!(results[0], Err(JsonError::Syntax { .. })));
}

#[tokio::test]
async fn memory_is_bounded_by_the_limit_not_the_document() {
    let json = Json {
        max_item_bytes: 100_000,
    };
    for start in ["[\"", "{\"other\": \"", "{\"", "["] {
        let taken = Arc::default();
        let endless = Endless {
            chunk: b"0123456789".repeat(100),
            taken: Arc::clone(&taken),
        };
        let input = tokio::io::AsyncReadExt::chain(start.as_bytes(), endless);
        let array = match start {
            "[\"" | "[" => json.array::<Value>(input),
            _ => json.array_in::<Value>(input, "items"),
        };
        let error = collect(array).await.1.unwrap();
        assert!(
            error.ends_with("larger than 100000 bytes"),
            "{start}: {error}"
        );
        assert!(taken.load(Ordering::SeqCst) < 150_000, "{start}");
    }

    // Many small fields count together.
    let field = |index| format!("\"field-{index}\": \"{}\",", "x".repeat(1000));
    let fields: String = (0..200).map(field).collect();
    let input = format!("{{{fields} \"items\": []}}");
    let array = json.array_in::<Value>(input.as_bytes(), "items");
    assert!(collect(array).await.1.unwrap().contains("larger than"));

    // A document far larger than the limit is fine.
    let item = "x".repeat(99_998);
    let input = serde_json::to_string(&vec![&item; 50]).unwrap();
    let (items, error) = collect(json.array::<String>(input.as_bytes())).await;
    assert_eq!((items.len(), error), (50, None));
}

#[tokio::test]
async fn a_failed_read_is_an_error_and_then_the_end() {
    let mut array = Json::default().array::<u32>(Pieces::failing("[1, 2"));
    assert_eq!(array.next().await.unwrap().unwrap(), 1);
    let error = array.next().await.unwrap().unwrap_err();
    assert!(matches!(error, JsonError::Io { item: 2, .. }), "{error}");
    assert!(array.next().await.is_none());
}

#[tokio::test]
async fn batches_hand_back_what_came_before_an_error() {
    let mut batches = Json::default()
        .array::<u32>(&b"[1, 2, 3, 4"[..])
        .try_chunks(3);
    assert_eq!(batches.next().await.unwrap().unwrap(), [1, 2, 3]);
    let error = batches.next().await.unwrap().unwrap_err();
    assert!(matches!(error.1, JsonError::Truncated { length: 11 }));
    assert!(batches.next().await.is_none());
}

#[tokio::test]
async fn lines_keep_going_after_a_bad_one() {
    let input = "{\"id\":1,\"name\":\"a\"}\r\n\n  \n{\"id\":\"secret\",\"name\":\"\"}\n\
        {\"id\":3\n{\"id\":4,\"name\":\"d\"} {}\n{\"id\":5,\"name\":\"\u{2028}\"}";
    for step in [1, 1000] {
        let input = Pieces::new(input, step);
        let results: Vec<_> = Json::default().lines::<Item>(input).collect().await;
        let ids: Vec<u32> = results.iter().flatten().map(|item| item.id).collect();
        assert_eq!(ids, [1, 5]);
        let errors: Vec<String> = results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .map(ToString::to_string)
            .collect();
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert_eq!(errors[0], "json item 4: expected u32 (column 14)");
        assert!(errors[1].starts_with("json item 5: EOF"), "{}", errors[1]);
        assert!(errors[2].starts_with("json item 6: trailing characters"));
    }
    assert_eq!(Json::default().lines::<Item>(&b""[..]).count().await, 0);
}

#[tokio::test]
async fn a_cut_or_failed_last_line_is_an_error() {
    let results: Vec<_> = Json::default()
        .lines::<Vec<u8>>(&b"[1]\n[2"[..])
        .collect()
        .await;
    assert!(results[0].is_ok() && matches!(results[1], Err(JsonError::Item { item: 2, .. })));

    let input = Pieces::failing("[1]\n[2]");
    let results: Vec<_> = Json::default().lines::<Vec<u8>>(input).collect().await;
    assert_eq!(results.len(), 2);
    assert!(matches!(results[1], Err(JsonError::Io { item: 2, .. })));
}

#[tokio::test]
async fn long_lines_are_refused_at_exactly_the_limit() {
    let json = Json { max_item_bytes: 10 };
    let fits = "\"12345678\"";
    let long = "\"123456789\"";
    for ending in ["", "\n", "\r\n"] {
        let input = format!("{fits}\n{fits}{ending}");
        let lines = json.lines::<String>(input.as_bytes());
        assert_eq!(lines.try_collect::<Vec<_>>().await.unwrap().len(), 2);

        let input = format!("{fits}\n{long}{ending}");
        let results: Vec<_> = json.lines::<String>(input.as_bytes()).collect().await;
        assert!(matches!(
            results[1],
            Err(JsonError::TooLarge { item: 2, limit: 10 })
        ));
        assert_eq!(results.len(), 2);
    }
    let taken = Arc::default();
    let endless = Endless {
        chunk: vec![b'x'; 1000],
        taken: Arc::clone(&taken),
    };
    let results: Vec<_> = json.lines::<String>(endless).collect().await;
    assert!(matches!(
        results[..],
        [Err(JsonError::TooLarge { item: 1, .. })]
    ));
    assert!(taken.load(Ordering::SeqCst) < 20_000);
}

#[tokio::test]
async fn written_lines_read_back_and_replace_a_file_only_when_finished() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("items.ndjson");
    std::fs::write(&path, "old").unwrap();
    let item = |id| Item {
        id,
        name: format!("line\nbreak \u{2028} \"{id}\""),
    };
    let items: Vec<Item> = (0..5000).map(item).collect();

    let mut writer = Json::default().write_lines_file(&path).await.unwrap();
    writer.write_all(&items).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    writer.finish().await.unwrap();
    let file = tokio::fs::File::open(&path).await.unwrap();
    let read: Vec<Item> = Json::default().lines(file).try_collect().await.unwrap();
    assert_eq!(read, items);

    let mut writer = Json::default().write_lines_file(&path).await.unwrap();
    writer.write(&1).await.unwrap();
    let unwritable = std::collections::HashMap::from([((1, 2), 3)]);
    let error = writer.write(&unwritable).await.unwrap_err();
    assert!(
        matches!(error, JsonError::NotWritable { item: 2 }),
        "{error}"
    );
    assert!(matches!(writer.write(&1).await, Err(JsonError::Failed)));
    assert!(matches!(writer.finish().await, Err(JsonError::Failed)));
    assert_eq!(names(directory.path()), ["items.ndjson"]);
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("{\"id\":0,")
    );
}

/// `RawValue` keeps the text of whoever wrote it. So an array becomes lines without being decoded.
#[tokio::test]
async fn raw_json_over_several_lines_is_written_as_one() {
    let input = "[\r\n  {\r\n    \"id\": 1,\n\n    \"name\": \"a\\nb \u{2028}\"\r  },\n  [\n  ],\n  -2.50\n]";
    let mut writer = Json::default().lines_writer(Vec::new());
    let mut items = Json::default().array::<Box<RawValue>>(input.as_bytes());
    while let Some(item) = items.try_next().await.unwrap() {
        writer.write(&item).await.unwrap();
        writer.write(&("inside", &item)).await.unwrap();
    }
    let written = String::from_utf8(writer.finish().await.unwrap()).unwrap();
    assert_eq!(written.matches(['\r', '\n']).count(), 6, "{written}");

    let lines = Json::default().lines::<Value>(written.as_bytes());
    let lines: Vec<_> = lines.try_collect().await.unwrap();
    let object = json!({"id": 1, "name": "a\nb \u{2028}"});
    let expected = [
        object.clone(),
        json!(["inside", object]),
        json!([]),
        json!(["inside", []]),
        json!(-2.5),
        json!(["inside", -2.5]),
    ];
    assert_eq!(lines, expected);

    // Read as raw values, the lines are what was written, digit for digit.
    let lines = Json::default().lines::<Box<RawValue>>(written.as_bytes());
    let lines: Vec<_> = lines.try_collect().await.unwrap();
    assert_eq!(lines[4].get(), "-2.50");
}

#[tokio::test]
async fn numbers_that_json_does_not_have_are_written_as_null() {
    let mut writer = Json::default().lines_writer(Vec::new());
    let numbers = [1.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    writer.write_all(&numbers).await.unwrap();
    let written = writer.finish().await.unwrap();
    assert_eq!(written, b"1.5\nnull\nnull\nnull\n");

    let lines = Json::default().lines::<Option<f64>>(&written[..]);
    let lines: Vec<_> = lines.try_collect().await.unwrap();
    assert_eq!(lines, [Some(1.5), None, None, None]);
}

#[tokio::test]
async fn a_full_destination_is_reported() {
    let mut writer = Json::default().lines_writer(Full { room: 5000 });
    writer.write(&"x".repeat(6000)).await.unwrap();
    let error = writer.finish().await.err().unwrap();
    assert!(matches!(error, JsonError::Io { item: 1, .. }), "{error}");
}
