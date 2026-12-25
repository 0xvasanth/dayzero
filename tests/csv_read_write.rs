//! Reading and writing CSV.
#![cfg(feature = "csv")]

#[path = "support/data/mod.rs"]
mod support;

use std::collections::HashMap;
use std::sync::{Arc, atomic::Ordering};

use dayzero::csv::{Csv, CsvError, CsvWriter};
use futures::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use support::{Endless, Full, Pieces, names};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Row {
    id: u32,
    name: String,
    score: Option<f64>,
}

fn row(id: u32, name: &str, score: Option<f64>) -> Row {
    let name = name.into();
    Row { id, name, score }
}

async fn cells(csv: &Csv, input: &str) -> Vec<Vec<String>> {
    csv.read(input.as_bytes()).try_collect().await.unwrap()
}

async fn encode<T: Serialize>(csv: &Csv, records: &[T]) -> String {
    finish(csv.writer(Vec::new()).unwrap(), records).await
}

async fn finish<T: Serialize>(mut writer: CsvWriter<Vec<u8>>, records: &[T]) -> String {
    writer.write_all(records).await.unwrap();
    String::from_utf8(writer.finish().await.unwrap()).unwrap()
}

#[tokio::test]
async fn typed_records_survive_any_split_of_the_input() {
    let input = "\u{feff}score,id,name\r\n1.5,1,\"a \"\"b\"\",\nc\"\r\n,2,é\r\n";
    let expected = [row(1, "a \"b\",\nc", Some(1.5)), row(2, "é", None)];
    for step in [1, 2, 7, 1000] {
        let rows: Vec<Row> = Csv::default()
            .read(Pieces::new(input, step))
            .try_collect()
            .await
            .unwrap();
        assert_eq!(rows, expected, "{step} bytes at a time");
    }
}

#[tokio::test]
async fn raw_records_by_position_and_by_header() {
    let csv = Csv::default();
    assert_eq!(cells(&csv, "a,b\n1,2\n").await, [["1", "2"]]);
    let plain = Csv {
        headers: false,
        ..Csv::default()
    };
    assert_eq!(cells(&plain, "a,b\n1,2").await, [["a", "b"], ["1", "2"]]);

    let mut rows = csv.read::<HashMap<String, String>>(&b"a,b\n1,2\n"[..]);
    assert_eq!(rows.next().await.unwrap().unwrap()["b"], "2");
    assert!(rows.next().await.is_none());
    assert!(cells(&csv, "").await.is_empty());
    assert!(cells(&csv, "a,b\n").await.is_empty());
}

#[tokio::test]
async fn every_format_option_reads_and_writes_the_same_data() {
    let tricky = vec![
        vec!["#not a comment".to_owned(), "a;b".into(), "x\ty".into()],
        vec![
            "it's \"quoted\"".into(),
            "back\\slash".into(),
            String::new(),
        ],
        vec!["line\nbreak".into(), "\r\n".into(), " spaces ".into()],
        vec!["\\".into(), "a\\b".into(), "\\\"'".into()],
    ];
    for delimiter in *b",;\t" {
        for quote in *b"\"'" {
            for escape in [None, Some(b'\\')] {
                for comment in [None, Some(b'#')] {
                    let csv = Csv {
                        headers: false,
                        delimiter,
                        quote,
                        escape,
                        comment,
                        ..Csv::default()
                    };
                    let encoded = encode(&csv, &tricky).await;
                    assert_eq!(cells(&csv, &encoded).await, tricky, "{csv:?}\n{encoded}");
                }
            }
        }
    }
    for escape in [None, Some(b'\\')] {
        let csv = Csv {
            headers: false,
            escape,
            ..Csv::default()
        };
        let blank = vec![vec![String::new()], vec!["x".into()]];
        assert_eq!(cells(&csv, &encode(&csv, &blank).await).await, blank);
    }
    let comments = Csv {
        comment: Some(b'#'),
        ..Csv::default()
    };
    assert_eq!(cells(&comments, "# one\na\n# two\n1\n").await, [["1"]]);
}

