-- Only for the verified, fenced, two-user fixture. Discard all restored
-- credentials that could confer authority, even the ones not explicitly revoked.
BEGIN;
SET LOCAL ROLE fedis_operator;
SELECT fedis.disable_user(1), fedis.disable_user(2);
SET LOCAL ROLE fedis_migrator;
DELETE FROM fedis.app_tokens;
DELETE FROM fedis.browser_sessions;
DELETE FROM fedis.live_changes;
DELETE FROM fedis.live_batches;
UPDATE fedis.live_counter SET last_position=0;
RESET ROLE;

CREATE TEMP TABLE removals (LIKE fedis.membership_history);
CREATE TEMP TABLE retired (LIKE fedis.account_ids);
CREATE TEMP TABLE tombstones (id bigint PRIMARY KEY, author_id bigint, object_uri text,
    deleted_at timestamptz NOT NULL, version bigint);
CREATE TEMP TABLE sends (inbox text, activity text, obsolete bigint);
COPY removals FROM '/tmp/history/members';
COPY retired FROM '/tmp/history/actors';
COPY tombstones FROM '/tmp/history/posts';
COPY sends FROM '/tmp/history/sends';
DO $$
BEGIN
    DELETE FROM fedis.account_memberships m USING removals r
    WHERE (m.id,m.user_id,m.account_id,m.role)=(r.membership_id,r.user_id,r.account_id,r.old_role)
        AND r.new_role IS NULL;
    ASSERT FOUND;
    INSERT INTO fedis.account_ids SELECT * FROM retired;
    ASSERT FOUND;

    -- Fence the obsolete origin lease before scheduling its replacement.
    DELETE FROM fedis.jobs j USING fedis.delivery_origins o, sends s
    WHERE j.kind='deliver' AND j.work_id=o.id AND o.current_delivery=s.obsolete;
    ASSERT FOUND;
    UPDATE fedis.delivery_origins SET current_delivery=NULL
    WHERE current_delivery IN (SELECT obsolete FROM sends);
    ASSERT FOUND;
    UPDATE fedis.posts p SET deleted_at=t.deleted_at,version=t.version,
        url=NULL,published_at=NULL,received_at=NULL,source_text=NULL,content_html=NULL,
        spoiler_text=NULL,sensitive=NULL,audience=NULL
    FROM tombstones t WHERE (p.id,p.author_id,p.object_uri)=(t.id,t.author_id,t.object_uri)
        AND p.version+1=t.version AND p.id=655361;
    ASSERT FOUND;
    DELETE FROM fedis.post_recipients WHERE post_id=655361;
    PERFORM fedis.record_post_event(655361);
    INSERT INTO fedis.posts(id,author_id,object_uri,deleted_at,version,spoiler_text,sensitive)
    SELECT id,author_id,object_uri,deleted_at,version,NULL,NULL FROM tombstones WHERE id<>655361;
    ASSERT FOUND;
    ASSERT NOT EXISTS (SELECT FROM fedis.posts WHERE deleted_at IS NULL);
    ASSERT NOT EXISTS (SELECT FROM fedis.account_memberships WHERE user_id=2);
    ASSERT EXISTS (SELECT FROM fedis.account_memberships WHERE user_id=1 AND role='owner');
    ASSERT NOT EXISTS (SELECT FROM fedis.issued_tokens);
    ASSERT NOT EXISTS (SELECT FROM fedis.push_subscriptions);
    ASSERT NOT EXISTS (SELECT FROM fedis.authorization_codes);
    ASSERT NOT EXISTS (SELECT FROM fedis.users WHERE state<>'disabled' OR recovery_link IS NOT NULL
        OR cardinality(recovery_codes)>0);
END $$;
COMMIT;
