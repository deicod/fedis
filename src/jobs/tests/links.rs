//! How the text of a local post becomes HTML
use super::*;
use crate::tracking::short_link;

const HTML: &str = "SELECT fedis.text_html($1,NULL)";

/// What an escaped text says
fn plain(html: &str) -> String {
    html.replace("<br>", "\n")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

/// Accept only the elements and attributes that Fedis writes, and return the
/// text between them.
fn text_of(html: &str) -> Result<String, &'static str> {
    let inner = html
        .strip_prefix("<p>")
        .and_then(|rest| rest.strip_suffix("</p>"))
        .ok_or("paragraph")?;
    let mut open = vec![];
    let mut text = String::new();
    let mut rest = inner;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let (tag, after) = rest[start + 1..].split_once('>').ok_or("open tag")?;
        rest = after;
        if tag == "br" {
            text.push_str("<br>");
        } else if let Some(name) = tag.strip_prefix('/') {
            (open.pop() == Some(name)).then_some(()).ok_or("nesting")?;
        } else {
            let (name, mut attributes) = tag.split_once(' ').unwrap_or((tag, ""));
            open.push(name);
            let mut names = vec![];
            while !attributes.is_empty() {
                let (attribute, tail) = attributes.split_once("=\"").ok_or("attribute")?;
                let (value, tail) = tail.split_once('"').ok_or("value")?;
                attributes = tail.strip_prefix(' ').unwrap_or(tail);
                names.push(attribute);
                let web = ["http://", "https://"]
                    .iter()
                    .any(|scheme| value.to_lowercase().starts_with(scheme));
                if attribute == "href" && !web || value.contains(['<', '\n', '\'']) {
                    return Err("target");
                }
            }
            let known: &[&[&str]] = match name {
                "a" => &[
                    &["href", "target", "rel", "translate"],
                    &["href", "class", "rel"],
                ],
                "span" => &[&["class"], &[]],
                _ => return Err("element"),
            };
            known.contains(&&names[..]).then_some(()).ok_or("names")?;
        }
    }
    text.push_str(rest);
    if !open.is_empty() || text.replace("<br>", "").contains(['<', '>', '"', '\'']) {
        return Err("text");
    }
    Ok(plain(&text))
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn text_becomes_html() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, _pool) = setup().await?;
    let tag = |shown: &str, address: &str| {
        format!(
            r#"<a href="https://one.test/tags/{address}" class="mention hashtag" rel="tag">#<span>{shown}</span></a>"#
        )
    };
    // [[address]] stands for a link. The first group matches the formatter
    // of Mastodon v5.0.4, the second one differs on purpose.
    for (text, expected) in [
        (
            "a < b & \"c\" > 'd'",
            "a &lt; b &amp; &quot;c&quot; &gt; &#39;d&#39;",
        ),
        ("a\r\n\nb\rc", "a<br><br>b<br>c"),
        (
            "see https://example.com/ now",
            "see [[https://example.com/]] now",
        ),
        (
            "http://example.com/a, https://example.com/b; x",
            "[[http://example.com/a]], [[https://example.com/b]]; x",
        ),
        (
            "https://example.com/a!? https://example.com/b...",
            "[[https://example.com/a]]!? [[https://example.com/b]]...",
        ),
        (
            "https://example.com. https://example.com: x",
            "[[https://example.com]]. [[https://example.com]]: x",
        ),
        (
            "(https://en.wikipedia.org/wiki/Diaspora_(software))",
            "([[https://en.wikipedia.org/wiki/Diaspora_(software)]])",
        ),
        (
            "https://example.com/a(b https://example.com/a)b",
            "[[https://example.com/a(b]] [[https://example.com/a]])b",
        ),
        (
            "[x](https://example.com/a[1]) https://example.com/{id}",
            "[x]([[https://example.com/a[1]]]) [[https://example.com/{id}]]",
        ),
        (
            "\"https://example.com/a\" <https://example.com/b>",
            "&quot;[[https://example.com/a]]&quot; &lt;[[https://example.com/b]]&gt;",
        ),
        (
            "'https://example.com/it's' https://example.com/' x='1",
            "&#39;[[https://example.com/it's]]&#39; [[https://example.com/]]&#39; x=&#39;1",
        ),
        (
            "https://example.com/?a=1&b=2&amp;c=%20#d",
            "[[https://example.com/?a=1&b=2&amp;c=%20#d]]",
        ),
        (
            "https://example.com?a=1 https://example.com#b https://example.com/c=",
            "[[https://example.com?a=1]] [[https://example.com#b]] [[https://example.com/c=]]",
        ),
        (
            "https://нэт.москва https://nic.みんな/ https://हिन्दी.com/हिन्दी",
            "[[https://нэт.москва]] [[https://nic.みんな/]] [[https://हिन्दी.com/हिन्दी]]",
        ),
        (
            "詳細はhttps://example.org/日本。「https://example.org/」",
            "詳細は[[https://example.org/日本]]。「[[https://example.org/]]」",
        ),
        (
            "https://example.com:8080/x https://example.com./x",
            "[[https://example.com:8080/x]] [[https://example.com./x]]",
        ),
        (
            "https://web.archive.org/web/2020/https://example.com/#a/@b",
            "[[https://web.archive.org/web/2020/https://example.com/#a/@b]]",
        ),
        (
            "https://www.example.com/this-is-a-url-longer-than-the-text",
            "[[https://www.example.com/this-is-a-url-longer-than-the-text]]",
        ),
        (
            "https://example.com:99999/ http://localhost:3000/ http://127.0.0.1/",
            "https://example.com:99999/ http://localhost:3000/ http://127.0.0.1/",
        ),
        (
            "https://user:name@example.com/ https://-a.example.com/ https://example.com-",
            "https://user:name@example.com/ https://-a.example.com/ https://example.com-",
        ),
        (
            "example.com ftp://example.com/ xhttps://example.com/",
            "example.com ftp://example.com/ xhttps://example.com/",
        ),
        (
            "javascript:alert(1) javascript://example.com/%0aalert(1) data:text/html,x",
            "javascript:alert(1) javascript://example.com/%0aalert(1) data:text/html,x",
        ),
        (
            "#1 a#b ##c #_ &#39; @alice",
            "#1 a#b ##c #_ &amp;#39; @alice",
        ),
        // The rest of the text always stays outside of the link.
        (
            "https://example.com/a\"b https://example.com/<b>x</b>",
            "[[https://example.com/a]]&quot;b [[https://example.com/]]&lt;b&gt;x&lt;/b&gt;",
        ),
        (
            "https://example.com/\" onclick=\"x `https://example.com/a`",
            "[[https://example.com/]]&quot; onclick=&quot;x `[[https://example.com/a]]`",
        ),
        (
            "https://example.com/a\\b https://example.com?",
            "[[https://example.com/a]]\\b [[https://example.com]]?",
        ),
        (
            "https://example.com/a\u{202e}b https://example.com/a\u{200b}b",
            "[[https://example.com/a]]\u{202e}b [[https://example.com/a]]\u{200b}b",
        ),
        // Nothing hides where a link leads.
        (
            "https://example.com@example.org/ https://example.com:x",
            "https://example.com@example.org/ https://example.com:x",
        ),
        (
            "HTTPS://EXAMPLE.COM/A https://xn--fiqs8s.xn--fiqs8s/",
            "[[HTTPS://EXAMPLE.COM/A]] [[https://xn--fiqs8s.xn--fiqs8s/]]",
        ),
    ] {
        let mut expected = expected.to_owned();
        while let Some((before, rest)) = expected.split_once("[[") {
            let end = rest.find("]]").unwrap();
            let end = end + rest[end..].bytes().take_while(|&c| c == b']').count() - 2;
            expected = format!("{before}{}{}", short_link(&rest[..end]), &rest[end + 2..]);
        }
        let html: String = sqlx::query_scalar(HTML)
            .bind(text)
            .fetch_one(&mut admin)
            .await?;
        assert_eq!(html, format!("<p>{expected}</p>"), "{text}");
        assert_eq!(
            text_of(&html).as_deref(),
            Ok(plain(
                &text
                    .replace("\r\n", "\n")
                    .replace('\r', "\n")
                    .replace('&', "&amp;")
            )
            .as_str())
        );
    }
    // Only what Fedis recognizes as a hashtag becomes one.
    let html: String = sqlx::query_scalar(HTML)
        .bind("#Straße (#a_b) #a-b, ＃日本 #cafe\u{301} https://example.com/#no #a_²")
        .fetch_one(&mut admin)
        .await?;
    assert_eq!(
        html,
        format!(
            "<p>{} ({}) {}-b, {} {} {} #a_²</p>",
            tag("Straße", "strasse"),
            tag("a_b", "a_b"),
            tag("a", "a"),
            tag("日本", "%E6%97%A5%E6%9C%AC"),
            tag("cafe\u{301}", "caf%C3%A9"),
            short_link("https://example.com/#no"),
        )
    );

    // Whatever the text, only known elements appear and nothing gets lost.
    let words = [
        "https://",
        "HTTP://",
        " https://example.com/",
        "(http://a.b/",
        "example.com",
        "a.b",
        "/",
        "?",
        "#",
        "&",
        "\"",
        "'",
        "<",
        ">",
        "=",
        " ",
        "\n",
        "@",
        "alice",
        "(",
        ")",
        "[",
        "]",
        ".",
        ":",
        "80",
        "%22",
        "&quot;",
        "&#39;",
        "\\",
        "`",
        "é",
        "日本",
        "\u{301}",
        "\u{202e}",
        "-",
        "_",
        "onclick=",
        "</a>",
        "<a href=\"",
        "javascript:",
        "\u{3000}",
    ];
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let texts: Vec<String> = (0..4000)
        .map(|n| {
            (0..2 + n % 24)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    words[(seed >> 8) as usize % words.len()]
                })
                .collect()
        })
        .collect();
    let pages: Vec<String> = sqlx::query_scalar(
        "SELECT fedis.text_html(body,NULL) FROM unnest($1::text[]) WITH ORDINALITY t(body,n) ORDER BY n",
    )
    .bind(&texts)
    .fetch_all(&mut admin)
    .await?;
    assert!(pages.iter().filter(|html| html.contains("<a ")).count() > 1000);
    for (text, html) in texts.iter().zip(&pages) {
        assert_eq!(text_of(html).as_ref(), Ok(text), "{html}");
    }

    // The longest texts stay complete, quick and small enough to deliver.
    for unit in [
        "#a ",
        "http://a.bc ",
        "https://a.bc/((((",
        "@a.b-c ",
        "&",
        "https://a.b.c.d.e.f_ ",
    ] {
        let text: String = unit.chars().cycle().take(5000).collect();
        let start = std::time::Instant::now();
        let html: String = sqlx::query_scalar(HTML)
            .bind(&text)
            .fetch_one(&mut admin)
            .await?;
        assert!(start.elapsed() < Duration::from_secs(1), "{unit}");
        assert!(html.len() < 128 * 1024, "{unit}: {}", html.len());
        assert!(html.matches("<a ").count() <= 256);
        assert_eq!(text_of(&html), Ok(text));
    }
    for (length, links) in [(4096, 1), (4097, 0)] {
        // Text without a link is escaped as well.
        let text = format!("{:&<1$}a", "https://example.com/?'", length - 1);
        let html: String = sqlx::query_scalar(HTML)
            .bind(&text)
            .fetch_one(&mut admin)
            .await?;
        assert_eq!(html.matches("<a ").count(), links);
        assert_eq!(text_of(&html), Ok(text));
    }
    Ok(())
}