/// Only at the start of a file it says how the file is encoded. Everywhere else it is data.
#[tokio::test]
async fn a_byte_order_mark_in_a_cell_is_part_of_the_data() {
    let plain = Csv {
        headers: false,
        ..Csv::default()
    };
    let formats = [
        plain.clone(),
        Csv {
            delimiter: b';',
            quote: b'\'',
            comment: Some(b'#'),
            ..plain.clone()
        },
        Csv {
            escape: Some(b'\\'),
            ..plain.clone()
        },
        Csv {
            escape_formulas: true,
            ..plain.clone()
        },
    ];
    let rows = [
        ["\u{feff}a", "\u{feff}b"],
        ["\u{feff}", "\u{feff}#;,"],
        ["\u{feff}#c", "\u{feff}\"'\\\n"],
    ];
    for csv in formats {
        for first in 0..rows.len() {
            let rows = &rows[first..];
            let encoded = encode(&csv, rows).await;
            // It would be taken for the one of the file.
            assert!(!encoded.starts_with('\u{feff}'), "{csv:?}\n{encoded}");
            // One that the app puts in front itself, as Excel wants it, changes nothing.
            let marked = csv.writer("\u{feff}".into()).unwrap();
            let marked = finish(marked, rows).await;
            assert_eq!(marked, format!("\u{feff}{encoded}"));
            for input in [encoded, marked] {
                for step in [1, 2, 3, 4, 1000] {
                    let read = csv.read(Pieces::new(&input, step));
                    let read: Vec<Vec<String>> = read.try_collect().await.unwrap();
                    assert_eq!(read, rows, "{csv:?}, {step} bytes at a time\n{input}");
                }
            }
        }
    }

    // The first name of the header row is at the start of the file too.
    #[derive(Serialize)]
    struct Marked {
        #[serde(rename = "\u{feff}id")]
        id: u32,
    }
    for escape in [None, Some(b'\\')] {
        let csv = Csv {
            escape,
            ..Csv::default()
        };
        let encoded = encode(&csv, &[Marked { id: 1 }, Marked { id: 2 }]).await;
        assert_eq!(encoded, "\"\u{feff}id\"\n1\n2\n");
        let mut rows = csv.read::<HashMap<String, u32>>(encoded.as_bytes());
        assert_eq!(rows.next().await.unwrap().unwrap()["\u{feff}id"], 1);
    }
}

/// A file of another program may hold a second one, in front of its first cell.
#[tokio::test]
async fn only_the_first_byte_order_mark_is_dropped() {
    for (input, expected) in [
        ("\u{feff}\u{feff}a,b\n", vec![vec!["\u{feff}a", "b"]]),
        ("\u{feff}\u{feff}", vec![vec!["\u{feff}"]]),
        ("\u{feff}\n\u{feff}a\n", vec![vec!["\u{feff}a"]]),
        ("\u{feff}a\n", vec![vec!["a"]]),
        ("\u{feff}", vec![]),
    ] {
        for step in [1, 2, 3, 4, 7, 1000] {
            let csv = Csv {
                headers: false,
                ..Csv::default()
            };
            let rows = csv.read(Pieces::new(input, step));
            let rows: Vec<Vec<String>> = rows.try_collect().await.unwrap();
            assert_eq!(rows, expected, "{input:?}, {step} bytes at a time");
        }
    }
}

#[tokio::test]
async fn without_quoting_quotes_are_plain_text() {
    let csv = Csv {
        quoting: false,
        delimiter: b'\t',
        ..Csv::default()
    };
    assert_eq!(cells(&csv, "a\tb\n\"x\ty\"\n").await, [["\"x", "y\""]]);
    let encoded = encode(&csv, &[("5\" pipe", "ok")]).await;
    assert_eq!(encoded, "5\" pipe\tok\n");

    let mut writer = csv.writer(Vec::new()).unwrap();
    let error = writer.write(&("ok", "two\tcells")).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "csv record 1, column `2`: the cell needs quotes, but quoting is off"
    );

    // A byte order mark needs them only at the start of a file.
    let marked = "\u{feff}a";
    assert_eq!(
        encode(&csv, &["b", marked, marked]).await,
        format!("b\n{marked}\n{marked}\n")
    );
    let mut writer = csv.writer(Vec::new()).unwrap();
    let error = writer.write(marked).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "csv record 1, column `1`: the cell needs quotes, but quoting is off"
    );
}

#[tokio::test]
async fn a_bad_record_names_its_place_and_does_not_end_the_stream() {
    let input = "id,name,score\n1,a,\nsecret-7,b,\n3,c\n4,d,secret-8\n5,e,2\n";
    let results: Vec<_> = Csv::default().read::<Row>(input.as_bytes()).collect().await;
    let good: Vec<u32> = results.iter().flatten().map(|row| row.id).collect();
    assert_eq!(good, [1, 5]);
    let errors: Vec<String> = results
        .iter()
        .filter_map(|result| result.as_ref().err())
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        errors[..2],
        [
            "csv record 2, column `id`: invalid digit found in string",
            "csv record 3: expected 3 cells, found 2",
        ]
    );
    assert!(errors[2].starts_with("csv record 4, column `score`"));
    assert!(!format!("{results:?}").contains("secret"), "{results:?}");
}

