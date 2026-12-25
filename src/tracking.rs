//! Clean local composition text before publication. For imported posts we
//! only see the escaped, tag-stripped text produced by fedis.note_html.
//! Never modify signed activities, object IDs, or delivery endpoints.
mod rules;

use linkify::{LinkFinder, LinkKind};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::sync::LazyLock;
use url::Url;

static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    !matches!(
        std::env::var("FEDIS_STRIP_TRACKING_PARAMS").as_deref(),
        Ok("false" | "0")
    )
});

pub(crate) fn source(text: &mut String) {
    if *ENABLED {
        clean_text(text, false);
    }
}

pub(crate) fn card(link: &str) -> Option<String> {
    if !*ENABLED {
        return None;
    }
    strip_url(link, false)
}

pub(crate) fn notification(payload: &str) -> serde_json::Result<String> {
    if !*ENABLED || !payload.contains('?') {
        return Ok(payload.to_owned());
    }
    let mut alert = serde_json::from_str(payload)?;
    filter(&mut alert);
    Ok(alert.to_string())
}

// Follow only known status containers in timelines, history, search and
// notifications. In particular, leave account and media metadata alone.
pub(crate) fn filter(value: &mut Value) {
    if !*ENABLED {
        return;
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(filter),
        Value::Object(obj) => {
            // The author of a post can also read its source as plain text.
            for (key, html) in [("content", true), ("text", false)] {
                if let Some(Value::String(text)) = obj.get_mut(key) {
                    clean_text(text, html);
                }
            }
            for key in ["reblog", "quote", "quoted_status", "status", "statuses"] {
                if let Some(item) = obj.get_mut(key) {
                    filter(item);
                }
            }
        }
        _ => {}
    }
}

// What fedis.short_link writes around the address of a link. Text from an
// author or another server never contains it, because < and > are escaped.
const BEFORE: &str = "<a href=\"";
const AFTER: &str = "\" target=\"_blank\" rel=\"nofollow noopener\" translate=\"no\">";
const END: &str = "</a>";

/// Write a link like fedis.short_link does.
pub(crate) fn short_link(url: &str) -> String {
    let rest = ["https://", "http://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme))
        .map_or(url, |rest| rest.strip_prefix("www.").unwrap_or(rest));
    let lead = &url[..url.len() - rest.len()];
    let mut places = rest.char_indices().map(|(i, _)| i).skip(30);
    let (shown, hidden) = match (places.next(), places.next()) {
        (Some(cut), Some(_)) => rest.split_at(cut),
        _ => (rest, ""),
    };
    let class = if hidden.is_empty() { "" } else { "ellipsis" };
    let [url, shown, hidden] = [url, shown, hidden].map(|part| {
        ENTITIES
            .iter()
            .fold(part.to_owned(), |text, (raw, name)| text.replace(raw, name))
    });
    format!(
        r#"{BEFORE}{url}{AFTER}<span class="invisible">{lead}</span><span class="{class}">{shown}</span><span class="invisible">{hidden}</span>{END}"#
    )
}

/// Escape in this order and undo it in reverse.
const ENTITIES: [(&str, &str); 5] = [
    ("&", "&amp;"),
    ("<", "&lt;"),
    (">", "&gt;"),
    ("\"", "&quot;"),
    ("'", "&#39;"),
];

// Keep byte offsets into the original text so boundaries such as &gt;
// end a link without rewriting the surrounding HTML or decoding markup.
fn link_text(text: &str, html: bool) -> std::borrow::Cow<'_, str> {
    let mut view = std::borrow::Cow::Borrowed(text);
    if html {
        // A link repeats its address in pieces. Leave only the target.
        let mut from = 0;
        while let Some(start) = view[from..].find(AFTER).map(|i| from + i)
            && let Some(end) = view[start..].find(END).map(|i| start + i + END.len())
        {
            view.to_mut()
                .replace_range(start..end, &" ".repeat(end - start));
            from = end;
        }
        for entity in ["&gt;", "&lt;", "&quot;", "&#39;", "&apos;"] {
            if view.contains(entity) {
                view = view.replace(entity, &" ".repeat(entity.len())).into();
            }
        }
    }
    view
}

