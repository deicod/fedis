//! Requests of people whose alerts wait, and the policy that decides who waits

use super::*;
use axum::response::Result;

const LIMIT: i64 = 40;
/// Decide about this many requests at once at most.
const MANY: usize = 256;
const INVALID: Status = Status::UNPROCESSABLE_ENTITY;
const ACTIONS: [&str; 3] = ["accept", "filter", "drop"];
/// The rules in both versions. Version 1 does not know limited accounts.
const RULES: [&str; 6] = [
    "not_following",
    "not_followers",
    "new_accounts",
    "private_mentions",
    "bots",
    "limited_accounts",
];
/// Everything else is true, also a text such as "true" in a form.
const FALSE: [&str; 5] = ["", "0", "f", "false", "off"];

async fn run(
    instance: &Instance,
    headers: &HeaderMap,
    op: &str,
    opts: Value,
    raw: &str,
) -> Result<Response> {
    Ok(execute(instance, headers, op, opts, raw)
        .await
        .map_err(error)?)
}

/// The fields of a command. Rails accepts them in the address as well.
fn fields(
    raw: Option<String>,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Vec<(String, Value)>, Status> {
    let pairs = |raw: &[u8]| {
        url::form_urlencoded::parse(raw)
            .map(|(key, value)| (key.trim_end_matches("[]").to_owned(), json!(value)))
            .collect::<Vec<_>>()
    };
    let mut found = pairs(raw.unwrap_or_default().as_bytes());
    if body.is_empty() {
        return Ok(found);
    }
    let media = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase());
    match media.as_deref() {
        Some("application/json") => {
            let Ok(Value::Object(all)) = serde_json::from_slice(body) else {
                return Err(BAD);
            };
            for (key, value) in all {
                match value {
                    Value::Array(values) => {
                        found.extend(values.into_iter().map(|value| (key.clone(), value)));
                    }
                    value => found.push((key, value)),
                }
            }
        }
        Some("application/x-www-form-urlencoded") => found.extend(pairs(body)),
        _ => return Err(Status::UNSUPPORTED_MEDIA_TYPE),
    }
    Ok(found)
}

fn number(value: &Value) -> Option<i64> {
    match value {
        Value::String(text) => decimal(text).ok(),
        value => value.as_i64(),
    }
    .filter(|id| *id > 0)
}

pub(super) async fn list(
    State(i): State<Instance>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
) -> Result<Response> {
    let raw = q.unwrap_or_default();
    let mut opts = json!({"limit": LIMIT});
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match key.as_ref() {
            "limit" => {
                opts["limit"] = json!(decimal(&value).map_err(error)?.clamp(1, 2 * LIMIT));
            }
            "max_id" | "min_id" | "since_id" => {
                opts[key.as_ref()] = json!(decimal(&value).map_err(error)?);
            }
            _ => (),
        }
    }
    run(&i, &h, "request:list", opts, &raw).await
}

pub(super) async fn merged(State(i): State<Instance>, h: HeaderMap) -> Result<Response> {
    run(&i, &h, "request:merged", json!({}), "").await
}

async fn one(i: Instance, h: HeaderMap, id: String, op: &str) -> Result<Response> {
    let id = decimal(&id).map_err(|_| error(Status::NOT_FOUND))?;
    run(&i, &h, op, json!({"ids":[id],"one":true}), "").await
}

pub(super) async fn show(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response> {
    one(i, h, id, "request:show").await
}

pub(super) async fn accept(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response> {
    one(i, h, id, "request:accept").await
}

pub(super) async fn dismiss(
    State(i): State<Instance>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response> {
    one(i, h, id, "request:dismiss").await
}

/// Requests that are gone are left out, as in the reference.
async fn many(
    i: Instance,
    h: HeaderMap,
    q: Option<String>,
    body: Bytes,
    op: &str,
) -> Result<Response> {
    let fields = fields(q, &h, &body).map_err(error)?;
    let ids: Vec<i64> = fields
        .iter()
        .filter(|(key, _)| key == "id")
        .filter_map(|(_, value)| number(value))
        .collect();
    if ids.len() > MANY {
        return Err(error(INVALID).into());
    }
    run(&i, &h, op, json!({"ids":ids}), "").await
}

pub(super) async fn accept_all(
    State(i): State<Instance>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Result<Response> {
    many(i, h, q, body, "request:accept").await
}

pub(super) async fn dismiss_all(
    State(i): State<Instance>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Result<Response> {
    many(i, h, q, body, "request:dismiss").await
}

pub(super) async fn policy(State(i): State<Instance>, h: HeaderMap) -> Result<Response> {
    run(&i, &h, "request:policy", json!({}), "").await
}

pub(super) async fn flags(State(i): State<Instance>, h: HeaderMap) -> Result<Response> {
    run(&i, &h, "request:flags", json!({}), "").await
}

/// Set what the fields name and leave the rest as it is. Other fields do not matter.
async fn set(
    i: Instance,
    h: HeaderMap,
    q: Option<String>,
    body: Bytes,
    op: &str,
    known: fn(&str, &Value) -> Option<Option<Value>>,
) -> Result<Response> {
    let mut patch = json!({});
    for (key, value) in fields(q, &h, &body).map_err(error)? {
        if let Some(value) = known(&key, &value) {
            patch[key] = value.ok_or_else(|| error(INVALID))?;
        }
    }
    run(&i, &h, op, patch, "").await
}

pub(super) async fn set_policy(
    State(i): State<Instance>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Result<Response> {
    set(i, h, q, body, "request:set_policy", |key, value| {
        let rule = key.strip_prefix("for_")?;
        let valid = value.as_str().is_some_and(|text| ACTIONS.contains(&text));
        RULES.contains(&rule).then(|| valid.then(|| value.clone()))
    })
    .await
}

pub(super) async fn set_flags(
    State(i): State<Instance>,
    h: HeaderMap,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Result<Response> {
    set(i, h, q, body, "request:set_flags", |key, value| {
        let rule = key.strip_prefix("filter_")?;
        let text = match value {
            Value::String(text) => text.to_ascii_lowercase(),
            Value::Null => String::new(),
            value => value.to_string(),
        };
        RULES[..5]
            .contains(&rule)
            .then(|| Some(json!(!FALSE.contains(&text.as_str()))))
    })
    .await
}