#[tokio::test]
async fn columns_without_a_name_are_numbered() {
    let csv = Csv {
        headers: false,
        ..Csv::default()
    };
    let mut rows = csv.read::<(u8, u8)>(&b"1,2\n3,x\n"[..]);
    rows.next().await.unwrap().unwrap();
    let CsvError::Record { record, column, .. } = rows.next().await.unwrap().unwrap_err() else {
        panic!("wrong error");
    };
    assert_eq!((record, column.as_deref()), (2, Some("2")));
}

#[tokio::test]
async fn missing_columns_and_text_that_is_not_utf8_are_errors() {
    let mut rows = Csv::default().read::<Row>(&b"id,score\n1,2\n"[..]);
    let error = rows.next().await.unwrap().unwrap_err().to_string();
    assert_eq!(error, "csv record 1: missing field `name`");

    let mut rows = Csv::default().read::<Row>(&b"id,name,score\n1,\xff,2\n2,b,\n"[..]);
    let error = rows.next().await.unwrap().unwrap_err().to_string();
    assert!(error.starts_with("csv record 1, column `name`"), "{error}");
    assert_eq!(rows.next().await.unwrap().unwrap().id, 2);
}

#[tokio::test]
async fn flexible_allows_uneven_records() {
    let csv = Csv {
        flexible: true,
        ..Csv::default()
    };
    let rows = cells(&csv, "a,b\n1\n1,2,3\n").await;
    assert_eq!(rows, [vec!["1"], vec!["1", "2", "3"]]);
}

#[tokio::test]
async fn a_failed_read_is_an_error_and_then_the_end() {
    let input = Pieces::failing("id,name,score\n1,a,\n2,b");
    let mut rows = Csv::default().read::<Row>(input);
    assert_eq!(rows.next().await.unwrap().unwrap().id, 1);
    let error = rows.next().await.unwrap().unwrap_err();
    assert!(matches!(error, CsvError::Io { record: 2, .. }), "{error}");
    assert!(rows.next().await.is_none());
}

#[tokio::test]
async fn a_missing_closing_quote_cannot_use_up_memory() {
    let taken = Arc::default();
    let input = Endless {
        chunk: b"\"never closed ".to_vec(),
        taken: Arc::clone(&taken),
    };
    let csv = Csv {
        headers: false,
        max_record_bytes: 100_000,
        ..Csv::default()
    };
    let mut rows = csv.read::<Vec<String>>(input);
    let error = rows.next().await.unwrap().unwrap_err();
    assert!(
        matches!(
            error,
            CsvError::TooLarge {
                record: 1,
                limit: 100_000
            }
        ),
        "{error}"
    );
    assert!(rows.next().await.is_none());
    assert!(taken.load(Ordering::SeqCst) < 200_000);
}

#[tokio::test]
async fn the_limit_is_per_record_not_for_the_whole_input() {
    let csv = Csv {
        headers: false,
        max_record_bytes: 20_000,
        ..Csv::default()
    };
    let input = format!("{}\n", "x".repeat(19_999)).repeat(20);
    for step in [777, 100_000] {
        let rows = csv.read::<Vec<String>>(Pieces::new(&input, step));
        assert_eq!(rows.try_collect::<Vec<_>>().await.unwrap().len(), 20);
    }
}

#[tokio::test]
async fn batches_hand_back_what_came_before_an_error() {
    let input = "n\n1\n2\n3\nx\n5\n";
    let rows = Csv::default().read::<(u32,)>(input.as_bytes());
    let mut batches = rows.try_chunks(2);
    assert_eq!(batches.next().await.unwrap().unwrap(), [(1,), (2,)]);
    let error = batches.next().await.unwrap().unwrap_err();
    assert_eq!(error.0, [(3,)]);
    assert!(matches!(error.1, CsvError::Record { record: 4, .. }));
    assert_eq!(batches.next().await.unwrap().unwrap(), [(5,)]);
}