fn clean_text(text: &mut String, html: bool) {
    if !text.contains('?') {
        return;
    }
    let view = link_text(text, html);
    let mut finder = LinkFinder::new();
    finder.kinds(&[LinkKind::Url]).url_must_have_scheme(false);
    let mut result = String::new();
    let mut copied = 0;
    let mut scanned = 0;
    let mut line = 0;
    let mut code = None;
    for link in finder.links(&view) {
        if link.start() < scanned {
            continue;
        }
        // Keep indented lines, inline code and fenced examples intact.
        let mut gap = &text[scanned..link.start()];
        if let Some(i) = gap.rfind(['\r', '\n']) {
            line = scanned + i + 1;
        }
        if html {
            if let Some(i) = gap.rfind("<br>") {
                line = line.max(scanned + i + 4);
            } else if line == 0 && text.starts_with("<p>") {
                line = 3;
            }
        }
        while let Some(i) = gap.find(['`', '~']) {
            let run = &gap[i..];
            let marker = run.as_bytes()[0] as char;
            gap = run.trim_start_matches(marker);
            let fence = &run[..run.len() - gap.len()];
            if code == Some(fence) {
                code = None;
            } else if code.is_none() && (marker == '`' || fence.len() >= 3) {
                code = Some(fence);
            }
        }
        // The target reaches to the next quote. Leave other links alone, since
        // people and hashtags are known by their whole address.
        scanned = link.end();
        let written = html && text[..link.start()].ends_with(BEFORE);
        let (start, end, target) = if written {
            let rest = &text[link.start()..];
            let target = rest.split('"').next().unwrap_or(rest);
            if !rest[target.len()..].starts_with(AFTER) {
                continue;
            }
            let Some(size) = rest.find(END) else {
                continue;
            };
            let end = link.start() + size + END.len();
            (link.start() - BEFORE.len(), end, target)
        } else {
            (link.start(), link.end(), link.as_str())
        };
        scanned = end;
        if code.is_some() || text[line..].starts_with("    ") || text[line..].starts_with('\t') {
            continue;
        }
        let clean = if written {
            let target = ENTITIES
                .iter()
                .rev()
                .fold(target.to_owned(), |text, (raw, name)| {
                    text.replace(name, raw)
                });
            strip_url(&target, false).map(|url| short_link(&url))
        } else {
            strip_url(target, html)
        };
        if let Some(clean) = clean {
            result.push_str(&text[copied..start]);
            result.push_str(&clean);
            copied = end;
        }
    }
    if copied != 0 {
        result.push_str(&text[copied..]);
        *text = result;
    }
}

