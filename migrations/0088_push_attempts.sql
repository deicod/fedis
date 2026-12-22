-- Keep only immutable identifiers. Job completion removes the pending pair.
-- No foreign key to a device: concurrent cancellation must not abort inbox writes.
CREATE TABLE fedis.push_attempts (
    job_id bigint PRIMARY KEY REFERENCES fedis.jobs ON DELETE CASCADE,
    notification_id bigint NOT NULL,
    revision bigint NOT NULL,
    UNIQUE (notification_id, revision)
);
REVOKE ALL ON fedis.push_attempts FROM PUBLIC, fedis_runtime, fedis_operator;
CREATE SEQUENCE fedis.push_work;

CREATE FUNCTION fedis.push_enabled(settings jsonb, n fedis.notifications)
RETURNS boolean LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT settings->'alerts'->n.kind='true'::jsonb AND CASE settings->>'policy'
        WHEN 'all' THEN true
        WHEN 'followed' THEN EXISTS (SELECT FROM fedis.local_follows
            WHERE follower=n.recipient_id AND followed=n.sender_id AND active)
        WHEN 'follower' THEN EXISTS (SELECT FROM fedis.local_follows
            WHERE follower=n.sender_id AND followed=n.recipient_id AND active)
        ELSE false END;
END;

CREATE FUNCTION fedis.queue_push() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    device bigint;
    job bigint;
BEGIN
    FOR device IN
        SELECT s.revision FROM fedis.account_memberships m
        JOIN fedis.user_tokens t ON t.membership_id=m.id
        JOIN fedis.push_subscriptions s USING(token_digest)
        WHERE m.account_id=NEW.recipient_id AND fedis.push_enabled(s.preferences,NEW)
          AND EXISTS (SELECT FROM fedis.member_alerts(m.id) WHERE id=NEW.id)
          AND EXISTS (SELECT FROM fedis.verify_token(t.token_digest)
                      WHERE account_id=m.account_id AND 'push'=ANY(scopes))
    LOOP
        INSERT INTO fedis.jobs(kind,work_id) VALUES ('push',nextval('fedis.push_work'))
            RETURNING id INTO job;
        INSERT INTO fedis.push_attempts VALUES(job,NEW.id,device);
    END LOOP;
    RETURN NULL;
END
$$;
CREATE TRIGGER queue_push AFTER INSERT ON fedis.notifications
FOR EACH ROW WHEN (NOT NEW.filtered) EXECUTE FUNCTION fedis.queue_push();
REVOKE ALL ON FUNCTION fedis.queue_push(), fedis.push_enabled(jsonb,fedis.notifications) FROM PUBLIC;

CREATE FUNCTION fedis.push_attempt(job bigint, lease bigint)
RETURNS TABLE(digest bytea, ciphertext bytea, alert bigint, kind text, ttl integer)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT s.token_digest,s.sealed,n.id,n.kind,
        least(172800,floor(extract(epoch FROM n.created_at + interval '48 hours' - statement_timestamp())))::integer
    FROM fedis.jobs j JOIN fedis.push_attempts w ON w.job_id=j.id
    JOIN fedis.push_subscriptions s ON s.revision=w.revision
    JOIN fedis.user_tokens t USING(token_digest)
    CROSS JOIN LATERAL fedis.verify_token(t.token_digest) v
    CROSS JOIN LATERAL fedis.member_alerts(t.membership_id) n
    WHERE j.id=job AND j.kind='push' AND j.generation=lease AND j.lease_until>statement_timestamp()
      AND n.id=w.notification_id AND v.account_id=n.recipient_id AND 'push'=ANY(v.scopes)
      AND n.created_at>statement_timestamp()-interval '48 hours'
      AND fedis.push_enabled(s.preferences,n);
END;
REVOKE ALL ON FUNCTION fedis.push_attempt(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.push_attempt(bigint,bigint) TO fedis_runtime;