#[tokio::test]
async fn contradicting_options_are_refused_by_name() {
    let same = Csv {
        delimiter: b'"',
        ..Csv::default()
    };
    let line_break = Csv {
        comment: Some(b'\n'),
        ..Csv::default()
    };
    for (csv, message) in [
        (same, "invalid csv format: delimiter and quote are the same"),
        (
            line_break,
            "invalid csv format: comment cannot be a line break",
        ),
    ] {
        let mut rows = csv.read::<Row>(&b"id\n1\n"[..]);
        assert_eq!(rows.next().await.unwrap().unwrap_err().to_string(), message);
        assert!(rows.next().await.is_none());
        let error = csv.writer(Vec::new()).err().unwrap();
        assert_eq!(error.to_string(), message);
    }
}

#[tokio::test]
async fn formulas_are_defused_only_on_request() {
    let row = (
        "=HYPERLINK(\"http://evil\",\"x\")",
        "+1+cmd|' /C calc'!A0",
        "@SUM(A1)",
        "\t=1+1",
        "-5",
        -5.5,
        "a=b",
        "\u{feff}=1+1",
    );
    let plain = encode(&Csv::default(), &[row]).await;
    assert!(plain.starts_with("\"=HYPERLINK"), "{plain}");

    let csv = Csv {
        escape_formulas: true,
        delimiter: b';',
        headers: false,
        ..Csv::default()
    };
    let encoded = encode(&csv, &[row]).await;
    let read = cells(&csv, &encoded).await.remove(0);
    let expected = [
        "'=HYPERLINK(\"http://evil\",\"x\")",
        "'+1+cmd|' /C calc'!A0",
        "'@SUM(A1)",
        "'\t=1+1",
        "-5",
        "-5.5",
        "a=b",
        // Programs drop the mark if the cell comes to the start of a file.
        "'\u{feff}=1+1",
    ];
    assert_eq!(read, expected);

    // The header row can come from data too, and is written once.
    let rows = [super_row("=1"), super_row("ok")];
    let safe = Csv {
        escape_formulas: true,
        ..Csv::default()
    };
    assert_eq!(encode(&safe, &rows).await, "id,name,score\n1,'=1,\n1,ok,\n");
}

fn super_row(name: &str) -> Row {
    row(1, name, None)
}

#[tokio::test]
async fn a_file_appears_only_when_finished() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("export.csv");
    std::fs::write(&path, "old").unwrap();
    let csv = Csv::default();

    // Enough to have been written out before the end.
    let mut writer = csv.write_file(&path).await.unwrap();
    for id in 0..20_000 {
        writer.write(&row(id, "name", None)).await.unwrap();
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(names(directory.path()).len(), 2);
    drop(writer);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(names(directory.path()), ["export.csv"]);

    let mut writer = csv.write_file(&path).await.unwrap();
    writer.write(&row(1, "new", None)).await.unwrap();
    writer.finish().await.unwrap();
    assert_eq!(names(directory.path()), ["export.csv"]);
    let rows: Vec<Row> = csv
        .read_file(&path)
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(rows, [row(1, "new", None)]);
}

#[cfg(unix)]
#[tokio::test]
async fn replacing_a_file_keeps_its_permissions_and_links() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let (real, link) = (directory.path().join("real"), directory.path().join("link"));
    std::fs::write(&real, "old").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let mut writer = Csv::default().write_file(&link).await.unwrap();
    writer.write(&("a",)).await.unwrap();
    writer.finish().await.unwrap();
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "a\n");
    assert!(link.is_symlink());
    let mode = std::fs::metadata(&real).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn a_failed_record_never_replaces_a_good_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("export.csv");
    std::fs::write(&path, "old").unwrap();
    let mut writer = Csv::default().write_file(&path).await.unwrap();
    writer.write(&vec!["a", "b"]).await.unwrap();
    let error = writer.write(&vec!["a"]).await.unwrap_err().to_string();
    assert_eq!(error, "csv record 2: expected 2 cells, found 1");
    assert!(matches!(writer.finish().await, Err(CsvError::Failed)));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    assert_eq!(names(directory.path()), ["export.csv"]);

    let missing = directory.path().join("missing/export.csv");
    let error = Csv::default().write_file(&missing).await.err().unwrap();
    assert!(error.to_string().contains("missing/export.csv"), "{error}");
    let error = Csv::default().read_file::<Row>(&missing).await.err();
    assert!(matches!(error, Some(CsvError::File { .. })));
}

#[tokio::test]
async fn a_full_destination_is_reported() {
    let mut writer = Csv::default().writer(Full { room: 5000 }).unwrap();
    writer.write(&("x".repeat(6000),)).await.unwrap();
    let error = writer.finish().await.err().unwrap();
    assert!(matches!(error, CsvError::Io { record: 1, .. }), "{error}");
}
