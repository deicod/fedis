-- The bearer of a browser lasts an hour. Its subscription belongs to the signed-in
-- browser and the chosen profile instead. Apps keep theirs with their token.
ALTER TABLE fedis.push_subscriptions
    ALTER COLUMN token_digest DROP NOT NULL,
    ADD COLUMN grant_id bigint REFERENCES fedis.browser_grants ON DELETE CASCADE,
    ADD COLUMN membership_id bigint REFERENCES fedis.account_memberships ON DELETE CASCADE,
    ADD CONSTRAINT one_owner CHECK (num_nonnulls(token_digest, grant_id) = 1);
-- An old bearer of the web client could already subscribe, but only for its hour.
DELETE FROM fedis.push_subscriptions s USING fedis.issued_tokens t
    WHERE t.token_digest = s.token_digest AND t.grant_id IS NOT NULL;
UPDATE fedis.push_subscriptions s SET membership_id = t.membership_id
    FROM fedis.issued_tokens t WHERE t.token_digest = s.token_digest;
ALTER TABLE fedis.push_subscriptions ALTER COLUMN membership_id SET NOT NULL;
CREATE UNIQUE INDEX one_per_browser ON fedis.push_subscriptions(membership_id, grant_id);
CREATE INDEX subscriptions_by_grant ON fedis.push_subscriptions(grant_id);

-- The digest that the sealed device is bound to. It outlives the bearer.
CREATE FUNCTION fedis.push_owner(digest bytea) RETURNS bytea
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(g.digest, t.token_digest) FROM fedis.user_tokens t
        LEFT JOIN fedis.browser_grants g ON g.id = t.grant_id
        WHERE t.token_digest = push_owner.digest;
END;

-- Who receives alerts through a subscription right now. Nobody does after a
-- sign-out, a revocation, the end of a grant or membership or a suspension.
CREATE FUNCTION fedis.push_receiver(device bigint)
RETURNS TABLE(owner bytea, membership_id bigint, account_id bigint, browser boolean)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT t.token_digest, t.membership_id, v.account_id, false
    FROM fedis.push_subscriptions s JOIN fedis.user_tokens t USING (token_digest)
    CROSS JOIN LATERAL fedis.verify_token(t.token_digest) v
    WHERE s.revision = device AND v.account_id IS NOT NULL AND 'push' = ANY(v.scopes)
    UNION ALL
    SELECT g.digest, m.id, m.account_id, true
    FROM fedis.push_subscriptions s JOIN fedis.browser_grants g ON g.id = s.grant_id
    JOIN fedis.users u ON u.id = g.user_id
    JOIN fedis.account_memberships m ON m.id = s.membership_id AND m.user_id = u.id
    JOIN fedis.accounts a ON a.id = m.account_id
    WHERE s.revision = device AND u.state = 'active' AND NOT a.suspended
        AND least(g.idle_until, g.ends_at) > statement_timestamp();
END;

CREATE OR REPLACE FUNCTION fedis.push_subscription(digest bytea, op text, device bytea DEFAULT NULL,
    prefs jsonb DEFAULT NULL, expected bigint DEFAULT NULL)
