-- The queue owns the lifetime of the ciphertext. No message bodies, SMTP
-- responses or delivery history remain after a terminal outcome.
CREATE SEQUENCE fedis.mail_work;
CREATE TABLE fedis.mail_outbox (
    job_id bigint PRIMARY KEY REFERENCES fedis.jobs ON DELETE CASCADE,
    user_id bigint NOT NULL REFERENCES fedis.users,
    purpose text NOT NULL CHECK (purpose IN ('enroll','recover','notice','appeal')),
    proof bytea NOT NULL CHECK (octet_length(proof)=32),
    browser bytea CHECK (octet_length(browser)=32),
    deadline timestamptz NOT NULL,
    payload bytea NOT NULL CHECK (octet_length(payload) BETWEEN 40 AND 256),
    UNIQUE(user_id,purpose)
);
REVOKE ALL ON fedis.mail_outbox, fedis.mail_work FROM PUBLIC,fedis_runtime,fedis_operator;
CREATE INDEX mail_deadline ON fedis.mail_outbox(deadline);
CREATE INDEX mail_browser ON fedis.mail_outbox(browser) WHERE browser IS NOT NULL;
CREATE INDEX handoff_expiry ON fedis.users(handoff_expires_at) WHERE handoff_expires_at IS NOT NULL;
CREATE INDEX confirmation_expiry ON fedis.users(mail_until) WHERE mail_until IS NOT NULL;
CREATE INDEX confirmation_session ON fedis.users(mail_session) WHERE mail_session IS NOT NULL;
CREATE INDEX recovery_expiry ON fedis.users(recovery_deadline) WHERE recovery_deadline IS NOT NULL;
CREATE INDEX appeal_key_expiry ON fedis.appeal_keys(expires);
CREATE INDEX challenge_expiry ON fedis.passkey_challenges(expires_at);
CREATE INDEX interaction_expiry ON fedis.recovery_interactions(expires_at);

-- Reissue and consumption cancel even leased work. The original SMTP
-- transaction may already be in progress, but its proof cannot be reused.
CREATE FUNCTION fedis.cancel_mail() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME='users' THEN
        DELETE FROM fedis.jobs j USING fedis.mail_outbox o
        WHERE j.id=o.job_id AND o.user_id=NEW.id AND (
            OLD.email<>NEW.email OR
            (o.purpose='enroll' AND (NEW.mail_verified OR NEW.mail_digest IS DISTINCT FROM o.proof
                OR NEW.mail_session IS DISTINCT FROM o.browser OR NEW.state<>'pending')) OR
            (o.purpose='recover' AND (NEW.recovery_link IS DISTINCT FROM o.proof OR NEW.state<>'active')) OR
            (o.purpose='notice' AND (OLD.passkey_handle<>NEW.passkey_handle OR NEW.state<>'active')));
    ELSIF TG_TABLE_NAME='appeal_keys' THEN
        DELETE FROM fedis.jobs j USING fedis.mail_outbox o
        WHERE j.id=o.job_id AND o.user_id=OLD.user_id AND o.purpose='appeal';
    ELSE
        DELETE FROM fedis.jobs j USING fedis.mail_outbox o WHERE j.id=o.job_id AND o.browser=OLD.digest;
        UPDATE fedis.users SET mail_digest=NULL,mail_session=NULL,mail_until=NULL WHERE mail_session=OLD.digest;
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.cancel_mail() FROM PUBLIC;
CREATE TRIGGER cancel_user_mail AFTER UPDATE ON fedis.users
    FOR EACH ROW EXECUTE FUNCTION fedis.cancel_mail();
CREATE TRIGGER cancel_appeal_mail AFTER DELETE OR UPDATE ON fedis.appeal_keys
    FOR EACH ROW EXECUTE FUNCTION fedis.cancel_mail();
CREATE TRIGGER cancel_browser_mail AFTER DELETE ON fedis.browser_sessions
    FOR EACH ROW EXECUTE FUNCTION fedis.cancel_mail();
