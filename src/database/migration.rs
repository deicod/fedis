use sqlx::{
    Connection, PgConnection, SqlStr,
    migrate::{MigrateError, Migration, MigrationType, Migrator},
};

// Database-local key reserved for Fedis initialization.
const LOCK: &str = "SELECT pg_catalog.pg_advisory_xact_lock(1178944585, 1)";

#[derive(Debug)]
enum Binding {
    Matched,
    Conflict,
}

pub(super) async fn migrate(
    connection: &mut PgConnection,
    domain: &str,
) -> Result<(), &'static str> {
    match apply(connection, domain).await {
        Ok(Binding::Matched) => Ok(()),
        Ok(Binding::Conflict) => Err("FEDIS_DOMAIN conflicts with the stored instance domain"),
        Err(_) => Err("PostgreSQL migration failed"),
    }
}

async fn apply(connection: &mut PgConnection, domain: &str) -> Result<Binding, MigrateError> {
    let mut tx = connection.begin().await?;
    let result = apply_locked(&mut tx, domain).await;
    if matches!(result, Ok(Binding::Matched)) {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    result
}

pub(super) fn migrations() -> Vec<Migration> {
    vec![
        Migration::new(
            1,
            "instance".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0001_instance.sql")),
            false,
        ),
        Migration::new(
            2,
            "oauth applications".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0002_oauth_applications.sql")),
            false,
        ),
        Migration::new(
            3,
            "client enrollment".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0003_client_enrollment.sql")),
            false,
        ),
        Migration::new(
            4,
            "app tokens".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0004_app_tokens.sql")),
            false,
        ),
        Migration::new(
            5,
            "verify app token".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0005_verify_app_token.sql")),
            false,
        ),
        Migration::new(
            6,
            "revoke app token".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0006_revoke_app_token.sql")),
            false,
        ),
        Migration::new(
            7,
            "account ids".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0007_account_ids.sql")),
            false,
        ),
        Migration::new(
            8,
            "accounts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0008_accounts.sql")),
            false,
        ),
        Migration::new(
            9,
            "membership permissions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0009_membership_permissions.sql"
            )),
            false,
        ),
        Migration::new(
            10,
            "membership changes".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0010_membership_changes.sql")),
            false,
        ),
        Migration::new(
            11,
            "team invitations".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0011_team_invitations.sql")),
            false,
        ),
        Migration::new(
            12,
            "browser sessions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0012_browser_sessions.sql")),
            false,
        ),
        Migration::new(
            13,
            "passkeys".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0013_passkeys.sql")),
            false,
        ),
        Migration::new(
            14,
            "passwords".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0014_passwords.sql")),
            false,
        ),
        Migration::new(
            15,
            "totp".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0015_totp.sql")),
            false,
        ),
        Migration::new(
            16,
            "security keys".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0016_security_keys.sql")),
            false,
        ),
        Migration::new(
            17,
            "recovery".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0017_recovery.sql")),
            false,
        ),
        Migration::new(
            18,
            "authorization requests".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0018_authorizations.sql")),
            false,
        ),
        Migration::new(
            19,
            "consent".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0019_consent.sql")),
            false,
        ),
        Migration::new(
            20,
            "code exchange".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0020_code_exchange.sql")),
            false,
        ),
        Migration::new(
            21,
            "verify token".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0021_verify_token.sql")),
            false,
        ),
        Migration::new(
            22,
            "revocation".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0022_revocation.sql")),
            false,
        ),
        Migration::new(
            23,
            "replace passkey".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0023_replace_passkey.sql")),
            false,
        ),
        Migration::new(
            24,
            "local follows".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0024_local_follows.sql")),
            false,
        ),
        Migration::new(
            25,
            "relationship withdrawal".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0025_relationship_withdrawal.sql"
            )),
            false,
        ),
        Migration::new(
            26,
            "text posts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0026_text_posts.sql")),
            false,
        ),
        Migration::new(
            27,
            "jobs".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0027_jobs.sql")),
            false,
        ),
        Migration::new(
            28,
            "job leases".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0028_job_leases.sql")),
            false,
        ),
        Migration::new(
            29,
            "publish".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0029_publish.sql")),
            false,
        ),
        Migration::new(
            30,
            "status lookup".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0030_status_lookup.sql")),
            false,
        ),
        Migration::new(
            31,
            "status edits".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0031_status_edits.sql")),
            false,
        ),
        Migration::new(
            32,
            "status deletion".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0032_status_deletion.sql")),
            false,
        ),
        Migration::new(
            33,
            "webfinger".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0033_webfinger.sql")),
            false,
        ),
        Migration::new(
            34,
            "actor keys".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0034_actor_keys.sql")),
            false,
        ),
        Migration::new(
            35,
            "remote actors".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0035_remote_actors.sql")),
            false,
        ),
        Migration::new(
            36,
            "incoming signatures".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0036_incoming_signatures.sql"
            )),
            false,
        ),
        Migration::new(
            37,
            "inbox".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0037_inbox.sql")),
            false,
        ),
        Migration::new(
            38,
            "incoming_creates".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0038_incoming_creates.sql")),
            false,
        ),
        Migration::new(
            39,
            "expansion".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0039_expansion.sql")),
            false,
        ),
        Migration::new(
            40,
            "delivery".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0040_delivery.sql")),
            false,
        ),
        Migration::new(
            41,
            "delivery_target".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0041_delivery_target.sql")),
            false,
        ),
        Migration::new(
            42,
            "remote_follow".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0042_remote_follow.sql")),
            false,
        ),
        Migration::new(
            43,
            "incoming_follow".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0043_incoming_follow.sql")),
            false,
        ),
        Migration::new(
            44,
            "local_create".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0044_local_create.sql")),
            false,
        ),
        Migration::new(
            45,
            "remote_notes".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0045_remote_notes.sql")),
            false,
        ),
        Migration::new(
            46,
            "note_updates".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0046_note_updates.sql")),
            false,
        ),
        Migration::new(
            47,
            "note_deletes".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0047_note_deletes.sql")),
            false,
        ),
        Migration::new(
            48,
            "home_entries".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0048_home_entries.sql")),
            false,
        ),
        Migration::new(
            49,
            "home_page".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0049_home_page.sql")),
            false,
        ),
        Migration::new(
            50,
            "home_switch".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0050_home_switch.sql")),
            false,
        ),
        Migration::new(
            51,
            "feeds".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0051_feeds.sql")),
            false,
        ),
        Migration::new(
            52,
            "lists".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0052_lists.sql")),
            false,
        ),
        Migration::new(
            53,
            "hashtags".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0053_hashtags.sql")),
            false,
        ),
        Migration::new(
            54,
            "live batches".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0054_live_batches.sql")),
            false,
        ),
        Migration::new(
            55,
            "live readers".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0055_live_readers.sql")),
            false,
        ),
        Migration::new(
            56,
            "live views".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0056_live_views.sql")),
            false,
        ),
        Migration::new(
            57,
            "replies".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0057_replies.sql")),
            false,
        ),
        Migration::new(
            58,
            "interactions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0058_interactions.sql")),
            false,
        ),
        Migration::new(
            59,
            "boosts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0059_boosts.sql")),
            false,
        ),
        Migration::new(
            60,
            "quotes".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0060_quotes.sql")),
            false,
        ),
        Migration::new(
            61,
            "reactions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0061_reactions.sql")),
            false,
        ),
        Migration::new(
            62,
            "quote_exchange".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0062_quote_exchange.sql")),
            false,
        ),
        Migration::new(
            63,
            "polls".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0063_polls.sql")),
            false,
        ),
        Migration::new(
            64,
            "questions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0064_questions.sql")),
            false,
        ),
        Migration::new(
            65,
            "ballots exchange".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0065_ballots_exchange.sql")),
            false,
        ),
        Migration::new(
            66,
            "private media".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0066_private_media.sql")),
            false,
        ),
        Migration::new(
            67,
            "media uploads".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0067_media_uploads.sql")),
            false,
        ),
        Migration::new(
            68,
            "media publication".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0068_media_publication.sql")),
            false,
        ),
        Migration::new(
            69,
            "audio publication".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0069_audio.sql")),
            false,
        ),
        Migration::new(
            70,
            "video publication".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0070_video.sql")),
            false,
        ),
        Migration::new(
            71,
            "draft management".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0071_draft_management.sql")),
            false,
        ),
        Migration::new(
            72,
            "post media".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0072_post_media.sql")),
            false,
        ),
        Migration::new(
            73,
            "media reads".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0073_media_reads.sql")),
            false,
        ),
        Migration::new(
            74,
            "documents".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0074_documents.sql")),
            false,
        ),
        Migration::new(
            75,
            "remote cache".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0075_remote_cache.sql")),
            false,
        ),
        Migration::new(
            76,
            "media retirement".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0076_media_retirement.sql")),
            false,
        ),
        Migration::new(
            77,
            "post search".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0077_post_search.sql")),
            false,
        ),
        Migration::new(
            78,
            "search page".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0078_search_page.sql")),
            false,
        ),
        Migration::new(
            79,
            "directory".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0079_directory.sql")),
            false,
        ),
        Migration::new(
            80,
            "resolution".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0080_resolution.sql")),
            false,
        ),
        Migration::new(
            81,
            "search_api".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0081_search_api.sql")),
            false,
        ),
        Migration::new(
            82,
            "notifications".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0082_notifications.sql")),
            false,
        ),
        Migration::new(
            83,
            "notification_requests".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0083_notification_requests.sql"
            )),
            false,
        ),
        Migration::new(
            84,
            "individual_notifications".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0084_individual_notifications.sql"
            )),
            false,
        ),
        Migration::new(
            85,
            "grouped_notifications".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0085_grouped_notifications.sql"
            )),
            false,
        ),
        Migration::new(
            86,
            "live_notifications".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0086_live_notifications.sql")),
            false,
        ),
        Migration::new(
            87,
            "push_subscriptions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0087_push_subscriptions.sql")),
            false,
        ),
        Migration::new(
            88,
            "push_attempts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0088_push_attempts.sql")),
            false,
        ),
        Migration::new(
            89,
            "push_limits".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0089_push_limits.sql")),
            false,
        ),
        Migration::new(
            90,
            "staff".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0090_staff.sql")),
            false,
        ),
        Migration::new(
            91,
            "audit".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0091_audit.sql")),
            false,
        ),
        Migration::new(
            92,
            "reports".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0092_reports.sql")),
            false,
        ),
        Migration::new(
            93,
            "review".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0093_review.sql")),
            false,
        ),
        Migration::new(
            94,
            "flags".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0094_flags.sql")),
            false,
        ),
        Migration::new(
            95,
            "incoming flags".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0095_incoming_flags.sql")),
            false,
        ),
        Migration::new(
            96,
            "restrictions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0096_restrictions.sql")),
            false,
        ),
        Migration::new(
            97,
            "login_freezes".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0097_login_freezes.sql")),
            false,
        ),
        Migration::new(
            98,
            "profile suspension".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0098_profile_suspension.sql")),
            false,
        ),
        Migration::new(
            99,
            "appeals".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0099_appeals.sql")),
            false,
        ),
        Migration::new(
            100,
            "domain rules".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0100_domain_rules.sql")),
            false,
        ),
        Migration::new(
            101,
            "abuse limits".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0101_abuse.sql")),
            false,
        ),
        Migration::new(
            102,
            "incoming notes".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0102_incoming_notes.sql")),
            false,
        ),
        Migration::new(
            103,
            "administrators".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0103_administrators.sql")),
            false,
        ),
        Migration::new(
            104,
            "mail".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0104_mail.sql")),
            false,
        ),
        Migration::new(
            105,
            "credential account".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0105_credential_account.sql")),
            false,
        ),
        Migration::new(
            106,
            "public signup".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0106_public_signup.sql")),
            false,
        ),
        Migration::new(
            107,
            "status response".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0107_status_response.sql")),
            false,
        ),
        Migration::new(
            108,
            "profiles".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0108_profiles.sql")),
            false,
        ),
        Migration::new(
            109,
            "profile history".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0109_profile_history.sql")),
            false,
        ),
        Migration::new(
            110,
            "list reads".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0110_list_reads.sql")),
            false,
        ),
        Migration::new(
            111,
            "followed tags".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0111_followed_tags.sql")),
            false,
        ),
        Migration::new(
            112,
            "follow requests".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0112_follow_requests.sql")),
            false,
        ),
        Migration::new(
            113,
            "profile text".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0113_profile_text.sql")),
            false,
        ),
        Migration::new(
            114,
            "profile fields".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0114_profile_fields.sql")),
            false,
        ),
        Migration::new(
            115,
            "profile settings".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0115_profile_settings.sql")),
            false,
        ),
        Migration::new(
            116,
            "profile images".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0116_profile_images.sql")),
            false,
        ),
        Migration::new(
            117,
            "incoming responses".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0117_incoming_responses.sql")),
            false,
        ),
        Migration::new(
            118,
            "status profiles".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0118_status_profiles.sql")),
            false,
        ),
        Migration::new(
            119,
            "post limit".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0119_post_limit.sql")),
            false,
        ),
        Migration::new(
            120,
            "thread replies".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0120_thread_replies.sql")),
            false,
        ),
        Migration::new(
            121,
            "remote replies".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0121_remote_replies.sql")),
            false,
        ),
        Migration::new(
            122,
            "incoming activities".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0122_incoming_activities.sql"
            )),
            false,
        ),
        Migration::new(
            123,
            "public post reach".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0123_public_post_reach.sql")),
            false,
        ),
        Migration::new(
            124,
            "incoming boost originals".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0124_incoming_boost_originals.sql"
            )),
            false,
        ),
        Migration::new(
            125,
            "profile federation".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0125_profile_federation.sql")),
            false,
        ),
        Migration::new(
            126,
            "poll completion".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0126_poll_completion.sql")),
            false,
        ),
        Migration::new(
            127,
            "remote mentions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0127_remote_mentions.sql")),
            false,
        ),
        Migration::new(
            128,
            "quote exchange decisions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0128_quote_exchange_decisions.sql"
            )),
            false,
        ),
        Migration::new(
            129,
            "account profiles".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0129_account_profiles.sql")),
            false,
        ),
        Migration::new(
            130,
            "home original order".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0130_home_original_order.sql"
            )),
            false,
        ),
        Migration::new(
            131,
            "browser grants".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0131_browser_grants.sql")),
            false,
        ),
        Migration::new(
            132,
            "home lock order".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0132_home_lock_order.sql")),
            false,
        ),
        Migration::new(
            133,
            "image reads".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0133_image_reads.sql")),
            false,
        ),
        Migration::new(
            134,
            "lighter images".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0134_lighter_images.sql")),
            false,
        ),
        Migration::new(
            135,
            "profile answers".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0135_profile_answers.sql")),
            false,
        ),
        Migration::new(
            136,
            "profile parts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0136_profile_parts.sql")),
            false,
        ),
        Migration::new(
            137,
            "hidden boosts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0137_hidden_boosts.sql")),
            false,
        ),
        Migration::new(
            138,
            "outbox replies".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0138_outbox_replies.sql")),
            false,
        ),
        Migration::new(
            139,
            "author counts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0139_author_counts.sql")),
            false,
        ),
        Migration::new(
            140,
            "feed windows".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0140_feed_windows.sql")),
            false,
        ),
        Migration::new(
            141,
            "web addresses".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0141_web_addresses.sql")),
            false,
        ),
        Migration::new(
            142,
            "live deletions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0142_live_deletions.sql")),
            false,
        ),
        Migration::new(
            143,
            "local mentions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0143_local_mentions.sql")),
            false,
        ),
        Migration::new(
            144,
            "remote private mentions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0144_remote_private_mentions.sql"
            )),
            false,
        ),
        Migration::new(
            145,
            "remote post mentions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0145_remote_post_mentions.sql"
            )),
            false,
        ),
        Migration::new(
            146,
            "post links".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0146_post_links.sql")),
            false,
        ),
        Migration::new(
            147,
            "quote decisions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0147_quote_decisions.sql")),
            false,
        ),
        Migration::new(
            148,
            "complete edits".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0148_complete_edits.sql")),
            false,
        ),
        Migration::new(
            149,
            "relationships".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0149_relationships.sql")),
            false,
        ),
        Migration::new(
            150,
            "lock order".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0150_lock_order.sql")),
            false,
        ),
        Migration::new(
            151,
            "mutes".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0151_mutes.sql")),
            false,
        ),
        Migration::new(
            152,
            "inbox speed".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0152_inbox_speed.sql")),
            false,
        ),
        Migration::new(
            153,
            "blocked names".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0153_blocked_names.sql")),
            false,
        ),
        Migration::new(
            154,
            "alert requests".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0154_alert_requests.sql")),
            false,
        ),
        Migration::new(
            155,
            "find".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0155_find.sql")),
            false,
        ),
        Migration::new(
            156,
            "edit lists".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0156_edit_lists.sql")),
            false,
        ),
        Migration::new(
            157,
            "profile editor".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0157_profile_editor.sql")),
            false,
        ),
        Migration::new(
            158,
            "access".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0158_access.sql")),
            false,
        ),
        Migration::new(
            159,
            "confirm login".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0159_confirm_login.sql")),
            false,
        ),
        Migration::new(
            160,
            "team".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0160_team.sql")),
            false,
        ),
        Migration::new(
            161,
            "browser alerts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0161_browser_alerts.sql")),
            false,
        ),
        Migration::new(
            162,
            "staff bearers".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0162_staff_bearers.sql")),
            false,
        ),
        Migration::new(
            163,
            "instance settings".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0163_instance_settings.sql")),
            false,
        ),
        Migration::new(
            164,
            "browser reports".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0164_browser_reports.sql")),
            false,
        ),
        Migration::new(
            165,
            "report pages".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0165_report_pages.sql")),
            false,
        ),
        Migration::new(
            166,
            "post actions".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0166_post_actions.sql")),
            false,
        ),
        Migration::new(
            167,
            "staff accounts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0167_staff_accounts.sql")),
            false,
        ),
        Migration::new(
            168,
            "decided cases".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0168_decided_cases.sql")),
            false,
        ),
        Migration::new(
            169,
            "people".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0169_people.sql")),
            false,
        ),
        Migration::new(
            170,
            "appeal pages".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0170_appeal_pages.sql")),
            false,
        ),
        Migration::new(
            171,
            "warnings".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0171_warnings.sql")),
            false,
        ),
        Migration::new(
            172,
            "server rules".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0172_server_rules.sql")),
            false,
        ),
        Migration::new(
            173,
            "email domain blocks".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!(
                "../../migrations/0173_email_domain_blocks.sql"
            )),
            false,
        ),
        Migration::new(
            174,
            "action logs".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0174_action_logs.sql")),
            false,
        ),
        Migration::new(
            175,
            "staff alerts".into(),
            MigrationType::Simple,
            SqlStr::from_static(include_str!("../../migrations/0175_staff_alerts.sql")),
            false,
        ),
    ]
}

