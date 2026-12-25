#[cfg(test)]
mod store;

/// Stored audience of a live post. Deletion markers have no audience.
#[derive(Clone, Copy, Debug)]
pub enum Audience {
    Public,
    Unlisted,
    Followers,
    Direct,
    Limited,
}

/// Facts for one authenticated reader and one post at read time.
/// Use internal account IDs and effective membership permissions.
/// A recipient row counts even when the recipient is silent.
#[derive(Clone, Copy, Debug)]
pub struct Reader {
    pub account_id: i64,
    pub explicit_recipient: bool,
    pub active_follow: bool,
    pub blocked_either_way: bool,
    pub read_followers_only: bool,
    pub read_direct: bool,
}

/// Evaluate an active post after checking account restrictions and, for
/// authenticated requests, validating the acting membership and scopes.
/// Reserve None for anonymous requests. Never downgrade a denied reader.
pub fn can_read(author_id: i64, audience: Audience, reader: Option<Reader>) -> bool {
    let Some(reader) = reader else {
        return matches!(audience, Audience::Public | Audience::Unlisted);
    };
    if reader.blocked_either_way {
        return false;
    }
    let addressed = reader.account_id == author_id || reader.explicit_recipient;
    match audience {
        Audience::Public | Audience::Unlisted => true,
        Audience::Followers => reader.read_followers_only && (addressed || reader.active_follow),
        Audience::Direct | Audience::Limited => reader.read_direct && addressed,
    }
}

pub(crate) struct Publication {
    pub attachments: Option<String>,
    pub poll: Option<String>,
    pub quoted: Option<i64>,
    pub policy: String,
    pub parent: Option<i64>,
    pub source: String,
    pub warning: String,
    pub sensitive: bool,
    pub language: Option<String>,
    pub audience: Audience,
    pub recipients: Vec<i64>,
}

pub(crate) async fn publish(
    instance: &crate::Instance,
    profile: &crate::verification::Profile,
    key: Option<&str>,
    post: &Publication,
) -> Result<serde_json::Value, sqlx::Error> {
    let digest = profile.digest.as_slice();
    let mut tx = instance.pool.begin().await?;
    crate::database::check_session(&mut tx, &instance.domain)
        .await
        .map_err(|e| sqlx::Error::Protocol(e.into()))?;
    let id: i64 = sqlx::query_scalar(
        "SELECT fedis.publish($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::text::jsonb,$13::text::jsonb)",
    )
    .bind(digest)
    .bind(key)
    .bind(&post.source)
    .bind(&post.warning)
    .bind(post.sensitive)
    .bind(&post.language)
    .bind(match post.audience {
        Audience::Public => "public",
        Audience::Unlisted => "unlisted",
        Audience::Followers => "followers",
        Audience::Direct => "direct",
        Audience::Limited => return Err(sqlx::Error::Protocol("invalid audience".into())),
    })
    .bind(&post.recipients)
    .bind(post.parent)
    .bind(post.quoted)
    .bind(&post.policy)
    .bind(&post.poll).bind(&post.attachments)
    .fetch_one(&mut *tx)
    .await?;
    // A retry can refer to an earlier post with different content. Only
    // expand it for readers, using the same access checks as GET.
    let result = if profile
        .scopes
        .iter()
        .any(|scope| matches!(scope.as_str(), "read" | "read:statuses"))
    {
        // The totals of an author change on commit. This answer includes the post.
        sqlx::query("SET CONSTRAINTS fedis.count_status IMMEDIATE")
            .execute(&mut *tx)
            .await?;
        let row = sqlx::query("SELECT * FROM fedis.status_lookup($1,$2)")
            .bind(id)
            .bind(digest)
            .fetch_one(&mut *tx)
            .await?;
        crate::statuses::render(&row, true, false)?.ok_or(sqlx::Error::RowNotFound)?
    } else {
        serde_json::json!({"id":id.to_string()})
    };
    tx.commit().await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Audience::*;

    #[test]
    fn current_access_to_alices_posts() {
        let alice = Reader {
            account_id: 1,
            explicit_recipient: false,
            active_follow: false,
            blocked_either_way: false,
            read_followers_only: true,
            read_direct: true,
        };
        let pending = Reader {
            account_id: 2,
            ..alice
        };
        let accepted = Reader {
            active_follow: true,
            ..pending
        };
        let carol = Reader {
            account_id: 3,
            ..alice
        };
        let recipient = Reader {
            explicit_recipient: true,
            ..carol
        };
        let open = [true, true, false, false, false];
        let followers = [true, true, true, false, false];
        let all = [true; 5];
        for (case, reader, expected) in [
            ("anonymous", None, open),
            ("Alice", Some(alice), all),
            ("pending Bob", Some(pending), open),
            ("accepted Bob", Some(accepted), followers),
            ("unrelated Carol", Some(carol), open),
            ("addressed Carol", Some(recipient), all),
            (
                "blocked recipient",
                Some(Reader {
                    blocked_either_way: true,
                    ..recipient
                }),
                [false; 5],
            ),
            (
                "blocked follower",
                Some(Reader {
                    blocked_either_way: true,
                    ..accepted
                }),
                [false; 5],
            ),
            (
                "restricted author",
                Some(Reader {
                    read_direct: false,
                    read_followers_only: false,
                    ..alice
                }),
                open,
            ),
            (
                "restricted follower",
                Some(Reader {
                    read_followers_only: false,
                    ..accepted
                }),
                open,
            ),
            (
                "no correspondence",
                Some(Reader {
                    read_direct: false,
                    ..recipient
                }),
                followers,
            ),
            (
                "no follower access",
                Some(Reader {
                    read_followers_only: false,
                    ..recipient
                }),
                [true, true, false, true, true],
            ),
        ] {
            let actual = [Public, Unlisted, Followers, Direct, Limited]
                .map(|audience| can_read(alice.account_id, audience, reader));
            assert_eq!(actual, expected, "{case}");
        }
    }
}