CREATE TRIGGER cancel_rotated_mail AFTER UPDATE OF digest ON fedis.browser_sessions
    FOR EACH ROW WHEN (OLD.digest<>NEW.digest) EXECUTE FUNCTION fedis.cancel_mail();

-- Called after issuing the digest, inside the same transaction. Notices
-- have no bearer secret and are bound to the replacement handle instead.
CREATE FUNCTION fedis.queue_mail(mailbox text, kind text, digest bytea, session_id bytea, encrypted bytea)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    u fedis.users;
    expires_at timestamptz;
    job bigint;
BEGIN
    SELECT * INTO STRICT u FROM fedis.users WHERE email=mailbox;
    IF kind='enroll' AND u.state='pending' AND u.mail_digest=digest AND u.mail_session=session_id
        AND NOT u.mail_verified THEN
        expires_at:=least(u.mail_until,u.handoff_expires_at);
    ELSIF kind='recover' AND u.state='active' AND u.recovery_link=digest AND session_id IS NOT NULL THEN
        expires_at:=u.recovery_deadline;
    ELSIF kind='appeal' AND session_id IS NULL THEN
        SELECT expires INTO expires_at FROM fedis.appeal_keys k WHERE k.user_id=u.id AND k.digest=queue_mail.digest;
    ELSIF kind='notice' AND session_id IS NULL AND u.recovery_notice_pending
        AND sha256(convert_to(u.passkey_handle::text,'UTF8'))=digest THEN
        expires_at:=clock_timestamp()+interval '15 minutes';
        -- The durable job now owns the notice.
        PERFORM fedis.ack_recovery_notice(u.passkey_handle::text);
    END IF;
    IF expires_at IS NULL OR expires_at<=clock_timestamp() THEN RAISE EXCEPTION 'invalid mail'; END IF;
    INSERT INTO fedis.jobs(kind,work_id) VALUES('mail',nextval('fedis.mail_work')) RETURNING id INTO job;
    INSERT INTO fedis.mail_outbox VALUES(job,u.id,kind,digest,session_id,expires_at,encrypted);
END
$$;