// Parse the host only for rule selection. Re-serializing a parsed URL or
// its query pairs would change escapes, duplicate keys and empty fields.
fn strip_url(raw: &str, html: bool) -> Option<String> {
    let (base, rest) = raw.split_once('?')?;
    if base.contains('#') {
        return None;
    }
    let parsed = if base.contains("://") {
        Url::parse(base).ok()?
    } else {
        // LinkFinder also recognizes bare domains. Do not interpret an
        // opaque scheme such as mailto: as credentials on a web URL.
        let authority = base.split('/').next()?;
        if authority.contains('@') || !authority.contains('.') {
            return None;
        }
        Url::parse(&format!("https://{base}")).ok()?
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let site = rules::Rule::for_host(parsed.host_str()?);
    // Numeric ampersand references contain a # that is not a fragment.
    let normalized;
    let rest = if html && rest.contains("&#") {
        normalized = rest
            .replace("&#38;", "&amp;")
            .replace("&#x26;", "&amp;")
            .replace("&#X26;", "&amp;");
        normalized.as_str()
    } else {
        rest
    };
    let (query, fragment) = rest.split_at(rest.find('#').unwrap_or(rest.len()));
    let mut kept = String::new();
    let mut changed = false;
    let mut first = true;
    let mut has_value = false;
    for (index, field) in query.split('&').enumerate() {
        let pair = if html && index > 0 {
            field
                .strip_prefix("amp;")
                .or_else(|| field.strip_prefix("AMP;"))
                .unwrap_or(field)
        } else {
            field
        };
        // A semicolon may separate another, functional parameter.
        if !pair.is_empty() && !pair.contains(';') {
            let key = pair.split_once('=').map_or(pair, |(key, _)| key);
            let name = percent_decode_str(key)
                .decode_utf8_lossy()
                .to_ascii_lowercase();
            if rules::global(&name) || site.is_some_and(|s| s.tracks(&name)) {
                changed = true;
                continue;
            }
        }
        has_value |= !pair.is_empty();
        if first {
            kept.push_str(pair);
            first = false;
        } else {
            kept.push('&');
            kept.push_str(field);
        }
    }
    if !changed {
        return None;
    }
    if !has_value {
        Some(format!("{base}{fragment}"))
    } else {
        Some(format!("{base}?{kept}{fragment}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_query_bytes_and_fragments() {
        for (url, expected) in [
            (
                "https://news.de/a?at_medium=mastodon&at_campaign=x",
                "https://news.de/a",
            ),
            (
                "https://x.test/a?%75TM_source=x&id=1&&fbclid=y&id=%ff+%20&flag&#sec",
                "https://x.test/a?id=1&&id=%ff+%20&flag&#sec",
            ),
            ("https://x.test/?utm_x&", "https://x.test/"),
            (
                "https://x.test/?utm_x=a#q?utm_x=b",
                "https://x.test/#q?utm_x=b",
            ),
            (
                "HTTP://www.YouTube.com.:80/watch?v=a&SI=foo&t=42",
                "HTTP://www.YouTube.com.:80/watch?v=a&t=42",
            ),
            (
                "https://open.spotify.com/track/1?si=x&nd=1",
                "https://open.spotify.com/track/1",
            ),
            (
                "https://www.amazon.co.uk/dp/B?pf_rd_a=x&ref_=x&th=1",
                "https://www.amazon.co.uk/dp/B?th=1",
            ),
            (
                "https://www.facebook.com/a?__cft__%5B0%5D=1&id=2",
                "https://www.facebook.com/a?id=2",
            ),
        ] {
            assert_eq!(strip_url(url, false).as_deref(), Some(expected), "{url}");
        }
    }

    #[test]
    fn leaves_ambiguous_or_unrelated_links_alone() {
        for url in [
            "https://example.test/a?si=1&ref=2&t=3",
            "https://notyoutube.com/?si=x",
            "https://youtube.com.example.org/?si=x",
            "https://youtube.com@example.org/?si=x",
            "https://example.org\\@youtube.com/watch?v=x&si=functional",
            "https://amazon.foo.com/?ref=1",
            "https://google.co.com/search?q=a&ved=1",
            "https://example.test/?utm_source=x;id=5",
            "https://example.test/#/route?utm_source=x",
            "https://example.test/?",
            "ftp://example.test/?utm_source=x",
            "mailto:user@example.test?utm_source=x",
        ] {
            assert_eq!(strip_url(url, false), None, "{url}");
        }
    }

    #[test]
    fn links_in_prose_and_code() {
        let mut text = "🦊 (https://youtu.be/v?si=x&t=4), www.example.org/a?utm_x=1!\n`https://x.com/a?s=1` ```\nhttps://x.com/a?s=2\n``` https://x.com/a?s=3.".to_owned();
        clean_text(&mut text, false);
        assert_eq!(
            text,
            "🦊 (https://youtu.be/v?t=4), www.example.org/a!\n`https://x.com/a?s=1` ```\nhttps://x.com/a?s=2\n``` https://x.com/a."
        );
    }

    #[test]
    fn escaped_delimiters_and_indentation() {
        let mut text = "<p>&lt;https://youtu.be/v?si=x&#38;t=1&gt; &quot;https://example.org/?at_medium=m&quot;<br>    curl https://example.org/?utm_source=example</p>".to_owned();
        clean_text(&mut text, true);
        assert_eq!(
            text,
            "<p>&lt;https://youtu.be/v?t=1&gt; &quot;https://example.org/&quot;<br>    curl https://example.org/?utm_source=example</p>"
        );
    }

    #[test]
    fn written_links_keep_target_and_text_alike() {
        let long = "https://www.example.org/a/rather/long/way?id=1&utm_source=x&b=it's#c";
        let after = "https://www.example.org/a/rather/long/way?id=1&b=it's#c";
        let short = short_link("https://youtu.be/v?si=x");
        let named =
            r#"<a href="https://one.test/@b?utm_x=1" class="u-url mention">@<span>b</span></a>"#;
        let mut text = format!(
            "<p>{}, ` {named} https://youtu.be/v?si=y` {short}<br>`{short}` &quot;{}&quot; {named}</p>",
            short_link(long),
            short_link("http://a.test/")
        );
        clean_text(&mut text, true);
        assert_eq!(
            text,
            format!(
                "<p>{}, ` {named} https://youtu.be/v?si=y` {}<br>`{short}` &quot;{}&quot; {named}</p>",
                short_link(after),
                short_link("https://youtu.be/v"),
                short_link("http://a.test/")
            )
        );
        for (url, expected) in [
            (
                "https://www.example.org/a?b=1&c='2",
                r#"<a href="https://www.example.org/a?b=1&amp;c=&#39;2" target="_blank" rel="nofollow noopener" translate="no"><span class="invisible">https://www.</span><span class="">example.org/a?b=1&amp;c=&#39;2</span><span class="invisible"></span></a>"#,
            ),
            (
                "HTTP://ä.test/23456789012345678901234",
                r#"<a href="HTTP://ä.test/23456789012345678901234" target="_blank" rel="nofollow noopener" translate="no"><span class="invisible"></span><span class="ellipsis">HTTP://ä.test/2345678901234567</span><span class="invisible">8901234</span></a>"#,
            ),
        ] {
            assert_eq!(short_link(url), expected);
        }
        for length in [30, 31, 32] {
            let url = format!("https://{}", "é".repeat(length));
            assert_eq!(short_link(&url).contains("ellipsis"), length > 31);
        }
    }

    #[test]
    fn cleans_only_status_text_in_nested_results() {
        let uri = "https://youtu.be/a?si=share";
        let mut value = json!({"statuses":[{"reblog":{"quote":{"quoted_status":{
            "uri":uri,"content":"<p>https://youtu.be/a?si=share&amp;t=1&amp;list=x#here</p>",
            "account":{"note":uri}
        }}}}]});
        filter(&mut value);
        let post = &value["statuses"][0]["reblog"]["quote"]["quoted_status"];
        assert_eq!(
            post["content"],
            "<p>https://youtu.be/a?t=1&amp;list=x#here</p>"
        );
        assert_eq!(post["uri"], uri);
        assert_eq!(post["account"]["note"], uri);
    }
}
