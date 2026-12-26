use sqlx::PgConnection;
use std::collections::HashMap;

const ACTIONS: [&str; 18] = [
    "upload_media",
    "publish_public",
    "publish_unlisted",
    "edit_public",
    "edit_unlisted",
    "edit_profile",
    "manage_interactions",
    "submit_reports",
    "manage_notifications",
    "manage_follows",
    "manage_blocks",
    "read_followers_only",
    "read_direct",
    "send_direct",
    "invite",
    "manage_memberships",
    "transfer_ownership",
    "delete_account",
];

/// What a member may do, for display. Every request is still checked again.
pub(crate) fn effective(role: &str, exceptions: &HashMap<String, bool>) -> Vec<&'static str> {
    ACTIONS
        .into_iter()
        .filter(|action| evaluate(role, action, exceptions.get(*action).copied()))
        .collect()
}

/// Whether an exception for this action changes anything in this role. Nobody but
/// an owner can receive the powers of one.
pub(crate) fn adjustable(role: &str, action: &str) -> bool {
    evaluate(role, action, Some(true)) != evaluate(role, action, Some(false))
}

/// Check only the membership part of authorization. Supply authenticated user
/// and membership IDs and the resource's account. Scopes and resource rules
/// still apply, and a positive result must not be cached across requests.
pub async fn allows(
    connection: &mut PgConnection,
    user_id: i64,
    membership_id: i64,
    account_id: i64,
    action: &str,
) -> Result<bool, &'static str> {
    let inputs: Option<(String, Option<bool>)> =
        sqlx::query_as("SELECT role, allowed FROM fedis.permission_inputs($1, $2, $3, $4)")
            .bind(user_id)
            .bind(membership_id)
            .bind(account_id)
            .bind(action)
            .fetch_optional(connection)
            .await
            .map_err(|_| "membership lookup failed")?;
    Ok(inputs.is_some_and(|(role, exception)| evaluate(&role, action, exception)))
}

fn evaluate(role: &str, action: &str, exception: Option<bool>) -> bool {
    if !matches!(role, "editor" | "manager" | "owner") {
        return false;
    }
    let default = match action {
        "upload_media" | "publish_public" | "publish_unlisted" | "edit_public"
        | "edit_unlisted" => true,
        "edit_profile"
        | "manage_interactions"
        | "submit_reports"
        | "manage_notifications"
        | "manage_follows"
        | "manage_blocks"
        | "read_followers_only"
        | "read_direct"
        | "send_direct" => matches!(role, "manager" | "owner"),
        "invite" | "manage_memberships" | "transfer_ownership" | "delete_account" => {
            return role == "owner" && exception != Some(false);
        }
        _ => return false,
    };
    exception.unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jo_and_sam() {
        for (role, action, exception, expected) in [
            ("editor", "publish_public", None, true),
            ("editor", "edit_profile", Some(true), true),
            ("editor", "edit_profile", None, false),
            ("editor", "read_direct", None, false),
            ("manager", "read_direct", Some(false), false),
            ("manager", "read_direct", None, true),
            ("manager", "manage_follows", None, true),
            ("manager", "read_followers_only", None, true),
            ("manager", "send_direct", None, true),
            ("owner", "upload_media", Some(false), false),
            ("staff", "publish_public", Some(true), false),
            ("owner", "moderate_server", Some(true), false),
            ("owner", "read_credentials", None, false),
        ] {
            assert_eq!(
                evaluate(role, action, exception),
                expected,
                "{role} {action} {exception:?}"
            );
        }
        assert!(adjustable("editor", "read_direct") && !adjustable("owner", "moderate_server"));
    }

    #[test]
    fn effective_permissions_follow_role_and_exceptions() {
        assert_eq!(effective("owner", &HashMap::new()), ACTIONS);
        assert_eq!(effective("manager", &HashMap::new()), ACTIONS[..14]);
        assert_eq!(effective("editor", &HashMap::new()), ACTIONS[..5]);
        let exceptions = [
            ("upload_media", false),
            ("edit_profile", true),
            ("invite", true),
        ]
        .map(|(action, allowed)| (action.to_owned(), allowed))
        .into();
        assert_eq!(effective("editor", &exceptions), ACTIONS[1..6]);
        assert!(effective("staff", &exceptions).is_empty());
    }

    #[test]
    fn exceptions_cannot_grant_ownership_powers() {
        for action in [
            "invite",
            "manage_memberships",
            "transfer_ownership",
            "delete_account",
        ] {
            for exception in [None, Some(true), Some(false)] {
                assert!(!evaluate("editor", action, exception));
                assert!(!evaluate("manager", action, exception));
                assert_eq!(
                    evaluate("owner", action, exception),
                    exception != Some(false)
                );
            }
            assert!(adjustable("owner", action));
            assert!(!adjustable("editor", action) && !adjustable("manager", action));
        }
    }
}