-- Autocommit before opening an SMTP connection. Use the job generation as
-- the attempt count, including crashes before a result was recorded.
CREATE FUNCTION fedis.prepare_mail(job bigint, lease bigint)
RETURNS TABLE(mailbox text, kind text, digest bytea, encrypted bytea, remaining_ms bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT fedis.lock_job(job,lease) THEN RETURN; END IF;
    RETURN QUERY
        SELECT u.email,o.purpose,o.proof,o.payload,
            floor(extract(epoch FROM (least(o.deadline,s.ends_at,s.idle_until,j.lease_until)
                -clock_timestamp()))*1000)::bigint
        FROM fedis.mail_outbox o JOIN fedis.users u ON u.id=o.user_id
        JOIN fedis.jobs j ON j.id=o.job_id
        LEFT JOIN fedis.browser_sessions s ON s.digest=o.browser
        WHERE o.job_id=job AND lease<=8 AND o.deadline>clock_timestamp()
          AND (o.browser IS NULL OR (s.digest IS NOT NULL AND s.user_id IS NULL
              AND least(s.ends_at,s.idle_until)>clock_timestamp()))
          AND CASE o.purpose
            WHEN 'enroll' THEN u.state='pending' AND NOT u.mail_verified AND u.mail_digest=o.proof
                AND u.mail_session=o.browser AND u.handoff_digest IS NOT NULL
                AND least(u.mail_until,u.handoff_expires_at)>clock_timestamp()
            WHEN 'recover' THEN u.state='active' AND u.recovery_link=o.proof
                AND cardinality(u.recovery_codes)>0 AND u.recovery_deadline>clock_timestamp()
            WHEN 'notice' THEN u.state='active' AND sha256(convert_to(u.passkey_handle::text,'UTF8'))=o.proof
            WHEN 'appeal' THEN EXISTS (SELECT FROM fedis.appeal_keys k WHERE k.user_id=u.id
                AND k.digest=o.proof AND k.expires>clock_timestamp())
          END;
    IF NOT FOUND THEN
        DELETE FROM fedis.jobs WHERE id=job AND fedis.jobs.kind='mail' AND generation=lease;
    END IF;
END
$$;

-- One indexed batch per kind. Do not update unrelated proof columns:
-- UPDATE OF triggers also invalidate the associated ceremonies.
CREATE FUNCTION fedis.clean_mail() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    cutoff timestamptz:=clock_timestamp();
BEGIN
    UPDATE fedis.users SET handoff_digest=NULL,handoff_expires_at=NULL WHERE id IN
        (SELECT id FROM fedis.users WHERE handoff_expires_at<=cutoff ORDER BY handoff_expires_at
         LIMIT 64 FOR UPDATE SKIP LOCKED);
    UPDATE fedis.users SET mail_digest=NULL,mail_session=NULL,mail_until=NULL WHERE id IN
        (SELECT id FROM fedis.users WHERE mail_until<=cutoff ORDER BY mail_until LIMIT 64 FOR UPDATE SKIP LOCKED);
    UPDATE fedis.users SET recovery_link=NULL,recovery_deadline=NULL WHERE id IN
        (SELECT id FROM fedis.users WHERE recovery_deadline<=cutoff ORDER BY recovery_deadline
         LIMIT 64 FOR UPDATE SKIP LOCKED);
    DELETE FROM fedis.appeal_keys WHERE user_id IN
        (SELECT user_id FROM fedis.appeal_keys WHERE expires<=cutoff ORDER BY expires LIMIT 64 FOR UPDATE SKIP LOCKED);
    DELETE FROM fedis.passkey_challenges WHERE session_digest IN
        (SELECT session_digest FROM fedis.passkey_challenges WHERE expires_at<=cutoff ORDER BY expires_at
         LIMIT 64 FOR UPDATE SKIP LOCKED);
    DELETE FROM fedis.recovery_interactions WHERE person IN
        (SELECT person FROM fedis.recovery_interactions WHERE expires_at<=cutoff ORDER BY expires_at
         LIMIT 64 FOR UPDATE SKIP LOCKED);
    DELETE FROM fedis.jobs WHERE id IN
        (SELECT o.job_id FROM fedis.mail_outbox o JOIN fedis.jobs j ON j.id=o.job_id
         WHERE o.deadline<=cutoff ORDER BY o.deadline LIMIT 64 FOR UPDATE OF j SKIP LOCKED);
END
$$;
REVOKE ALL ON FUNCTION fedis.queue_mail(text,text,bytea,bytea,bytea),
    fedis.prepare_mail(bigint,bigint),fedis.clean_mail() FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.queue_mail(text,text,bytea,bytea,bytea),
    fedis.prepare_mail(bigint,bigint),fedis.clean_mail() TO fedis_runtime;

-- Check the bootstrap pair or the current fresh login under the user lock.
CREATE OR REPLACE FUNCTION fedis.registration_target(identifier bytea, mailbox text, handoff bytea, confirmation bytea)
RETURNS TABLE(person bigint, handle text, exclusions bytea[])
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    u fedis.users;
BEGIN
    SELECT * INTO u FROM fedis.users WHERE email = mailbox FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    IF u.state = 'pending' AND NOT u.mail_verified AND u.handoff_digest = handoff AND u.mail_digest = confirmation
        AND u.mail_session = identifier AND least(u.handoff_expires_at,u.mail_until) > clock_timestamp()
        AND EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id IS NULL) THEN
        UPDATE fedis.users SET mail_verified = true WHERE id = u.id;
    ELSIF u.state <> 'active' OR handoff IS NOT NULL OR confirmation IS NOT NULL
        OR NOT EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id = u.id AND fresh) THEN
        RETURN;
    END IF;
    RETURN QUERY SELECT u.id, u.passkey_handle::text,
        ARRAY(SELECT credential_id FROM fedis.passkeys WHERE user_id = u.id);
END
$$;
