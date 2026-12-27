use super::*;
use axum::extract::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    r#type: String,
    #[serde(default, deserialize_with = "filled")]
    report_id: Option<String>,
    user_id: Option<String>,
    confirm_profiles: Option<String>,
    decision_id: Option<String>,
    text: Option<String>,
    // From the reference. Fedis has no presets and sends no email about a decision.
    #[serde(default, deserialize_with = "filled")]
    warning_preset_id: Option<String>,
    send_email_notification: Option<serde::de::IgnoredAny>,
}

/// The reference takes an empty ID for a missing one.
fn filled<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(input)?.filter(|id| !id.is_empty()))
}

fn parse(headers: &HeaderMap, body: &[u8]) -> Option<Action> {
    let media = headers
        .get(header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim();
    if media.eq_ignore_ascii_case("application/json") {
        return (body.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{'))
            .then(|| serde_json::from_slice(body).ok())?;
    }
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return None;
    }
    let mut fields = json!({});
    for (key, value) in url::form_urlencoded::parse(body) {
        if fields.get(key.as_ref()).is_some() || value.contains('\u{fffd}') {
            return None;
        }
        fields[key.as_ref()] = Value::String(value.into_owned());
    }
    serde_json::from_value(fields).ok()
}

/// The newest decision about the profile that somebody has read, or 0. Without a
/// case it tells whether a decision still fits and makes repeating a request safe.
fn last_decision(headers: &HeaderMap) -> Result<Option<i64>, Response> {
    let mut values = headers.get_all("x-last-decision").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let value = value.to_str().ok().and_then(|value| match value {
        "0" => Some(0),
        id => status_id(id),
    });
    value
        .filter(|_| values.next().is_none())
        .map(Some)
        .ok_or_else(|| error(StatusCode::BAD_REQUEST))
}

/// A decision about the state of a case that somebody has read is its next
/// revision. Without a revision the case can have changed meanwhile.
fn taken(id: i64, expected: Option<i64>) -> Result<Value, Response> {
    match (id, expected) {
        (0, _) => Err(error(StatusCode::CONFLICT)),
        (id, None) => Ok(json!({"id":id.to_string()})),
        (id, Some(revision)) => Ok(json!({"id":id.to_string(),"revision":revision + 1})),
    }
}

pub(crate) async fn apply(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let input = parse(&headers, &body);
    let revision = super::reports::expected(&headers)?;
    let last = last_decision(&headers)?;
    let profile =
        verification::profile(&instance, headers, &["admin:write", "admin:write:accounts"]).await?;
    let missing = || error(StatusCode::NOT_FOUND);
    let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
    let subject = status_id(&id).ok_or_else(missing)?;
    let input = input.ok_or_else(invalid)?;
    let parse_id = |s: &str| status_id(s).ok_or_else(invalid);
    let report = input.report_id.as_deref().map(parse_id).transpose()?;
    let reversal = input.decision_id.as_deref().map(parse_id).transpose()?;
    // A case has a revision of its own, and nobody can lift a decision twice.
    if (report.is_none() && revision.is_some())
        || (last.is_some() && (report.is_some() || reversal.is_some()))
    {
        return Err(invalid());
    }
    let person = input.user_id.as_deref().map(parse_id).transpose()?;
    let confirmed = input
        .confirm_profiles
        .as_deref()
        .map(|list| list.split(',').map(parse_id).collect::<Result<Vec<_>, _>>())
        .transpose()?;
    let text = input.text.unwrap_or_default();
    if text.contains('\0') || text.chars().count() > 1000 {
        return Err(invalid());
    }
    let freeze = input.r#type == "disable";
    match input.r#type.as_str() {
        "disable" if reversal.is_none() && (person.is_some() || confirmed.is_none()) => (),
        _ if person.is_some() || confirmed.is_some() => return Err(invalid()),
        "none" | "silence" | "sensitive" | "suspend" if reversal.is_none() => (),
        "reverse" if reversal.is_some() && report.is_none() && text.is_empty() => (),
        _ => return Err(invalid()),
    }
    if input.warning_preset_id.is_some() {
        return Err(missing());
    }
    let unavailable = || error(StatusCode::SERVICE_UNAVAILABLE);
    let operation = async {
        let mut tx = instance.pool.begin().await.map_err(|_| unavailable())?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|_| unavailable())?;
        let result = if freeze {
            let (decision, profiles) = sqlx::query_as::<_, (Option<i64>, Option<Vec<i64>>)>(
                "SELECT decision,profiles FROM fedis.freeze_login($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(profile.digest.as_slice())
            .bind(subject)
            .bind(person)
            .bind(report)
            .bind(text)
            .bind(confirmed)
            .bind(revision.or(last))
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(missing)?;
            match (decision, profiles, person) {
                (Some(id), ..) => taken(id, revision)?,
                (None, Some(profiles), Some(person)) => {
                    json!({"user_id":person.to_string(),"profiles":profiles.iter().map(i64::to_string).collect::<Vec<_>>()})
                }
                // Nobody has named a login, and the profile leaves open which one is meant.
                _ => return Err(invalid()),
            }
        } else {
            let decision = sqlx::query_scalar::<_, Option<i64>>(
                "SELECT fedis.account_action($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(profile.digest.as_slice())
            .bind(subject)
            .bind(input.r#type)
            .bind(report)
            .bind(text)
            .bind(reversal)
            .bind(revision.or(last))
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(missing)?;
            taken(decision, revision)?
        };
        tx.commit().await.map_err(|_| unavailable())?;
        Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
    };
    tokio::time::timeout(Duration::from_secs(3), operation)
        .await
        .map_err(|_| unavailable())?
}

/// Remove a single post, cover its media or take either back.
pub(crate) async fn apply_to_post(
    State(instance): State<Instance>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let input = parse(&headers, &body);
    let expected = super::reports::expected(&headers)?;
    let profile =
        verification::profile(&instance, headers, &["admin:write", "admin:write:accounts"]).await?;
    let missing = || error(StatusCode::NOT_FOUND);
    let invalid = || error(StatusCode::UNPROCESSABLE_ENTITY);
    let post = status_id(&id).ok_or_else(missing)?;
    let input = input.ok_or_else(invalid)?;
    let parse_id = |s: &str| status_id(s).ok_or_else(invalid);
    let report = input.report_id.as_deref().map(parse_id).transpose()?;
    if report.is_none() && expected.is_some() {
        return Err(invalid());
    }
    let reversal = input.decision_id.as_deref().map(parse_id).transpose()?;
    let text = input.text.unwrap_or_default();
    let fits = match input.r#type.as_str() {
        "delete" | "mark_as_sensitive" => reversal.is_none(),
        "reverse" => reversal.is_some() && report.is_none() && text.is_empty(),
        _ => false,
    };
    if !fits
        || input.user_id.is_some()
        || input.confirm_profiles.is_some()
        || input.warning_preset_id.is_some()
        || input.send_email_notification.is_some()
        || text.contains('\0')
        || text.chars().count() > 1000
    {
        return Err(invalid());
    }
    let unavailable = |_| error(StatusCode::SERVICE_UNAVAILABLE);
    let operation = async {
        let mut tx = instance.pool.begin().await.map_err(unavailable)?;
        crate::database::check_session(&mut tx, &instance.domain)
            .await
            .map_err(|_| error(StatusCode::SERVICE_UNAVAILABLE))?;
        let decision =
            sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.post_action($1,$2,$3,$4,$5,$6,$7)")
                .bind(profile.digest.as_slice())
                .bind(post)
                .bind(input.r#type)
                .bind(report)
                .bind(text)
                .bind(reversal)
                .bind(expected)
                .fetch_one(&mut *tx)
                .await
                .map_err(unavailable)?
                .ok_or_else(missing)?;
        let result = taken(decision, expected)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
    };
    tokio::time::timeout(Duration::from_secs(3), operation)
        .await
        .map_err(|_| error(StatusCode::SERVICE_UNAVAILABLE))?
}
