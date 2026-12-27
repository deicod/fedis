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
            Ok::<_, ()>(rows.into_iter().collect())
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
            Ok::<_, ()>([(id(1000 - calls), None::<i64>)].into_iter().collect())
        })
        .await
        .unwrap();
    assert_eq!(calls, MAX_BATCHES as i64);
    assert!(page.items.is_empty());
    // An empty page without links would end the list.
    assert_eq!(page.newest.zip(page.oldest), Some((id(992), id(992))));
}

// Negative entries stand for candidates that the source leaves out.
async fn window(query: &str, data: &[i64], calls: &mut Vec<usize>) -> Page<i64> {
    Request::parse(query)
        .unwrap()
        .page(async |scan| {
            calls.push(scan.span);
            let mut keys: Vec<_> = data
                .iter()
                .copied()
                .filter(|n| scan.contains(id(n.abs())))
                .collect();
            keys.sort_by_key(|n| if scan.ascending { n.abs() } else { -n.abs() });
            keys.truncate(scan.span);
            let more = keys.len() == scan.span;
            let mut rows: Vec<_> = keys
                .iter()
                .filter(|n| **n > 0)
                .take(scan.limit)
                .map(|&n| (id(n), Some(n)))
                .collect();
            if let Some(&last) = keys.last()
                && (last < 0 && more && rows.len() < scan.limit)
            {
                rows.push((id(-last), None));
            }
            Ok::<_, ()>(Batch {
                rows,
                more: Some(more),
            })
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn windows_grow_and_lead_past_rejected_candidates() {
    let mut calls = vec![];
    let gap = |visible: &[i64], hidden: i64| -> Vec<i64> {
        let ends = visible.iter().copied();
        ends.chain((100..100 + hidden).map(|n| -n)).collect()
    };
    // A gap of 5,000 candidates between two posts takes a few windows.
    let data = gap(&[50, 9_000], 5_000);
    let page = window("limit=2", &data, &mut calls).await;
    assert_eq!(page.items, [9_000, 50]);
    assert_eq!(calls, [40, 160, 640, 2560, 4096]);
    assert_eq!(page.newest.zip(page.oldest), Some((id(9_000), id(50))));
    assert_eq!(
        window("limit=2&min_id=1", &data, &mut calls).await.items,
        page.items
    );
    // A longer one exceeds the budget. The page then goes on behind it.
    let data = gap(&[50, 40_000], 30_000);
    calls.clear();
    let page = window("limit=2", &data, &mut calls).await;
    assert_eq!(calls.len(), MAX_BATCHES);
    assert_eq!(
        (page.items.as_slice(), page.newest),
        (&[40_000][..], Some(id(40_000)))
    );
    let reached = page.oldest.unwrap();
    assert!((100..30_100 - 4096 * 4).contains(&reached.get()));
    let rest = window(
        &format!("limit=2&max_id={}", reached.get()),
        &data,
        &mut calls,
    )
    .await;
    assert_eq!(rest.items, [50]);
    let page = window("limit=2&min_id=50", &data, &mut calls).await;
    assert!(page.items.is_empty());
    let reached = page.newest.unwrap();
    assert_eq!(page.oldest, Some(reached));
    let rest = window(
        &format!("limit=2&min_id={}", reached.get()),
        &data,
        &mut calls,
    )
    .await;
    assert_eq!(rest.items, [40_000]);
    // Nothing visible follows, so the list ends.
    let end = window("limit=2", &gap(&[], 30), &mut calls).await;
    assert!(end.items.is_empty() && end.oldest.is_none());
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
                Ok([(id(3), Some(3)), (id(2), None)].into_iter().collect())
            }
        })
        .await;
    assert!(matches!(result, Err(PageError::Source("unavailable"))));
}

#[test]
fn staff_pages_have_the_size_of_the_reference() {
    for (query, expected) in [
        ("", Some(100)),
        ("limit=7", Some(7)),
        ("limit=200", Some(200)),
        ("limit=500", Some(200)),
        ("limit=0", None),
        ("limit=x", None),
        ("limit=1&limit=1", None),
    ] {
        let limit = Request::staff(query).map(|request| request.single().limit);
        assert_eq!(limit, expected, "{query}");
    }
    let scan = Request::staff("since_id=3&max_id=9").unwrap().single();
    assert_eq!(
        (scan.above, scan.below, scan.ascending),
        (Some(id(3)), Some(id(9)), false)
    );
    let scan = Request::staff("min_id=5&since_id=3").unwrap().single();
    assert_eq!((scan.above, scan.ascending), (Some(id(5)), true));
    for (query, ascending) in [("min_id=0", true), ("since_id=0", false)] {
        let scan = Request::staff(query).unwrap().single();
        assert_eq!((scan.above, scan.ascending), (None, ascending), "{query}");
        assert!(Request::parse(query).is_none());
    }
    for query in ["max_id=0", "min_id=-1", "min_id=0&min_id=0", "min_id=00"] {
        assert!(Request::staff(query).is_none(), "{query}");
    }
}
