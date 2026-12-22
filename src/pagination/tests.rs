use super::*;

fn id(n: i64) -> Cursor {
    Cursor::new(n).unwrap()
}

// Negative entries model candidates rejected by live permission checks.
async fn read(query: &str, data: &[i64]) -> Page<i64> {
    let request = Request::parse(query).unwrap();
    request
        .page(async |scan| {
            let mut rows: Vec<_> = data
                .iter()
                .map(|&n| (id(n.abs()), (n > 0).then_some(n)))
                .filter(|(key, _)| scan.contains(*key))
                .collect();
            rows.sort_by_key(|r| r.0);
            if !scan.ascending {
                rows.reverse();
            }
            rows.truncate(scan.limit);
            Ok::<_, ()>(rows)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn exclusive_bounds_and_deleted_cursor() {
    let data = [10, 20, 40, 50, 60, 70];
    for (query, expected) in [
        ("max_id=30", vec![20, 10]),
        ("since_id=30", vec![70, 60]),
        ("min_id=30", vec![50, 40]),
        ("min_id=30&max_id=50", vec![40]),
        ("min_id=10&since_id=40", vec![60, 50]),
        ("since_id=20&max_id=60", vec![50, 40]),
        ("min_id=50&max_id=40", vec![]),
    ] {
        assert_eq!(
            read(&format!("{query}&limit=2"), &data).await.items,
            expected
        );
    }
}

#[tokio::test]
async fn links_cross_filtered_batches_in_both_directions() {
    let data = [10, -20, -30, 40, -50, -60, 70, 80, -90];
    let first = read("limit=2", &data).await;
    assert_eq!(first.items, [80, 70]);
    let url = url::Url::parse("https://social.example/home?local=true").unwrap();
    assert_eq!(
        first.link(&url).unwrap(),
        r#"<https://social.example/home?local=true&limit=2&max_id=70>; rel="next", <https://social.example/home?local=true&limit=2&min_id=80>; rel="prev""#
    );
    let next = read("limit=2&max_id=70", &data).await;
    assert_eq!(next.items, [40, 10]);
    assert_eq!(read("limit=2&min_id=40", &data).await.items, first.items);
    assert_eq!(read("limit=2&min_id=10", &data).await.items, [70, 40]);
    let empty = read("max_id=10", &data).await;
    assert!(empty.items.is_empty() && empty.link(&url).is_none());
}

#[tokio::test]
async fn late_import_and_full_integer_precision() {
    let top = i64::MAX;
    let first = read("limit=1", &[top, top - 2]).await;
    let link = first
        .link(&url::Url::parse("https://social.example/home").unwrap())
        .unwrap();
    assert!(link.contains("max_id=9223372036854775807>"));
    let later = [top, top - 1, top - 2];
    assert!(
        read(&format!("since_id={top}"), &later)
            .await
            .items
            .is_empty()
    );
    assert_eq!(
        read(&format!("max_id={top}"), &later).await.items,
        [top - 1, top - 2]
    );
}

#[test]
fn rejects_invalid_cursors_and_limits() {
    for value in ["", "0", "01", "-1", "%2B1", "1.0", "9223372036854775808"] {
        assert!(Request::parse(&format!("min_id={value}")).is_none());
    }
    for query in [
        "max_id=1&max_id=2",
        "limit=0",
        "limit=41",
        "limit=2&limit=3",
    ] {
        assert!(Request::parse(query).is_none());
    }
}

#[tokio::test]
async fn all_filtered_stops_at_budget() {
    let mut calls = 0;
    let page = Request::parse("limit=1")
        .unwrap()
        .page(async |scan| {
            calls += 1;
            assert_eq!(scan.limit, 1);
            Ok::<_, ()>(vec![(id(1000 - calls), None::<i64>)])
        })
        .await
        .unwrap();
    assert_eq!(calls, MAX_BATCHES as i64);
    assert!(page.items.is_empty());
}

#[tokio::test]
async fn invalid_or_failed_refills_never_return_partial_results() {
    for batch in [vec![2, 2], vec![1, 2], vec![3], vec![2, 1, 1]] {
        let result = Request::parse("max_id=3&limit=2")
            .unwrap()
            .page(async |_| Ok::<_, ()>(batch.iter().map(|&n| (id(n), Some(n))).collect()))
            .await;
        assert!(matches!(result, Err(PageError::InvalidBatch)));
    }
    let result = Request::parse("limit=2")
        .unwrap()
        .page(async |scan| {
            if scan.below.is_some() {
                Err("unavailable")
            } else {
                Ok(vec![(id(3), Some(3)), (id(2), None)])
            }
        })
        .await;
    assert!(matches!(result, Err(PageError::Source("unavailable"))));
}