RETURNS TABLE(code integer, id bigint, ciphertext bytea, settings text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    web bigint;
    member bigint;
    own bigint;
BEGIN
    -- Like open_browser, lock the grant, the membership and then the token.
    SELECT grant_id,membership_id INTO web,member FROM fedis.user_tokens WHERE token_digest=digest;
    PERFORM FROM fedis.browser_grants g WHERE g.id=web FOR UPDATE;
    PERFORM FROM fedis.account_memberships m WHERE m.id=member FOR KEY SHARE;
    PERFORM 1 FROM fedis.user_tokens WHERE token_digest=digest FOR UPDATE;
    IF NOT FOUND OR NOT EXISTS (SELECT FROM fedis.verify_token(digest)
        WHERE account_id IS NOT NULL AND 'push'=ANY(scopes)) THEN
        code := 401;
        RETURN NEXT;
        RETURN;
    END IF;
    SELECT s.revision INTO own FROM fedis.push_subscriptions s WHERE CASE WHEN web IS NULL
        THEN s.token_digest=digest ELSE s.grant_id=web AND s.membership_id=member END;
    CASE op
        WHEN 'POST' THEN
            DELETE FROM fedis.push_subscriptions WHERE revision=own;
            INSERT INTO fedis.push_subscriptions(token_digest,grant_id,membership_id,sealed,preferences)
                VALUES (CASE WHEN web IS NULL THEN digest END,web,member,device,prefs)
                RETURNING revision INTO own;
        WHEN 'PUT' THEN
            UPDATE fedis.push_subscriptions SET preferences=prefs WHERE revision=own;
        WHEN 'DELETE','retire' THEN
            DELETE FROM fedis.push_subscriptions WHERE revision=own
                AND (op='DELETE' OR revision=expected);
            code := CASE WHEN FOUND OR op='DELETE' THEN 200 ELSE 404 END;
            RETURN NEXT;
            RETURN;
        WHEN 'GET','attempt' THEN NULL;
        ELSE RAISE EXCEPTION 'invalid subscription operation';
    END CASE;
    SELECT revision,sealed,preferences::text INTO id,ciphertext,settings
    FROM fedis.push_subscriptions WHERE revision=own AND (op<>'attempt' OR revision=expected);
    code := CASE WHEN FOUND THEN 200 ELSE 404 END;
    RETURN NEXT;
END
$$;

CREATE OR REPLACE FUNCTION fedis.trim_push(bucket bytea) RETURNS bigint
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH stale AS (
        SELECT j.id FROM fedis.push_attempts w JOIN fedis.jobs j ON j.id=w.job_id
        WHERE w.provider=bucket AND (
            NOT EXISTS (SELECT FROM fedis.notifications n WHERE n.id=w.notification_id
                AND n.created_at>statement_timestamp()-interval '48 hours')
            OR NOT EXISTS (SELECT FROM fedis.push_receiver(w.revision)))
        FOR UPDATE OF j SKIP LOCKED
    ), removed AS (
        DELETE FROM fedis.jobs j USING stale WHERE j.id=stale.id RETURNING j.id
    ) SELECT count(*) FROM removed;
END;

-- `member` names the profile to a browser that acts for several. Apps know theirs.
DROP FUNCTION fedis.push_attempt(bigint, bigint);
CREATE FUNCTION fedis.push_attempt(job bigint, lease bigint)
RETURNS TABLE(digest bytea, ciphertext bytea, alert bigint, kind text, ttl integer, member bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT r.owner,s.sealed,n.id,n.kind,
        least(172800,floor(extract(epoch FROM n.created_at+interval '48 hours'
            -statement_timestamp())))::integer,
        CASE WHEN r.browser THEN r.membership_id END
    FROM fedis.jobs j JOIN fedis.push_attempts w ON w.job_id=j.id
    JOIN fedis.push_subscriptions s ON s.revision=w.revision
    CROSS JOIN LATERAL fedis.push_receiver(s.revision) r
    CROSS JOIN LATERAL fedis.member_alerts(r.membership_id,ARRAY[w.notification_id]) n
    WHERE j.id=push_attempt.job AND j.kind='push' AND j.generation=push_attempt.lease
      AND j.lease_until>statement_timestamp() AND n.id=w.notification_id
      AND r.account_id=n.recipient_id
      AND n.created_at>statement_timestamp()-interval '48 hours'
      AND fedis.push_enabled(s.preferences,n)
      AND NOT fedis.muted_alert(n.recipient_id,n.kind,n.source_event_id,n.post_id);
END;

DO $$
DECLARE
    target regprocedure := 'fedis.queue_push()';
    definition text := pg_get_functiondef(target);
    anchor text := $a$            SELECT s.revision,s.provider,s.token_digest,t.membership_id FROM fedis.account_memberships m
            JOIN fedis.user_tokens t ON t.membership_id=m.id
            JOIN fedis.push_subscriptions s USING(token_digest)
            WHERE m.account_id=NEW.recipient_id AND fedis.push_enabled(s.preferences,NEW)
        )
        SELECT d.revision,d.provider FROM devices d
        WHERE EXISTS (SELECT FROM fedis.member_alerts(d.membership_id,ARRAY[NEW.id]))
          AND EXISTS (SELECT FROM fedis.verify_token(d.token_digest)
                      WHERE account_id=NEW.recipient_id AND 'push'=ANY(scopes))$a$;
BEGIN
    IF strpos(definition, anchor) = 0 THEN RAISE EXCEPTION 'unexpected queue_push'; END IF;
    EXECUTE replace(definition, anchor,
        $a$            SELECT s.revision,s.provider,s.membership_id FROM fedis.account_memberships m
            JOIN fedis.push_subscriptions s ON s.membership_id=m.id
            WHERE m.account_id=NEW.recipient_id AND fedis.push_enabled(s.preferences,NEW)
        )
        SELECT d.revision,d.provider FROM devices d
        WHERE EXISTS (SELECT FROM fedis.member_alerts(d.membership_id,ARRAY[NEW.id]))
          AND EXISTS (SELECT FROM fedis.push_receiver(d.revision)
                      WHERE account_id=NEW.recipient_id)$a$);
END
$$;

REVOKE ALL ON FUNCTION fedis.push_owner(bytea), fedis.push_receiver(bigint),
    fedis.push_attempt(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.push_owner(bytea),
    fedis.push_attempt(bigint,bigint) TO fedis_runtime;