/// An edit locks the post before the job that looks up its names. A finished
/// lookup gives way at once, and links never overwrite a newer text.
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn edits_go_first() -> Result<(), sqlx::Error> {
    let (cluster, mut admin, pool) = setup().await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (70001,'https://one.test/users/alice');
         INSERT INTO fedis.accounts(id,kind,username) VALUES (70001,'local','alice');
         INSERT INTO fedis.users(email,state) VALUES('all@one.test','active');
         INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES(70001,1,'owner');
         INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            VALUES('app',sha256('app'),'app','{urn:ietf:wg:oauth:2.0:oob}','{read,write}');
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
                grant_generation,callback,scopes)
            SELECT sha256('alice'),sha256('code'),1,id,grant_generation,callbacks[1],scopes
            FROM fedis.oauth_applications WHERE client_id='app';",
    )
    .execute(&mut admin)
    .await?;
    let post: i64 = sqlx::query_scalar(
        "SELECT fedis.publish(sha256('alice'),NULL,'@bob@peer.test https://a.test/','',false,NULL,'public','{}')",
    )
    .fetch_one(&pool)
    .await?;
    let edit = "SELECT fedis.edit_status($1,sha256('alice'),$2)::jsonb->>'content'";
    let mut writer = connect(&cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    let mut writing = writer.begin().await?;
    let lookup = claim(&pool, "one.test", "expand", 1).await?.pop().unwrap();
    // The edit has locked the post but not reached the job yet.
    let mut early = connect(&cluster.primary()).await.unwrap();
    let mut held = early.begin().await?;
    sqlx::query("SELECT FROM fedis.posts WHERE id=$1 FOR UPDATE")
        .bind(post)
        .execute(&mut *held)
        .await?;
    let start = std::time::Instant::now();
    let refused = lookup
        .finish(&pool, "one.test", async |tx| {
            sqlx::query("SELECT fedis.finish_mention($1,$2,'bob@peer.test')")
                .bind(lookup.id)
                .bind(lookup.generation)
                .execute(&mut **tx)
                .await?;
            Ok(Some(0))
        })
        .await
        .unwrap_err();
    assert_eq!(
        refused
            .as_database_error()
            .and_then(|e| e.code())
            .as_deref(),
        Some("55P03")
    );
    assert!(start.elapsed() < Duration::from_millis(500));
    held.rollback().await?;

    // The version that an open edit archives gets its links as well.
    sqlx::raw_sql(
        "UPDATE fedis.posts SET content_html='<p>old</p>';
         INSERT INTO fedis.link_batches(author) VALUES(70001);
         INSERT INTO fedis.jobs(kind,work_id) VALUES('links',70001);",
    )
    .execute(&mut admin)
    .await?;
    let html: String = sqlx::query_scalar(edit)
        .bind(post)
        .bind("new https://b.test/")
        .fetch_one(&mut *writing)
        .await?;
    let new = format!("<p>new {}</p>", short_link("https://b.test/"));
    assert_eq!(html, new);
    let job = claim(&pool, "one.test", "links", 1).await?.pop().unwrap();
    let (done, _) = tokio::join!(
        job.finish(&pool, "one.test", async |tx| process_batch(
            "links", &job, tx
        )
        .await),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            writing.commit().await.unwrap();
        }
    );
    assert!(done?);
    let pages: Vec<String> = sqlx::query_scalar(
        "SELECT content_html FROM fedis.post_revisions UNION ALL SELECT content_html FROM fedis.posts",
    )
    .fetch_all(&mut admin)
    .await?;
    assert_eq!(
        pages,
        [
            format!("<p>@bob@peer.test {}</p>", short_link("https://a.test/")),
            new
        ]
    );
    Ok(())
}
