use super::*;

#[test]
fn directory_accounts_use_public_defaults_and_preserve_existing_fields() {
    let rows = directory::account_page(
        r#"[{"id":"65537","display_name":"Sam"},{"id":"131072","avatar":"https://one.test/a"}]"#,
    )
    .unwrap();
    assert_eq!(rows[0]["created_at"], "1970-01-01T00:00:00.001Z");
    assert_eq!(rows[0]["display_name"], "Sam");
    assert_eq!(rows[0]["avatar"], "");
    assert_eq!(rows[1]["avatar"], "https://one.test/a");
    assert_eq!(rows[1]["header"], "");
    assert_eq!(rows[1]["note"], "");
    assert!(directory::account_page(r#"[{"id":"bad"}]"#).is_none());
}

fn parse(q: &str) -> Result<Search, Error> {
    Search::parse(q, "Jo", "local.test", Some("Europe/Berlin"), 20, 0)
}

#[test]
fn positive_and_scope_rules() {
    for q in [
        "",
        "-cat",
        "-\"two words\"",
        "-#tag",
        "from:sam",
        "from:jo@other.test",
        "-from:me",
        "in:public has:poll",
        "-in:library cat",
        "in:library in:public",
    ] {
        assert_eq!(parse(q).err(), Some(Invalid));
    }
    for q in [
        "#日本語",
        "+\"Guten Tag\" -#Tag",
        "from:me -has:poll",
        "from:@JO@LOCAL.TEST",
        "in:library -cat",
        "in:library",
        "https://example.test/a :wave: 🙂",
    ] {
        parse(q).unwrap();
    }
}

#[test]
fn existing_author_tag_and_language_forms() {
    let search =
        parse("#cafe\u{301} from:@Alice.Smith-Jr@remote.test language:en-x-private").unwrap();
    assert!(matches!(&search.clauses[0].1, Predicate::Tag(tag) if tag=="café"));
    assert!(
        matches!(&search.clauses[1].1, Predicate::Author(name) if name=="alice.smith-jr@remote.test")
    );
    assert!(matches!(&search.clauses[2].1, Predicate::Language(lang) if lang=="en-x-private"));
}

#[test]
fn malformed_and_private() {
    for q in [
        "has:",
        "has:no",
        "is:no",
        "in:no",
        "during:2025-02-29",
        "before:0000-01-01",
        "after:1",
        "from:@",
        "from:x@@y",
        "from:alice.smith@local.test",
        "language:en-",
        "unknown:secret",
        "-",
        "#123",
        "--dog",
        "\"unterminated",
        "\" \"",
        "\"a\"b",
        "a\0b",
    ] {
        let error = parse(&format!("confidential {q}")).err().unwrap();
        assert_eq!(format!("{error:?}"), "Invalid");
    }
    let search=parse("\"confidential '); --\" #Private from:secret@remote.test language:fr has:media during:2026-03-29").unwrap();
    let mut sql = QueryBuilder::new("SELECT s.id FROM candidates s WHERE TRUE");
    search.append(&mut sql);
    let query = sql.sql();
    for secret in [
        "confidential",
        "Private",
        "secret",
        "fr",
        "media",
        "Europe",
        "2026",
    ] {
        assert!(!query.as_str().contains(secret));
    }
    assert!(query.as_str().ends_with("LIMIT $8 OFFSET $9"));
}

#[test]
fn budgets() {
    parse(&"é".repeat(512)).unwrap();
    parse(&"a ".repeat(16)).unwrap();
    for q in ["é".repeat(513), "a ".repeat(17)] {
        assert_eq!(parse(&q).err(), Some(TooLarge));
    }
    for (limit, offset) in [(0, 0), (41, 0), (20, 1001)] {
        assert_eq!(
            Search::parse("cat", "jo", "local.test", None, limit, offset).err(),
            Some(TooLarge)
        );
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Docker"]
async fn postgres_search() {
    let cluster = crate::support::Cluster::start(19);
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(cluster.primary())
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE SCHEMA fedis;
        CREATE TABLE fedis.post_tags(post_id bigint, tag text);
        INSERT INTO fedis.post_tags VALUES(1,'tag');
        CREATE FUNCTION fedis.tag_name(text) RETURNS text LANGUAGE sql AS 'SELECT lower($1)';
        CREATE VIEW candidates AS SELECT id, id=1 AS library, id=2 AS public_entry,
        to_tsvector('simple','Café schöne Häuser 東京') AS terms,
        'jo@local.test'::text AS author_handle, ARRAY['media','reply'] AS properties,
        NULL::text AS language, '2026-03-29 22:30:00+00'::timestamptz AS published_at
        FROM generate_series(1::bigint,3::bigint) id",
    )
    .execute(&pool)
    .await
    .unwrap();
    let executor = Executor::new(pool);
    let base = || QueryBuilder::new("SELECT s.id FROM candidates s WHERE TRUE");
    let permit = executor.slots.try_acquire().unwrap();
    assert_eq!(
        executor.ids(&parse("cat").unwrap(), base()).await,
        Err(Error::Busy)
    );
    drop(permit);
    let slow = QueryBuilder::new("SELECT s.id FROM candidates s, pg_sleep(5) WHERE TRUE");
    assert_eq!(
        executor.ids(&parse("Café").unwrap(), slow).await,
        Err(Unavailable)
    );
    for (q, ids) in [
        (
            "+Café \"schöne Häuser\" 東京 -cat #Tag from:me has:media is:reply -language:fr during:2026-03-30 before:2026-03-31 after:2026-03-29",
            vec![1],
        ),
        ("Café", vec![2, 1]),
        ("Café in:public", vec![2]),
        ("in:library -#Tag", vec![]),
        ("\"Häuser schöne\"", vec![]),
        ("Cafe", vec![]),
        ("Haus", vec![]),
        ("Café -東京", vec![]),
    ] {
        assert_eq!(executor.ids(&parse(q).unwrap(), base()).await.unwrap(), ids);
    }
    let utc = Search::parse(
        "from:me during:2026-03-29",
        "jo",
        "local.test",
        Some("invalid"),
        1,
        1,
    )
    .unwrap();
    assert_eq!(executor.ids(&utc, base()).await.unwrap(), vec![1]);
}