async fn stored_domain(connection: &mut PgConnection) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT domain FROM fedis.instance WHERE singleton")
        .fetch_optional(connection)
        .await
}

async fn apply_locked(
    connection: &mut PgConnection,
    domain: &str,
) -> Result<Binding, MigrateError> {
    sqlx::raw_sql(
        "SET TRANSACTION ISOLATION LEVEL READ COMMITTED;
         SET LOCAL search_path = pg_catalog, pg_temp;
         SET LOCAL lock_timeout = '2s';",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query(LOCK).execute(&mut *connection).await?;

    sqlx::query(
        "SELECT 1 FROM pg_namespace WHERE nspname = 'fedis'
         AND current_user = 'fedis_migrator' AND nspowner = current_user::regrole",
    )
    .fetch_one(&mut *connection)
    .await?;

    let exists: bool = sqlx::query_scalar("SELECT to_regclass('fedis.instance') IS NOT NULL")
        .fetch_one(&mut *connection)
        .await?;
    if exists
        && stored_domain(connection)
            .await?
            .is_some_and(|stored| stored != domain)
    {
        return Ok(Binding::Conflict);
    }

    let mut runner = Migrator::with_migrations(migrations());
    // The transaction lock covers history creation and stays held until
    // commit or rollback, so SQLx's session-level lock is unnecessary.
    runner.dangerous_set_table_name("fedis._sqlx_migrations");
    runner.set_locking(false);
    runner.run(&mut *connection).await?;

    sqlx::query(
        "INSERT INTO fedis.instance (domain) VALUES ($1) ON CONFLICT (singleton) DO NOTHING",
    )
    .bind(domain)
    .execute(&mut *connection)
    .await?;
    // A separate READ COMMITTED statement sees a concurrent winning insert.
    Ok(
        if stored_domain(connection).await?.as_deref() == Some(domain) {
            Binding::Matched
        } else {
            Binding::Conflict
        },
    )
}

#[cfg(all(test, unix))]
use crate::support;

#[cfg(all(test, unix))]
mod tests {
    use super::{LOCK, migrate, support::Cluster};
    use crate::database::connect;
    use sqlx::{Connection, PgConnection};
    use std::time::Duration;

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn private_media_ownership() {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await
            .unwrap();
        let mut owner = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        migrate(&mut owner, "one.test").await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO fedis.account_ids VALUES (65536,'https://one.test/a'),(65537,'https://one.test/b');
             INSERT INTO fedis.accounts VALUES (65536,'local','a'),(65537,'local','b');
             INSERT INTO fedis.users(email) VALUES ('a@one.test');
             INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES (65536,1,'editor'),(65537,1,'editor');
             INSERT INTO fedis.media(account_id,uploader) VALUES(65536,1);
             INSERT INTO fedis.media_files(object_key, media_id, version, rendition, byte_count, content_type)
                 VALUES ('s'||repeat('a',64),1,1,'input',7,'application/octet-stream');"
        ).execute(&mut admin).await.unwrap();
        for statement in [
            "INSERT INTO fedis.media(account_id,uploader) VALUES(65536,2)",
            "INSERT INTO fedis.media(account_id) VALUES(65536)",
            "UPDATE fedis.media_files SET rendition='full'",
            "UPDATE fedis.media_files SET object_key='../raw'",
            "UPDATE fedis.media SET state='ready'",
        ] {
            assert!(
                sqlx::query(statement).execute(&mut admin).await.is_err(),
                "{statement}"
            );
        }
        sqlx::raw_sql(
            "DELETE FROM fedis.account_memberships WHERE id=1;
             INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES (65536,1,'editor');"
        ).execute(&mut admin).await.unwrap();
        assert!(
            sqlx::query("UPDATE fedis.media SET uploader=3")
                .execute(&mut admin)
                .await
                .is_err()
        );
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT uploader IS NULL AND account_id=65536 AND state='processing' AND byte_count=7
             FROM fedis.media m JOIN fedis.media_files f ON (m.id,m.version)=(f.media_id,f.version)"
        ).fetch_one(&mut admin).await.unwrap());
    }

    async fn setup(cluster: &Cluster) -> PgConnection {
        let mut admin = connect(&cluster.primary()).await.unwrap();
        sqlx::raw_sql(
            "CREATE ROLE fedis_migrator LOGIN;
             CREATE ROLE fedis_operator NOLOGIN;
             CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
        )
        .execute(&mut admin)
        .await
        .unwrap();
        admin
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn upgrade_older_images() -> Result<(), sqlx::Error> {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await?;
        let mut conn = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let prior = super::migrations()
            .into_iter()
            .take(133)
            .collect::<Vec<_>>();
        let mut runner = sqlx::migrate::Migrator::with_migrations(prior);
        runner.dangerous_set_table_name("fedis._sqlx_migrations");
        runner.run(&mut conn).await.unwrap();
        // An avatar, a draft and its input, and the cache of the last release.
        sqlx::raw_sql(
            "INSERT INTO fedis.instance(domain) VALUES ('one.test');
             INSERT INTO fedis.account_ids VALUES (65536,'https://one.test/a');
             INSERT INTO fedis.accounts VALUES (65536,'local','a');
             INSERT INTO fedis.users(email) VALUES ('a@one.test');
             INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES (65536,1,'owner');
             INSERT INTO fedis.media(account_id,uploader,kind,state) VALUES(65536,1,'image','ready');
             UPDATE fedis.media SET uploader=NULL,profile_slot='avatar';
             INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type) VALUES
                 ('d'||repeat('1',64),1,1,'full',7,'image/png'),('d'||repeat('2',64),1,1,'preview',7,'image/png'),
                 ('s'||repeat('3',64),1,2,'input',7,'application/octet-stream');
             INSERT INTO fedis.remote_cache(source,ticket,state,expires,bytes,full_key,full_type,preview_key,preview_size) VALUES
                 ('a',NULL,'ready',now()+'1 day',9,'c'||repeat('1',64),'image/png','c'||repeat('2',64),4),
                 ('b',NULL,'ready',now()+'1 day',4,NULL,NULL,'c'||repeat('3',64),4),
                 ('c',NULL,'ready',now()+'1 day',5,'c'||repeat('4',64),'audio/wav',NULL,0),
                 ('d',NULL,'missing',now()+'1 day',0,NULL,NULL,NULL,0),
                 ('e',gen_random_uuid(),'pending',now()+'1 day',17825792,NULL,NULL,NULL,0);
             CREATE TEMP TABLE old_files AS SELECT * FROM fedis.media_files;
             CREATE TEMP TABLE old_cache AS SELECT * FROM fedis.remote_cache;",
        )
        .execute(&mut conn)
        .await?;
        migrate(&mut conn, "one.test").await.unwrap();
        for (check, expected) in [
            ("SELECT count(*) FROM (TABLE old_files EXCEPT TABLE fedis.media_files) x", 0),
            (
                "SELECT count(*) FROM old_cache o JOIN fedis.remote_cache c USING(source,state,expires,bytes)
                 WHERE (o.ticket,o.full_key,o.full_type,o.preview_key) IS NOT DISTINCT FROM
                       (c.ticket,c.full_key,c.full_type,c.preview_key)
                   AND c.preview_type IS NOT DISTINCT FROM CASE WHEN o.preview_size>0 THEN 'image/png' END",
                5,
            ),
            (
                "SELECT count(*) FROM fedis.cache_entry('b','https://a.test','https://a.test',true,1,false)
                 WHERE mime='image/png' AND byte_count=4",
                1,
            ),
            (
                "SELECT count(*) FROM fedis.actor_profile('https://one.test/a') p
                 WHERE p::jsonb->'icon'->>'mediaType'='image/png' AND p::jsonb->'image'='null'",
                1,
            ),
        ] {
            let found: i64 = sqlx::query_scalar(check).fetch_one(&mut conn).await?;
            assert_eq!(found, expected, "{check}");
        }
        for refused in [
            "UPDATE fedis.media_files SET content_type='text/html' WHERE rendition='full'",
            "UPDATE fedis.media_files SET content_type='image/gif' WHERE rendition='preview'",
            "UPDATE fedis.remote_cache SET preview_type='image/gif' WHERE source='b'",
            "UPDATE fedis.remote_cache SET preview_type=NULL WHERE source='b'",
        ] {
            assert!(sqlx::query(refused).execute(&mut conn).await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn upgrade_profile_parts() -> Result<(), sqlx::Error> {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await?;
        let mut conn = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let prior = super::migrations()
            .into_iter()
            .take(135)
            .collect::<Vec<_>>();
        let mut runner = sqlx::migrate::Migrator::with_migrations(prior);
        runner.dangerous_set_table_name("fedis._sqlx_migrations");
        runner.run(&mut conn).await.unwrap();
        // Post n of account a is https://one.test/n. The parent comes last.
        sqlx::raw_sql(
            "INSERT INTO fedis.instance(domain) VALUES ('one.test');
             INSERT INTO fedis.account_ids VALUES (65536,'https://one.test/a'),(65537,'https://peer.test/b');
             INSERT INTO fedis.accounts VALUES (65536,'local','a'),(65537,'remote','b');
             INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,
                 content_html,audience,boost_of_id,reply_to_uri)
             SELECT 70000+n,a,'https://one.test/'||n,'url',now(),now(),
                 CASE WHEN a=65536 AND boost IS NULL THEN 'x' END,CASE WHEN boost IS NULL THEN 'x' ELSE '' END,
                 'public',70000+boost,'https://one.test/'||parent
             FROM (VALUES (1,65536,NULL,NULL),(2,65536,NULL,1),(3,65536,NULL,2),(4,65537,NULL,1),
                 (5,65536,NULL,4),(6,65536,NULL,5),(7,65536,NULL,99),(8,65536,4,NULL),(9,65536,NULL,8),
                 (10,65536,NULL,NULL),(11,65536,NULL,10),(12,65537,NULL,NULL),(13,65537,NULL,12),
                 (14,65536,NULL,14)) v(n,a,boost,parent) ORDER BY n;
             UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,received_at=NULL,
                 source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id=70010;
             UPDATE fedis.posts SET version=2 WHERE id IN (70003,70013);
             INSERT INTO fedis.remote_documents VALUES
                 (70004,1,'[]'),(70012,1,'[{\"url\":\"https://peer.test/i\"}]'),(70013,1,'[{\"url\":\"https://peer.test/i\"}]');
             INSERT INTO fedis.users(email) VALUES ('a@one.test');
             INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES (65536,1,'owner');
             INSERT INTO fedis.media(account_id,uploader,kind,state) VALUES (65536,1,'image','ready');
             INSERT INTO fedis.post_media(post_id,revision,position,media_id,file_version) VALUES (70002,1,1,1,1),(70003,1,1,1,1);
             CREATE TEMP TABLE old_search AS SELECT * FROM fedis.post_search;
             CREATE TEMP TABLE old_jobs AS SELECT * FROM fedis.jobs;",
        )
        .execute(&mut conn)
        .await?;
        migrate(&mut conn, "one.test").await.unwrap();
        for (check, expected) in [
            ("answers_others IS NOT TRUE", vec![1, 2, 3, 8, 12, 13]),
            ("has_media", vec![2, 12]),
        ] {
            let found: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT id-70000 FROM fedis.posts WHERE deleted_at IS NULL AND {check} ORDER BY id"
            )))
            .fetch_all(&mut conn)
            .await?;
            assert_eq!(found, expected, "{check}");
        }
        let changed: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM (TABLE old_search EXCEPT TABLE fedis.post_search) x)
                  + (SELECT count(*) FROM (SELECT * FROM fedis.jobs WHERE kind<>'links' EXCEPT TABLE old_jobs) x)",
        )
        .fetch_one(&mut conn)
        .await?;
        assert_eq!(changed, 0);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn upgrade_author_counts() -> Result<(), sqlx::Error> {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await?;
        let mut conn = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let prior = super::migrations()
            .into_iter()
            .take(138)
            .collect::<Vec<_>>();
        let mut runner = sqlx::migrate::Migrator::with_migrations(prior);
        runner.dangerous_set_table_name("fedis._sqlx_migrations");
        runner.run(&mut conn).await.unwrap();
        // Alice has two public posts and a boost, Bob is remote, Carol has nothing.
        sqlx::raw_sql(
            "INSERT INTO fedis.instance(domain) VALUES ('one.test');
             INSERT INTO fedis.account_ids VALUES (65536,'https://one.test/a'),(65537,'https://peer.test/b'),
                 (65538,'https://one.test/c'),(65539,'https://one.test/d');
             INSERT INTO fedis.accounts VALUES (65536,'local','a'),(65537,'remote','b'),
                 (65538,'local','c'),(65539,'local','d');
             INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,
                 content_html,audience,boost_of_id)
             SELECT 70000+n,a,'https://one.test/'||n,'url',now(),now(),
                 CASE WHEN boost IS NULL AND a<>65537 THEN 'x' END,CASE WHEN boost IS NULL THEN 'x' ELSE '' END,
                 audience,70000+boost
             FROM (VALUES (1,65536,NULL,'public'),(2,65536,NULL,'public'),(3,65536,NULL,'public'),
                 (4,65536,NULL,'unlisted'),(5,65536,NULL,'followers'),(6,65537,NULL,'public'),
                 (7,65536,6,'public'),(8,65539,NULL,'public')) v(n,a,boost,audience) ORDER BY n;
             UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,received_at=NULL,
                 source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id=70003;
             INSERT INTO fedis.local_follows(follower,followed,active) VALUES
                 (65537,65536,true),(65539,65536,true),(65538,65536,false),(65536,65537,true);",
        )
        .execute(&mut conn)
        .await?;
        migrate(&mut conn, "one.test").await.unwrap();
        let counts: Vec<(i64, i64, i64, i64)> =
            sqlx::query_as("SELECT * FROM fedis.account_counts ORDER BY account_id")
                .fetch_all(&mut conn)
                .await?;
        assert_eq!(
            counts,
            [(65536, 2, 1, 3), (65538, 0, 0, 0), (65539, 0, 1, 1)]
        );
        let remote: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM fedis.posts WHERE local IS NOT TRUE")
                .fetch_all(&mut conn)
                .await?;
        assert_eq!(remote, [70006]);
        // Later changes continue from there, and a new account starts at zero.
        sqlx::raw_sql(
            "UPDATE fedis.local_follows SET active=true WHERE follower=65538;
             DELETE FROM fedis.local_follows WHERE follower=65537;
             INSERT INTO fedis.account_ids VALUES (65540,'https://one.test/e');
             INSERT INTO fedis.accounts VALUES (65540,'local','e');
             INSERT INTO fedis.local_follows(follower,followed,active) VALUES (65540,65539,true);",
        )
        .execute(&mut conn)
        .await?;
        crate::support::check_counts(&mut conn).await;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn upgrade_web_addresses() -> Result<(), sqlx::Error> {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await?;
        let mut conn = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let prior = super::migrations()
            .into_iter()
            .take(140)
            .collect::<Vec<_>>();
        let mut runner = sqlx::migrate::Migrator::with_migrations(prior);
        runner.dangerous_set_table_name("fedis._sqlx_migrations");
        runner.run(&mut conn).await.unwrap();
        // Alice changed the name since. Her post, her boost, a deleted post
        // and a post by somebody on another server
        sqlx::raw_sql(
            "INSERT INTO fedis.instance(domain) VALUES ('one.test');
             INSERT INTO fedis.account_ids VALUES (65536,'https://one.test/users/alice'),(65537,'https://peer.test/users/bob');
             INSERT INTO fedis.accounts VALUES (65536,'local','al'),(65537,'remote','bob');
             INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,source_text,
                 content_html,audience,boost_of_id)
             SELECT 70000+n,a,uri,uri,now(),now(),CASE WHEN boost IS NULL AND a=65536 THEN 'x' END,
                 CASE WHEN boost IS NULL THEN 'x' ELSE '' END,'public',70000+boost
             FROM (VALUES (1,65536,'https://one.test/users/alice/statuses/70001',NULL),
                 (2,65536,'https://one.test/users/alice/statuses/70002',NULL),
                 (3,65537,'https://peer.test/users/bob/statuses/7',NULL),
                 (4,65536,'https://one.test/users/alice/statuses/70004/activity',3)) v(n,a,uri,boost) ORDER BY n;
             UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,received_at=NULL,
                 source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id=70002;",
        )
        .execute(&mut conn)
        .await?;
        let identities = "SELECT array_agg(object_uri ORDER BY id) FROM fedis.posts";
        let before: Vec<String> = sqlx::query_scalar(identities).fetch_one(&mut conn).await?;
        migrate(&mut conn, "one.test").await.unwrap();
        let after: Vec<String> = sqlx::query_scalar(identities).fetch_one(&mut conn).await?;
        assert_eq!(before, after);
        let pages: Vec<Option<String>> =
            sqlx::query_scalar("SELECT url FROM fedis.posts ORDER BY id")
                .fetch_all(&mut conn)
                .await?;
        assert_eq!(
            pages.iter().map(Option::as_deref).collect::<Vec<_>>(),
            [
                Some("https://one.test/@alice/70001"),
                None,
                Some("https://peer.test/users/bob/statuses/7"),
                Some("https://one.test/@alice/70004"),
            ]
        );
        Ok(())
    }

    /// Older posts get their links in batches that survive an interruption.
    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn upgrade_post_links() -> Result<(), sqlx::Error> {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await?;
        let mut conn = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let prior = super::migrations()
            .into_iter()
            .take(145)
            .collect::<Vec<_>>();
        let mut runner = sqlx::migrate::Migrator::with_migrations(prior);
        runner.dangerous_set_table_name("fedis._sqlx_migrations");
        runner.run(&mut conn).await.unwrap();
        // Carol has only a deleted post, and Dave on another server wrote markup.
        sqlx::raw_sql(
            "INSERT INTO fedis.instance(domain) VALUES ('one.test');
             INSERT INTO fedis.account_ids SELECT 70000+n,'https://one.test/users/'||name
                FROM unnest(ARRAY['alice','bob','carol']) WITH ORDINALITY u(name,n);
             INSERT INTO fedis.accounts(id,kind,username) SELECT 70000+n,'local',name
                FROM unnest(ARRAY['alice','bob','carol']) WITH ORDINALITY u(name,n);
             INSERT INTO fedis.users(email,state) VALUES('all@one.test','active');
             INSERT INTO fedis.account_memberships(account_id,user_id,role) SELECT id,1,'owner' FROM fedis.accounts;
             INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
                VALUES('app',sha256('app'),'app','{urn:ietf:wg:oauth:2.0:oob}','{read,write}');
             INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
                    grant_generation,callback,scopes)
                SELECT sha256(p.username::bytea),sha256(('code'||p.username)::bytea),m.id,a.id,
                    a.grant_generation,a.callbacks[1],a.scopes
                FROM fedis.account_memberships m JOIN fedis.accounts p ON p.id=m.account_id
                JOIN fedis.oauth_applications a ON a.client_id='app';
             SELECT fedis.cache_actor('https://peer.test/users/dave','dave','peer.test','https://peer.test/users/dave#key',
                'pem','https://peer.test/users/dave/inbox','https://peer.test/inbox');
             INSERT INTO fedis.local_follows(follower,followed,active)
                SELECT account_id,70001,true FROM fedis.remote_actors;",
        )
        .execute(&mut admin)
        .await?;
        let publish = "SELECT fedis.publish(sha256($1::bytea),NULL,$2,'',false,NULL,'public','{}')";
        let mut posts = vec![];
        for n in 0..70 {
            let text = format!("@bob @carol@one.test {n} https://a.test/?n={n}&b #News <i>");
            let id: i64 = sqlx::query_scalar(publish)
                .bind("alice")
                .bind(text)
                .fetch_one(&mut admin)
                .await?;
            posts.push(id);
        }
        // As many versions as a post can have, near the newest
        for version in 1..64 {
            sqlx::query("SELECT fedis.edit_status($1,sha256('alice'),$2)")
                .bind(posts[68])
                .bind(format!("@bob #v{version} https://a.test/{version}"))
                .execute(&mut admin)
                .await?;
        }
        for who in ["bob", "carol"] {
            sqlx::query(publish)
                .bind(who)
                .bind("https://b.test/")
                .execute(&mut admin)
                .await?;
        }
        sqlx::raw_sql(
            "SELECT fedis.delete_text_status(p.id,sha256('carol')) FROM fedis.posts p WHERE author_id=70003;
             INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
                SELECT 70000,account_id,'https://peer.test/1','https://peer.test/1',now(),now(),'<p>https://c.test/ #x</p>','public'
                FROM fedis.remote_actors;",
        )
        .execute(&mut admin)
        .await?;
        // Everything but the HTML has to stay, even the stored rows of tags and search.
        let facts = "SELECT ARRAY[
            (SELECT md5(string_agg((id,version,edited_at,source_text,url)::text,'' ORDER BY id)) FROM fedis.posts),
            (SELECT md5(string_agg((post_id,version,started_at,source_text)::text,'' ORDER BY post_id,version)) FROM fedis.post_revisions),
            (SELECT md5(string_agg((e,e.xmin)::text,'' ORDER BY id)) FROM fedis.post_events e),
            (SELECT md5(string_agg((c,c.xmin)::text,'' ORDER BY event)) FROM fedis.outbound_creates c),
            (SELECT md5(string_agg((c,c.xmin)::text,'' ORDER BY c::text)) FROM fedis.live_changes c),
            (SELECT md5(string_agg((r,r.xmin)::text,'' ORDER BY post_id,account_id)) FROM fedis.post_recipients r),
            (SELECT md5(string_agg((t,t.xmin)::text,'' ORDER BY post_id,tag)) FROM fedis.post_tags t),
            (SELECT md5(string_agg((s,s.xmin)::text,'' ORDER BY post_id)) FROM fedis.post_search s),
            (SELECT md5(string_agg((j,j.xmin)::text,'' ORDER BY id)) FROM fedis.jobs j WHERE kind<>'links')]";
        let before: Vec<String> = sqlx::query_scalar(facts).fetch_one(&mut admin).await?;
        migrate(&mut conn, "one.test").await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT author FROM fedis.link_batches ORDER BY 1")
                .fetch_all(&mut admin)
                .await?,
            [70001, 70002]
        );
        let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?;
        let linked =
            "SELECT count(*) FROM fedis.posts WHERE local AND content_html LIKE '%<a href=%'";
        let run = async |job: &crate::jobs::Lease| {
            job.finish(&pool, "one.test", async |tx| {
                crate::jobs::process_batch("links", job, tx).await
            })
            .await
        };
        let mut jobs = crate::jobs::claim(&pool, "one.test", "links", 8).await?;
        assert_eq!(jobs.len(), 2);
        jobs.sort_by_key(|job| job.work_id);
        assert!(run(&jobs[1]).await?);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(linked)
                .fetch_one(&mut admin)
                .await?,
            1
        );
        // The process ends before the first batch of Alice commits. Nobody
        // else can have the job until its lease ends.
        assert!(
            jobs[0]
                .finish(&pool, "one.test", async |tx| {
                    crate::jobs::process_batch("links", &jobs[0], tx).await?;
                    Err(sqlx::Error::WorkerCrashed)
                })
                .await
                .is_err()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(linked)
                .fetch_one(&mut admin)
                .await?,
            1
        );
        assert!(
            crate::jobs::claim(&pool, "one.test", "links", 8)
                .await?
                .is_empty()
        );
        let mut steps = vec![];
        while steps.len() < 9 {
            sqlx::query("UPDATE fedis.jobs SET lease_until=now() WHERE lease_until IS NOT NULL")
                .execute(&mut admin)
                .await?;
            let Some(job) = crate::jobs::claim(&pool, "one.test", "links", 8)
                .await?
                .pop()
            else {
                break;
            };
            assert!(!run(&jobs[0]).await?);
            assert!(run(&job).await?);
            steps.push(
                sqlx::query_scalar::<_, i64>(linked)
                    .fetch_one(&mut admin)
                    .await?
                    - 1,
            );
        }
        // The second newest post fills the first batch with its versions.
        assert_eq!(steps, [2, 66, 70]);
        let after: Vec<String> = sqlx::query_scalar(facts).fetch_one(&mut admin).await?;
        assert_eq!(before, after);
        let person = |name: &str| {
            format!(
                r#"<span class="h-card" translate="no"><a href="https://one.test/@{name}" class="u-url mention">@<span>{name}</span></a></span>"#
            )
        };
        let tag = |name: &str, shown: &str| {
            format!(
                r#"<a href="https://one.test/tags/{name}" class="mention hashtag" rel="tag">#<span>{shown}</span></a>"#
            )
        };
        let html: Vec<String> = sqlx::query_scalar(
            "SELECT content_html FROM fedis.posts WHERE author_id=70001 ORDER BY id",
        )
        .fetch_all(&mut admin)
        .await?;
        for (n, html) in html.iter().enumerate().filter(|(n, _)| *n != 68) {
            assert_eq!(
                *html,
                format!(
                    "<p>{} {} {n} {} {} &lt;i&gt;</p>",
                    person("bob"),
                    person("carol"),
                    crate::tracking::short_link(&format!("https://a.test/?n={n}&b")),
                    tag("news", "News"),
                )
            );
        }
        let versions: Vec<String> =
            sqlx::query_scalar("SELECT content_html FROM fedis.post_revisions ORDER BY version")
                .fetch_all(&mut admin)
                .await?;
        assert_eq!(versions.len(), 63);
        // The last version does not mention Carol, so an earlier one no longer links her.
        assert!(versions[0].starts_with(&format!("<p>{} @carol@one.test 68 ", person("bob"))));
        for (version, html) in (1..).zip(versions[1..].iter().chain([&html[68]])) {
            assert_eq!(
                *html,
                format!(
                    "<p>{} {} {}</p>",
                    person("bob"),
                    tag(&format!("v{version}"), &format!("v{version}")),
                    crate::tracking::short_link(&format!("https://a.test/{version}")),
                )
            );
        }
        let (rest, foreign): (i64, String) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM fedis.link_batches)+(SELECT count(*) FROM fedis.jobs WHERE kind='links'),
                (SELECT content_html FROM fedis.posts WHERE id=70000)",
        )
        .fetch_one(&mut admin)
        .await?;
        assert_eq!((rest, &*foreign), (0, "<p>https://c.test/ #x</p>"));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn upgrade_pending_inbox() -> Result<(), sqlx::Error> {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await?;
        let mut conn = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let prior = super::migrations()
            .into_iter()
            .take(116)
            .collect::<Vec<_>>();
        let mut runner = sqlx::migrate::Migrator::with_migrations(prior);
        runner.dangerous_set_table_name("fedis._sqlx_migrations");
        runner.run(&mut conn).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO fedis.instance(domain) VALUES ('one.test');
             SELECT fedis.accept_inbox('https://peer.test/a','key','https://one.test/inbox',
                 convert_to(jsonb_build_object('type',k)::text,'UTF8'))
             FROM unnest(ARRAY['Accept','Reject','Delete','Follow','Update']) k;
             SELECT * FROM fedis.claim_jobs('inbox',1);
             CREATE TEMP TABLE old_jobs AS SELECT * FROM fedis.jobs WHERE kind='inbox';",
        )
        .execute(&mut conn)
        .await?;
        migrate(&mut conn, "one.test").await.unwrap();
        let kinds: Vec<String> = sqlx::query_scalar(
            "SELECT j.kind FROM fedis.jobs j JOIN old_jobs o USING(id,work_id,generation,run_at)
             WHERE j.lease_until IS NOT DISTINCT FROM o.lease_until ORDER BY j.id",
        )
        .fetch_all(&mut conn)
        .await?;
        assert_eq!(
            kinds,
            [
                "incoming_response",
                "incoming_response",
                "incoming_response",
                "incoming_activity",
                "inbox"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn concurrent_and_repeat_migrations() {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await
            .unwrap();
        let options = cluster.primary().username("fedis_migrator");
        let mut first = connect(&options).await.unwrap();
        let mut second = connect(&options).await.unwrap();
        tokio::try_join!(
            migrate(&mut first, "one.test"),
            migrate(&mut second, "one.test")
        )
        .unwrap();
        let before = cluster.schema();
        migrate(&mut first, "one.test").await.unwrap();
        assert_eq!(before, cluster.schema());

        let mut runtime = connect(&cluster.primary().username("fedis_runtime"))
            .await
            .unwrap();
        let tables: Vec<(String, String)> = sqlx::query_as(
            "SELECT tablename, tableowner FROM pg_tables WHERE schemaname = 'fedis' ORDER BY tablename COLLATE \"C\"",
        ).fetch_all(&mut runtime).await.unwrap();
        assert_eq!(
            tables,
            [
                ("_sqlx_migrations".into(), "fedis_migrator".into()),
                ("abuse_counts".into(), "fedis_migrator".into()),
                ("account_counts".into(), "fedis_migrator".into()),
                ("account_decisions".into(), "fedis_migrator".into()),
                ("account_ids".into(), "fedis_migrator".into()),
                ("account_memberships".into(), "fedis_migrator".into()),
                ("accounts".into(), "fedis_migrator".into()),
                ("actor_keys".into(), "fedis_migrator".into()),
                ("actor_updates".into(), "fedis_migrator".into()),
                ("announce_routes".into(), "fedis_migrator".into()),
                ("app_tokens".into(), "fedis_migrator".into()),
                ("appeal_keys".into(), "fedis_migrator".into()),
                ("appeals".into(), "fedis_migrator".into()),
                ("audit_events".into(), "fedis_migrator".into()),
                ("authorization_codes".into(), "fedis_migrator".into()),
                ("ballots".into(), "fedis_migrator".into()),
                ("browser_grants".into(), "fedis_migrator".into()),
                ("browser_sessions".into(), "fedis_migrator".into()),
                ("client_enrollment_history".into(), "fedis_migrator".into()),
                ("decision_inbox".into(), "fedis_migrator".into()),
                ("deleted_notes".into(), "fedis_migrator".into()),
                ("deliveries".into(), "fedis_migrator".into()),
                ("delivery_origins".into(), "fedis_migrator".into()),
                ("delivery_recipients".into(), "fedis_migrator".into()),
                ("detached_media".into(), "fedis_migrator".into()),
                ("disablement_history".into(), "fedis_migrator".into()),
                ("domain_cleanup".into(), "fedis_migrator".into()),
                ("domain_rules".into(), "fedis_migrator".into()),
                ("early_follow_undos".into(), "fedis_migrator".into()),
                ("early_reaction_undos".into(), "fedis_migrator".into()),
                ("email_domain_blocks".into(), "fedis_migrator".into()),
                ("follow_messages".into(), "fedis_migrator".into()),
                ("home_authors".into(), "fedis_migrator".into()),
                ("home_entries".into(), "fedis_migrator".into()),
                ("home_progress".into(), "fedis_migrator".into()),
                ("inbox".into(), "fedis_migrator".into()),
                ("incoming_activities".into(), "fedis_migrator".into()),
                ("incoming_follows".into(), "fedis_migrator".into()),
                ("incoming_notes".into(), "fedis_migrator".into()),
                ("incoming_recipients".into(), "fedis_migrator".into()),
                ("instance".into(), "fedis_migrator".into()),
                ("interactions".into(), "fedis_migrator".into()),
                ("issued_tokens".into(), "fedis_migrator".into()),
                ("jobs".into(), "fedis_migrator".into()),
                ("like_messages".into(), "fedis_migrator".into()),
                ("link_batches".into(), "fedis_migrator".into()),
                ("list_members".into(), "fedis_migrator".into()),
                ("lists".into(), "fedis_migrator".into()),
                ("live_batches".into(), "fedis_migrator".into()),
                ("live_changes".into(), "fedis_migrator".into()),
                ("live_counter".into(), "fedis_migrator".into()),
                ("local_blocks".into(), "fedis_migrator".into()),
                ("local_follow_versions".into(), "fedis_migrator".into()),
                ("local_follows".into(), "fedis_migrator".into()),
                ("login_freezes".into(), "fedis_migrator".into()),
                ("mail_outbox".into(), "fedis_migrator".into()),
                ("media".into(), "fedis_migrator".into()),
                ("media_files".into(), "fedis_migrator".into()),
                ("media_reservations".into(), "fedis_migrator".into()),
                ("membership_history".into(), "fedis_migrator".into()),
                ("membership_permissions".into(), "fedis_migrator".into()),
                ("mutes".into(), "fedis_migrator".into()),
                ("notification_decisions".into(), "fedis_migrator".into()),
                ("notification_dismissals".into(), "fedis_migrator".into()),
                ("notification_groups".into(), "fedis_migrator".into()),
                ("notification_markers".into(), "fedis_migrator".into()),
                ("notification_merges".into(), "fedis_migrator".into()),
                ("notification_progress".into(), "fedis_migrator".into()),
                ("notification_suppression".into(), "fedis_migrator".into()),
                ("notifications".into(), "fedis_migrator".into()),
                ("oauth_applications".into(), "fedis_migrator".into()),
                ("outbound_creates".into(), "fedis_migrator".into()),
                ("outbound_deletes".into(), "fedis_migrator".into()),
                ("owner_proofs".into(), "fedis_migrator".into()),
                ("parked_alerts".into(), "fedis_migrator".into()),
                ("passkey_challenges".into(), "fedis_migrator".into()),
                ("passkeys".into(), "fedis_migrator".into()),
                ("pending_authorizations".into(), "fedis_migrator".into()),
                ("polls".into(), "fedis_migrator".into()),
                ("post_decisions".into(), "fedis_migrator".into()),
                ("post_events".into(), "fedis_migrator".into()),
                ("post_media".into(), "fedis_migrator".into()),
                ("post_quotes".into(), "fedis_migrator".into()),
                ("post_recipients".into(), "fedis_migrator".into()),
                ("post_revisions".into(), "fedis_migrator".into()),
                ("post_search".into(), "fedis_migrator".into()),
                ("post_tags".into(), "fedis_migrator".into()),
                ("posting_defaults".into(), "fedis_migrator".into()),
                ("posts".into(), "fedis_migrator".into()),
                ("profile_fields".into(), "fedis_migrator".into()),
                ("profile_history".into(), "fedis_migrator".into()),
                ("provisioning_history".into(), "fedis_migrator".into()),
                ("public_poll_routes".into(), "fedis_migrator".into()),
                ("publish_keys".into(), "fedis_migrator".into()),
                ("push_attempts".into(), "fedis_migrator".into()),
                ("push_providers".into(), "fedis_migrator".into()),
                ("push_subscriptions".into(), "fedis_migrator".into()),
                ("quote_messages".into(), "fedis_migrator".into()),
                ("quote_policies".into(), "fedis_migrator".into()),
                ("recovery_interactions".into(), "fedis_migrator".into()),
                ("remote_actors".into(), "fedis_migrator".into()),
                ("remote_cache".into(), "fedis_migrator".into()),
                ("remote_documents".into(), "fedis_migrator".into()),
                ("remote_profiles".into(), "fedis_migrator".into()),
                ("removed_posts".into(), "fedis_migrator".into()),
                ("report_flags".into(), "fedis_migrator".into()),
                ("report_media".into(), "fedis_migrator".into()),
                ("report_posts".into(), "fedis_migrator".into()),
                ("report_rules".into(), "fedis_migrator".into()),
                ("reports".into(), "fedis_migrator".into()),
                ("search_batches".into(), "fedis_migrator".into()),
                ("signup_limits".into(), "fedis_migrator".into()),
                ("signup_outbox".into(), "fedis_migrator".into()),
                ("signup_requests".into(), "fedis_migrator".into()),
                ("staff_permissions".into(), "fedis_migrator".into()),
                ("staff_profiles".into(), "fedis_migrator".into()),
                ("tag_follows".into(), "fedis_migrator".into()),
                ("tag_reviews".into(), "fedis_migrator".into()),
                ("team_invitations".into(), "fedis_migrator".into()),
                ("thread_mutes".into(), "fedis_migrator".into()),
                ("users".into(), "fedis_migrator".into()),
                ("vote_notes".into(), "fedis_migrator".into()),
                ("withdrawn_proofs".into(), "fedis_migrator".into()),
            ]
        );
        let history: Vec<(i64, bool)> =
            sqlx::query_as("SELECT version, success FROM fedis._sqlx_migrations ORDER BY version")
                .fetch_all(&mut runtime)
                .await
                .unwrap();
        assert_eq!(
            history,
            [
                (1, true),
                (2, true),
                (3, true),
                (4, true),
                (5, true),
                (6, true),
                (7, true),
                (8, true),
                (9, true),
                (10, true),
                (11, true),
                (12, true),
                (13, true),
                (14, true),
                (15, true),
                (16, true),
                (17, true),
                (18, true),
                (19, true),
                (20, true),
                (21, true),
                (22, true),
                (23, true),
                (24, true),
                (25, true),
                (26, true),
                (27, true),
                (28, true),
                (29, true),
                (30, true),
                (31, true),
                (32, true),
                (33, true),
                (34, true),
                (35, true),
                (36, true),
                (37, true),
                (38, true),
                (39, true),
                (40, true),
                (41, true),
                (42, true),
                (43, true),
                (44, true),
                (45, true),
                (46, true),
                (47, true),
                (48, true),
                (49, true),
                (50, true),
                (51, true),
                (52, true),
                (53, true),
                (54, true),
                (55, true),
                (56, true),
                (57, true),
                (58, true),
                (59, true),
                (60, true),
                (61, true),
                (62, true),
                (63, true),
                (64, true),
                (65, true),
                (66, true),
                (67, true),
                (68, true),
                (69, true),
                (70, true),
                (71, true),
                (72, true),
                (73, true),
                (74, true),
                (75, true),
                (76, true),
                (77, true),
                (78, true),
                (79, true),
                (80, true),
                (81, true),
                (82, true),
                (83, true),
                (84, true),
                (85, true),
                (86, true),
                (87, true),
                (88, true),
                (89, true),
                (90, true),
                (91, true),
                (92, true),
                (93, true),
                (94, true),
                (95, true),
                (96, true),
                (97, true),
                (98, true),
                (99, true),
                (100, true),
                (101, true),
                (102, true),
                (103, true),
                (104, true),
                (105, true),
                (106, true),
                (107, true),
                (108, true),
                (109, true),
                (110, true),
                (111, true),
                (112, true),
                (113, true),
                (114, true),
                (115, true),
                (116, true),
                (117, true),
                (118, true),
                (119, true),
                (120, true),
                (121, true),
                (122, true),
                (123, true),
                (124, true),
                (125, true),
                (126, true),
                (127, true),
                (128, true),
                (129, true),
                (130, true),
                (131, true),
                (132, true),
                (133, true),
                (134, true),
                (135, true),
                (136, true),
                (137, true),
                (138, true),
                (139, true),
                (140, true),
                (141, true),
                (142, true),
                (143, true),
                (144, true),
                (145, true),
                (146, true),
                (147, true),
                (148, true),
                (149, true),
                (150, true),
                (151, true),
                (152, true),
                (153, true),
                (154, true),
                (155, true),
                (156, true),
                (157, true),
                (158, true),
                (159, true),
                (160, true),
                (161, true),
                (162, true),
                (163, true),
                (164, true),
                (165, true),
                (166, true),
                (167, true),
                (168, true),
                (169, true),
                (170, true),
                (171, true),
                (172, true),
                (173, true),
                (174, true),
                (175, true)
            ]
        );
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM fedis.instance")
            .fetch_one(&mut runtime)
            .await
            .unwrap();
        assert_eq!(count, 1);
        assert!(migrate(&mut runtime, "one.test").await.is_err());
        for statement in [
            "UPDATE fedis.instance SET domain = 'changed.test'",
            "ALTER TABLE fedis.instance ADD COLUMN extra int",
            "CREATE TABLE fedis.extra (id int)",
            "DELETE FROM fedis._sqlx_migrations",
            "SELECT * FROM fedis.reserve_account_id('https://one.test/a', 1)",
            "DELETE FROM fedis.account_ids",
            "SELECT * FROM fedis.media",
            "SELECT * FROM fedis.media_files",
            "SELECT * FROM fedis.media_reservations",
            "SELECT * FROM fedis.vote_notes",
            "SELECT * FROM fedis.ballots",
            "UPDATE fedis.polls SET votes=1",
            "SELECT fedis.poll_view(1,1)",
            "SELECT fedis.set_poll(1,'{}')",
            "DELETE FROM fedis.deliveries",
            "DELETE FROM fedis.deleted_notes",
            "DELETE FROM fedis.outbound_deletes",
            "SELECT fedis.record_live_create(1)",
            "SELECT * FROM fedis.update_live_note(1,NULL,NULL)",
            "SELECT fedis.expand_content(1,1)",
            "SELECT * FROM fedis.live_target(1,1,1)",
            "SELECT * FROM fedis.ordinary_target(1,1,1)",
            "SELECT * FROM fedis.actor_updates",
            "SELECT * FROM fedis.actor_route(1,1)",
            "DELETE FROM fedis.early_follow_undos",
            "DELETE FROM fedis.early_reaction_undos",
            "DELETE FROM fedis.withdrawn_proofs",
            "SELECT * FROM fedis.reaction_target(1,2,3)",
            "DELETE FROM fedis.announce_routes",
            "SELECT * FROM fedis.ready_deliveries",
            "SELECT * FROM fedis.like_messages",
            "SELECT * FROM fedis.post_target(1,2,3)",
            "SELECT fedis.reaction_route(1,2,'Like',2)",
            "DELETE FROM fedis.follow_messages",
            "DELETE FROM fedis.incoming_follows",
            "SELECT fedis.answer_follow(1,2,true)",
            "SELECT fedis.queue_follow(1,2,false)",
            "SELECT fedis.end_incoming_follow(1,2,true)",
            "SELECT fedis.relationship(1,2)",
            "SELECT * FROM fedis.create_target(1,2,3)",
            "DELETE FROM fedis.delivery_origins",
            "SELECT * FROM fedis.claim_queue_jobs('deliver',1)",
            "SELECT fedis.finish_queue_job(1,1,NULL)",
            "DELETE FROM fedis.delivery_recipients",
            "SELECT * FROM fedis.outbound_creates",
            "DELETE FROM fedis.remote_actors",
            "DELETE FROM fedis.jobs",
            "SELECT * FROM fedis.public_poll_routes",
            "SELECT * FROM fedis.quote_messages",
            "SELECT * FROM fedis.public_contacts",
            "SELECT * FROM fedis.public_ballot_routes",
            "SELECT * FROM fedis.notifications",
            "SELECT * FROM fedis.push_attempts",
            "SELECT * FROM fedis.push_providers",
            "DELETE FROM fedis.notification_progress",
            "SELECT fedis.add_alert(1,2,'follow',1,NULL)",
            "SELECT * FROM fedis.interactions",
            "DELETE FROM fedis.interactions",
            "DELETE FROM fedis.live_batches",
            "SELECT fedis.stamp_live_batch()",
            "SELECT * FROM fedis.live_changes",
            "DELETE FROM fedis.home_authors",
            "SELECT fedis.write_home(1,1)",
            "DELETE FROM fedis.home_progress",
            "SELECT * FROM fedis.home_entries",
            "SELECT * FROM fedis.incoming_activities",
            "SELECT * FROM fedis.incoming_notes",
            "SELECT * FROM fedis.incoming_recipients",
            "SELECT * FROM fedis.inbox",
            "DELETE FROM fedis.post_events",
            "SELECT fedis.record_post_event(65536)",
            "SELECT fedis.enqueue('home', 1)",
            "DELETE FROM fedis.local_blocks",
            "DELETE FROM fedis.local_follow_versions",
            "UPDATE fedis.local_follows SET active = true",
            "UPDATE fedis.accounts SET locked = false",
            "SELECT token_digest FROM fedis.app_tokens",
            "DELETE FROM fedis.app_tokens",
            "UPDATE fedis.instance SET public_signup=true",
            "SELECT * FROM fedis.signup_requests",
            "SELECT * FROM fedis.signup_outbox",
            "SELECT * FROM fedis.signup_limits",
            "SELECT * FROM fedis.email_domain_blocks",
            "SELECT fedis.signup_domain_blocked('user@one.test')",
            "SELECT digest FROM fedis.browser_sessions",
            "DELETE FROM fedis.browser_sessions",
            "SELECT digest FROM fedis.browser_grants",
            "DELETE FROM fedis.browser_grants",
            "SELECT token_digest FROM fedis.user_tokens",
            "UPDATE fedis.issued_tokens SET expires_at=NULL",
            "SELECT totp, staged_totp FROM fedis.users",
            "SELECT active_password, staged_password FROM fedis.users",
            "SELECT passkey FROM fedis.passkeys",
            "SELECT session_digest FROM fedis.passkey_challenges",
            "INSERT INTO fedis.instance (domain) VALUES ('runtime.test')",
        ] {
            let error = sqlx::query(statement)
                .execute(&mut runtime)
                .await
                .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some("42501")
            );
        }

        let mut tx = first.begin().await.unwrap();
        for (singleton, code) in [(true, "23505"), (false, "23514")] {
            let mut savepoint = tx.begin().await.unwrap();
            let error = sqlx::query(
                "INSERT INTO fedis.instance (singleton, domain) VALUES ($1, 'two.test')",
            )
            .bind(singleton)
            .execute(&mut *savepoint)
            .await
            .unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().code().as_deref(),
                Some(code)
            );
            savepoint.rollback().await.unwrap();
        }
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn bounded_lock_wait_and_atomic_failure() {
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        let mut runner = connect(&cluster.primary().username("fedis_migrator"))
            .await
            .unwrap();
        let before = cluster.schema();
        let mut blocker = admin.begin().await.unwrap();
        sqlx::query(LOCK).execute(&mut *blocker).await.unwrap();
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            super::apply(&mut runner, "one.test"),
        )
        .await
        .unwrap()
        .unwrap_err();
        let sqlx::migrate::MigrateError::Execute(error) = error else {
            panic!("{error}")
        };
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("55P03")
        );
        blocker.rollback().await.unwrap();

        // Missing grant target fails after CREATE TABLE.
        assert_eq!(
            migrate(&mut runner, "one.test").await,
            Err("PostgreSQL migration failed")
        );
        assert_eq!(before, cluster.schema());
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await
            .unwrap();
        migrate(&mut runner, "one.test").await.unwrap();
        migrate(&mut runner, "one.test").await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires local Docker with postgres:19"]
    async fn interrupted_claim_race_and_restart() {
        use crate::database;
        let cluster = Cluster::start(19);
        let mut admin = setup(&cluster).await;
        sqlx::query("CREATE ROLE fedis_runtime LOGIN")
            .execute(&mut admin)
            .await
            .unwrap();
        let options = cluster.primary().username("fedis_migrator");
        let before = cluster.schema();
        let mut interrupted = connect(&options).await.unwrap();
        let mut tx = interrupted.begin().await.unwrap();
        assert!(matches!(
            super::apply_locked(&mut tx, "interrupted.test").await,
            Ok(super::Binding::Matched)
        ));
        drop(tx);
        interrupted.close_hard().await.unwrap();
        assert_eq!(before, cluster.schema());

        let local = tokio::task::LocalSet::new();
        let mut attempts = tokio::task::JoinSet::new();
        for _ in 0..4 {
            for domain in ["alpha.test", "beta.test"] {
                let options = options.clone();
                attempts.spawn_local_on(
                    async move { (domain, database::migrate(&options, domain).await) },
                    &local,
                );
            }
        }
        let results = local.run_until(attempts.join_all()).await;
        let read = "SELECT domain FROM fedis.instance";
        let rows: Vec<String> = sqlx::query_scalar(read)
            .fetch_all(&mut admin)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let winner = rows[0].as_str();
        assert!(matches!(winner, "alpha.test" | "beta.test"));
        let conflict = Err("FEDIS_DOMAIN conflicts with the stored instance domain");
        for (domain, result) in results {
            assert_eq!(result, if domain == winner { Ok(()) } else { conflict });
        }

        drop(admin);
        cluster.restart();
        database::migrate(&options, winner).await.unwrap();
        assert_eq!(database::migrate(&options, "other.test").await, conflict);
        let mut admin = connect(&cluster.primary()).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>(read)
                .fetch_all(&mut admin)
                .await
                .unwrap(),
            rows
        );

        // A conflict must take precedence over even a broken migration history.
        sqlx::query("UPDATE fedis._sqlx_migrations SET checksum = 'bad'")
            .execute(&mut admin)
            .await
            .unwrap();
        assert_eq!(database::migrate(&options, "other.test").await, conflict);
        assert_eq!(
            database::migrate(&options, winner).await,
            Err("PostgreSQL migration failed")
        );
    }
}
