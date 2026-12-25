//! Pagination as handlers see it.

use dayzero::types::{CursorParams, Page, PageParams};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Deserialize from text values, as query parameters are.
fn query<T: serde::de::DeserializeOwned>(pairs: &[(&str, &str)]) -> Result<T, String> {
    let pairs = pairs.iter().copied();
    let deserializer = serde::de::value::MapDeserializer::<_, serde::de::value::Error>::new(pairs);
    T::deserialize(deserializer).map_err(|error| error.to_string())
}

#[test]
fn page_parameters_have_defaults_and_limits() {
    let default: PageParams = query(&[]).unwrap();
    assert_eq!(
        (default.page(), default.limit(), default.offset()),
        (1, 20, 0)
    );
    let empty: PageParams = query(&[("page", ""), ("size", "")]).unwrap();
    assert_eq!(empty, default);
    let largest: PageParams = query(&[("page", "3"), ("size", "100")]).unwrap();
    assert_eq!((largest.limit(), largest.offset()), (100, 200));
    let custom: PageParams<500, 50> = query(&[("page", "2")]).unwrap();
    assert_eq!((custom.limit(), custom.offset()), (50, 50));
    // A default above the maximum cannot break the limit.
    assert_eq!(query::<PageParams<10>>(&[]).unwrap().limit(), 10);

    for size in ["0", "101", "-1", "ten", "1.5", "99999999999999999999"] {
        let error = query::<PageParams>(&[("size", size)]).unwrap_err();
        assert_eq!(error, "size must be from 1 to 100", "{size}");
    }
    let error = query::<PageParams>(&[("page", "0")]).unwrap_err();
    assert_eq!(error, "page must be from 1 to 4294967295");
}

#[test]
fn parameters_also_work_flattened_into_a_larger_query() {
    #[derive(Deserialize)]
    struct Search {
        q: String,
        #[serde(flatten)]
        page: PageParams,
    }
    let search: Search = query(&[("q", "tea"), ("page", "4"), ("size", "5")]).unwrap();
    assert_eq!((search.q.as_str(), search.page.offset()), ("tea", 15));
}

#[test]
fn offsets_never_overflow() {
    let params = PageParams::<{ u32::MAX }>::new(u32::MAX, u32::MAX);
    assert_eq!(params.offset(), i64::MAX as u64);
    assert_eq!(Page::numbered(vec![1], &params, u64::MAX).items, [1]);
}

#[test]
fn numbered_pages_know_whether_more_follow() {
    let more = |page, items: usize, total| {
        Page::numbered(vec![0; items], &PageParams::<100>::new(page, 10), total).has_more
    };
    assert!(more(1, 10, 11));
    assert!(!more(1, 10, 10));
    assert!(!more(2, 1, 11));
    assert!(!more(1, 0, 0));
    // Asked for a page past the end.
    assert!(!more(9, 0, 11));

    let page = Page::numbered(vec!["a"], &PageParams::<100>::default(), 1).map(str::len);
    let expected = json!({"items": [1], "has_more": false, "total": 1});
    assert_eq!(serde_json::to_value(page).unwrap(), expected);
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct After {
    created: String,
    id: i64,
}

type Params = CursorParams<After, 3, 3>;

fn list(params: &Params, table: &[i64]) -> Page<i64> {
    let after = params.cursor().map_or(0, |after| after.id);
    let rows = table.iter().copied().filter(|id| *id > after);
    let rows = rows.take(params.fetch_limit() as usize).collect();
    Page::from_cursor(rows, params, |id| After {
        created: "é & ?/+".into(),
        id: *id,
    })
}

#[test]
fn following_cursors_visits_every_item_once() {
    for length in [0, 1, 3, 4, 6, 7] {
        let table: Vec<i64> = (1..=length).collect();
        let (mut seen, mut params) = (Vec::new(), Params::default());
        loop {
            let page = list(&params, &table);
            assert_eq!(page.has_more, page.next_cursor.is_some());
            seen.extend(page.items);
            let Some(next) = page.next_cursor else { break };
            assert!(next.bytes().all(|byte| byte.is_ascii_alphanumeric()));
            params = query(&[("cursor", &next)]).unwrap();
        }
        assert_eq!(seen, table);
    }
}

#[test]
fn a_changed_cursor_is_an_error_not_the_first_page() {
    let good = list(&Params::default(), &[1, 2, 3, 4]).next_cursor.unwrap();
    let hex = |json: &str| json.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let wrong_type = hex(r#"{"created": "x", "id": "1 OR 1=1"}"#);
    for bad in [&good[1..], &good[2..], "zz", "é", "+1", &wrong_type] {
        let error = query::<Params>(&[("cursor", bad)]).unwrap_err();
        assert_eq!(error, "cursor is not valid, start again without one");
    }
    assert_eq!(query::<Params>(&[("cursor", "")]).unwrap().cursor(), None);
}

/// Through the extractor handlers really use.
#[cfg(feature = "axum")]
#[test]
fn both_kinds_work_as_axum_query_parameters() {
    use axum::extract::Query;

    let uri = |query: &str| format!("/notes?{query}").parse().unwrap();
    let Query(page) = Query::<PageParams>::try_from_uri(&uri("page=2&size=30")).unwrap();
    assert_eq!((page.limit(), page.offset()), (30, 30));

    let next = list(&Params::default(), &[1, 2, 3, 4]).next_cursor.unwrap();
    let query = format!("cursor={next}&size=2");
    let Query(params) = Query::<Params>::try_from_uri(&uri(&query)).unwrap();
    assert_eq!(params.cursor().unwrap().id, 3);
    assert_eq!(params.fetch_limit(), 3);

    let error = Query::<PageParams>::try_from_uri(&uri("size=101")).unwrap_err();
    assert_eq!(error.status(), 400);
    assert!(error.body_text().contains("size must be from 1 to 100"));
}
