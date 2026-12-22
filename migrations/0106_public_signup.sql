-- Only the instance owner can opt in. No account, actor URI or membership
-- exists until both the mailbox and a discoverable credential are verified.
ALTER TABLE fedis.instance ADD COLUMN public_signup boolean NOT NULL DEFAULT false;

CREATE TABLE fedis.signup_requests (
    browser bytea PRIMARY KEY REFERENCES fedis.browser_sessions ON DELETE CASCADE,
    email text COLLATE "C" NOT NULL,
    proof bytea NOT NULL CHECK (octet_length(proof)=32),
    expires timestamptz NOT NULL,
    handle uuid,
    username text
);
CREATE INDEX signup_expiry ON fedis.signup_requests(expires);
CREATE TABLE fedis.signup_outbox (
    job_id bigint PRIMARY KEY REFERENCES fedis.jobs ON DELETE CASCADE,
    browser bytea UNIQUE NOT NULL,
    payload bytea NOT NULL CHECK (octet_length(payload) BETWEEN 40 AND 256)
);
-- Independent of cookie deletion and server restarts.
CREATE TABLE fedis.signup_limits (
    mailbox_hash bytea PRIMARY KEY,
    retry_at timestamptz NOT NULL
);
CREATE INDEX signup_retry ON fedis.signup_limits(retry_at);
REVOKE ALL ON fedis.signup_requests,fedis.signup_outbox,fedis.signup_limits
    FROM PUBLIC,fedis_runtime,fedis_operator;

CREATE FUNCTION fedis.cancel_signup() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME='instance' THEN
        DELETE FROM fedis.signup_requests;
    ELSIF TG_TABLE_NAME='browser_sessions' THEN
        DELETE FROM fedis.signup_requests WHERE browser=OLD.digest;
    ELSE
        DELETE FROM fedis.jobs j USING fedis.signup_outbox o
            WHERE o.job_id=j.id AND o.browser=OLD.browser;
    END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.cancel_signup() FROM PUBLIC;
CREATE TRIGGER signup_closed AFTER UPDATE OF public_signup ON fedis.instance
    FOR EACH ROW WHEN (NOT NEW.public_signup) EXECUTE FUNCTION fedis.cancel_signup();
CREATE TRIGGER signup_rotation BEFORE UPDATE OF digest ON fedis.browser_sessions
    FOR EACH ROW WHEN (OLD.digest<>NEW.digest) EXECUTE FUNCTION fedis.cancel_signup();
CREATE TRIGGER cancel_signup_mail AFTER DELETE OR UPDATE OF handle ON fedis.signup_requests
    FOR EACH ROW EXECUTE FUNCTION fedis.cancel_signup();

CREATE FUNCTION fedis.request_signup(identifier bytea, mailbox text, confirmation bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.instance WHERE public_signup FOR SHARE)
        OR NOT EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id IS NULL)
        OR length(mailbox)>254 OR length(split_part(mailbox,'@',1))>64
        OR mailbox COLLATE "C" !~ '^[a-z0-9_+-]+([.][a-z0-9_+-]+)*@([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?[.])+[a-z]{2,63}$'
    THEN RAISE EXCEPTION 'invalid signup'; END IF;

    -- Switching addresses always abandons the previous request, including
    -- when the new address is in use. Its old code must not reveal eligibility.
    DELETE FROM fedis.signup_requests WHERE browser=identifier AND email<>mailbox;
    INSERT INTO fedis.signup_limits VALUES(sha256(convert_to(mailbox,'UTF8')),clock_timestamp()+interval '2 minutes')
        ON CONFLICT(mailbox_hash) DO UPDATE SET retry_at=excluded.retry_at
        WHERE fedis.signup_limits.retry_at<=clock_timestamp();
    IF NOT FOUND OR EXISTS (SELECT FROM fedis.users WHERE email=mailbox) THEN RETURN false; END IF;
    DELETE FROM fedis.signup_requests WHERE browser=identifier;
    INSERT INTO fedis.signup_requests(browser,email,proof,expires)
        VALUES(identifier,mailbox,confirmation,clock_timestamp()+interval '15 minutes');
    RETURN true;
END
$$;

CREATE FUNCTION fedis.queue_signup(mailbox text, kind text, confirmation bytea, identifier bytea, encrypted bytea)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    job bigint;
BEGIN
    IF kind IS DISTINCT FROM 'signup' OR NOT EXISTS (SELECT FROM fedis.signup_requests
        WHERE browser=identifier AND proof=confirmation AND email=mailbox AND handle IS NULL
          AND expires>clock_timestamp() FOR UPDATE) THEN RAISE EXCEPTION 'invalid signup mail'; END IF;
    INSERT INTO fedis.jobs(kind,work_id) VALUES('mail',nextval('fedis.mail_work')) RETURNING id INTO job;
    INSERT INTO fedis.signup_outbox VALUES(job,identifier,encrypted);
END
$$;

CREATE FUNCTION fedis.prepare_outgoing_mail(job bigint, lease bigint)
RETURNS TABLE(mailbox text, kind text, digest bytea, encrypted bytea, remaining_ms bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.signup_outbox WHERE job_id=job) THEN
        RETURN QUERY SELECT * FROM fedis.prepare_mail(job,lease);
        RETURN;
    END IF;
    IF NOT fedis.lock_job(job,lease) THEN RETURN; END IF;
    RETURN QUERY
        SELECT r.email,'signup'::text,r.proof,o.payload,
            floor(extract(epoch FROM (least(r.expires,s.ends_at,s.idle_until,j.lease_until)
                -clock_timestamp()))*1000)::bigint
        FROM fedis.signup_outbox o JOIN fedis.signup_requests r USING(browser)
        JOIN fedis.jobs j ON j.id=o.job_id JOIN fedis.browser_sessions s ON s.digest=r.browser
        WHERE o.job_id=job AND lease<=8 AND r.handle IS NULL AND s.user_id IS NULL
          AND least(r.expires,s.ends_at,s.idle_until)>clock_timestamp()
          AND NOT EXISTS (SELECT FROM fedis.users WHERE email=r.email)
          AND EXISTS (SELECT FROM fedis.instance WHERE public_signup);
    IF NOT FOUND THEN
        DELETE FROM fedis.jobs WHERE id=job AND fedis.jobs.kind='mail' AND generation=lease;
    END IF;
END
$$;

-- A retry must present the same proof and starts a new ceremony. Binding a
-- new UUID invalidates any earlier response, even for the same username.
CREATE FUNCTION fedis.signup_target(identifier bytea, mailbox text, confirmation bytea, requested text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    target text;
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.instance WHERE public_signup FOR SHARE)
        OR NOT EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id IS NULL)
        OR requested IS NULL OR requested COLLATE "C" !~ '^[a-z0-9_]{1,30}$'
        OR requested IN ('admin','administrator','root','system','support','moderator','staff','abuse','postmaster')
        OR EXISTS (SELECT FROM fedis.account_ids a CROSS JOIN fedis.instance i
            WHERE a.actor_uri='https://'||i.domain||'/users/'||requested)
        OR EXISTS (SELECT FROM fedis.users WHERE email=mailbox) THEN RETURN NULL; END IF;
    UPDATE fedis.signup_requests SET handle=gen_random_uuid(),username=requested
        WHERE browser=identifier AND email=mailbox AND proof=confirmation AND expires>clock_timestamp()
        RETURNING handle::text INTO target;
    RETURN target;
END
$$;

CREATE FUNCTION fedis.activate_signup(identifier bytea, target text, credential bytea, material text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    r fedis.signup_requests;
    person bigint;
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.instance WHERE public_signup FOR SHARE)
        OR NOT EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id IS NULL)
        THEN RETURN false; END IF;
    DELETE FROM fedis.signup_requests WHERE browser=identifier AND handle::text=target
        AND expires>clock_timestamp() RETURNING * INTO r;
    IF NOT FOUND THEN RETURN false; END IF;
    -- Reuse the audited owner provisioning path. Its temporary handoff is
    -- random, never issued and cleared before this transaction can commit.
    person:=fedis.provision_owner(r.email,r.username,sha256(uuid_send(gen_random_uuid())));
    UPDATE fedis.users SET passkey_handle=r.handle,state='active',handoff_digest=NULL,handoff_expires_at=NULL
        WHERE id=person;
    INSERT INTO fedis.passkeys(credential_id,user_id,passkey) VALUES(credential,person,material);
    IF r.expires<=clock_timestamp() THEN RAISE EXCEPTION 'signup expired'; END IF;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.clean_signups() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
BEGIN
    DELETE FROM fedis.signup_requests WHERE browser IN
        (SELECT browser FROM fedis.signup_requests WHERE expires<=clock_timestamp()
         ORDER BY expires LIMIT 64 FOR UPDATE SKIP LOCKED);
    DELETE FROM fedis.signup_limits WHERE mailbox_hash IN
        (SELECT mailbox_hash FROM fedis.signup_limits WHERE retry_at<=clock_timestamp()
         ORDER BY retry_at LIMIT 64 FOR UPDATE SKIP LOCKED);
END
$$;
REVOKE ALL ON FUNCTION fedis.request_signup(bytea,text,bytea),fedis.queue_signup(text,text,bytea,bytea,bytea),
    fedis.prepare_outgoing_mail(bigint,bigint),fedis.signup_target(bytea,text,bytea,text),
    fedis.activate_signup(bytea,text,bytea,text),fedis.clean_signups() FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.request_signup(bytea,text,bytea),fedis.queue_signup(text,text,bytea,bytea,bytea),
    fedis.prepare_outgoing_mail(bigint,bigint),fedis.signup_target(bytea,text,bytea,text),
    fedis.activate_signup(bytea,text,bytea,text),fedis.clean_signups() TO fedis_runtime;
