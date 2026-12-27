CREATE TABLE fedis.email_domain_blocks (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    domain text COLLATE "C" UNIQUE NOT NULL CHECK (length(domain)<=253 AND
        domain ~ '^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?([.][a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)*$'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON fedis.email_domain_blocks FROM PUBLIC,fedis_runtime,fedis_operator;

DO $$
DECLARE
    definition text := pg_get_functiondef('fedis.authorize_staff(bytea,bytea,text,text)'::regprocedure);
    pair text[];
BEGIN
    FOREACH pair SLICE 1 IN ARRAY ARRAY[
        ['''read_audit'',''manage_instance'',''read_instance''',
         '''read_audit'',''manage_instance'',''read_instance'',''read_email_domain'',''manage_email_domain'''],
        ['WHEN op=''read_instance'' THEN ''manage_instance''',
         'WHEN op IN (''read_instance'',''read_email_domain'',''manage_email_domain'') THEN ''manage_instance'''],
        ['WHEN op = ''read_instance'' THEN ''admin:read''', 'WHEN op = ''read_instance'' THEN ''admin:read''
        WHEN op = ''read_email_domain'' THEN ''admin:read:email_domain_blocks''
        WHEN op = ''manage_email_domain'' THEN ''admin:write:email_domain_blocks''']]
    LOOP
        IF strpos(definition, pair[1]) = 0 THEN RAISE EXCEPTION 'unexpected authorize_staff'; END IF;
        definition := replace(definition, pair[1], pair[2]);
    END LOOP;
    EXECUTE definition;
END
$$;

ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','list_accounts','read_account','account_action','post_action','reverse_action',
        'list_appeals','read_appeal','approve','reject','manage_domain','manage_instance','manage_rule',
        'list_domains','read_domain','preview_domain',
        'list_email_domain_blocks','read_email_domain_block','manage_email_domain_block'));

CREATE FUNCTION fedis.email_domain_block_entity(rule fedis.email_domain_blocks) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN jsonb_build_object('id', rule.id::text, 'domain', rule.domain,
    'created_at', fedis.api_time(rule.created_at), 'history', '[]'::jsonb, 'allow_with_approval', false);

CREATE FUNCTION fedis.read_email_domain_blocks(bearer bytea, item bigint, lo bigint, hi bigint,
    newer boolean, amount integer) RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    actor bigint := fedis.authorize_staff(bearer, NULL, 'read_email_domain', 'instance');
    rule fedis.email_domain_blocks;
    shown jsonb;
    named bigint[];
BEGIN
    IF actor IS NULL THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
    IF item IS NOT NULL THEN
        SELECT * INTO rule FROM fedis.email_domain_blocks WHERE id = item;
        IF NOT FOUND THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;
        INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,new_state)
            VALUES(actor,actor,'read_email_domain_block','inspection',
                jsonb_build_object('id',rule.id::text,'domain',rule.domain));
        RETURN QUERY SELECT 200, fedis.email_domain_block_entity(rule)::text;
        RETURN;
    END IF;

    SELECT coalesce(jsonb_agg(fedis.email_domain_block_entity(p.rule) ORDER BY p.id DESC), '[]'),
        coalesce(array_agg(p.id ORDER BY p.id DESC), '{}') INTO shown, named FROM (
            SELECT r AS rule, r.id FROM fedis.email_domain_blocks r
            WHERE r.id > lo AND (hi IS NULL OR r.id < hi)
            ORDER BY CASE WHEN newer THEN r.id END, r.id DESC
            LIMIT least(greatest(amount, 1), 200)
        ) p;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,new_state)
        VALUES(actor,actor,'list_email_domain_blocks','inspection',jsonb_build_object('rules',named));
    RETURN QUERY SELECT 200, shown::text;
END
$$;

CREATE FUNCTION fedis.change_email_domain_block(bearer bytea, item bigint, name text)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint := fedis.authorize_staff(bearer, NULL, 'manage_email_domain', 'instance');
    rule fedis.email_domain_blocks;
    details jsonb;
BEGIN
    IF actor IS NULL THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
    IF (item IS NULL) = (name IS NULL) THEN RETURN QUERY SELECT 422, NULL::text; RETURN; END IF;

    -- Requesting a code and activating an account hold a share lock on this
    -- same row. The subsequent statements see the policy after the lock is taken.
    PERFORM 1 FROM fedis.instance WHERE singleton FOR NO KEY UPDATE;
    IF item IS NULL THEN
        INSERT INTO fedis.email_domain_blocks(domain) VALUES(name)
            ON CONFLICT(domain) DO NOTHING RETURNING * INTO rule;
        IF NOT FOUND THEN RETURN QUERY SELECT 422, NULL::text; RETURN; END IF;
    ELSE
        DELETE FROM fedis.email_domain_blocks WHERE id = item RETURNING * INTO rule;
        IF NOT FOUND THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;
    END IF;
    details := jsonb_build_object('id',rule.id::text,'domain',rule.domain);
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,old_state,new_state)
        VALUES(actor,actor,'manage_email_domain_block','administration',
            CASE WHEN item IS NOT NULL THEN details ELSE '{}'::jsonb END,
            CASE WHEN item IS NULL THEN details ELSE '{}'::jsonb END);
    RETURN QUERY SELECT 200, CASE WHEN item IS NULL THEN fedis.email_domain_block_entity(rule)::text ELSE '{}' END;
END
$$;

-- Preserve the existing mailbox syntax and admit ASCII IDNA top-level labels.
CREATE FUNCTION fedis.valid_owner_mailbox(mailbox text) RETURNS boolean
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
RETURN length(mailbox)<=254 AND length(split_part(mailbox,'@',1))<=64
    AND mailbox COLLATE "C" ~ '^[a-z0-9_+-]+([.][a-z0-9_+-]+)*@([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?[.])+([a-z]{2,63}|xn--[a-z0-9-]{0,58}[a-z0-9])$';

ALTER TABLE fedis.users DROP CONSTRAINT users_email_check,
    ADD CONSTRAINT users_email_check CHECK (fedis.valid_owner_mailbox(email));

-- Check each DNS suffix, including the whole domain. Count without returning
-- early on the first hit. The number of labels is bounded by the address size.
CREATE FUNCTION fedis.signup_domain_blocked(mailbox text) RETURNS boolean
LANGUAGE sql STABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH RECURSIVE suffix(name) AS (
        SELECT split_part(mailbox,'@',2)
        UNION ALL
        SELECT substr(name,strpos(name,'.')+1) FROM suffix WHERE strpos(name,'.')>0
    )
    SELECT count(b.domain)>0 FROM suffix s LEFT JOIN fedis.email_domain_blocks b ON b.domain=s.name;
END;

CREATE OR REPLACE FUNCTION fedis.request_signup(identifier bytea, mailbox text, confirmation bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    blocked boolean;
    occupied boolean;
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.instance WHERE public_signup FOR SHARE)
        OR NOT EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id IS NULL)
        OR fedis.valid_owner_mailbox(mailbox) IS DISTINCT FROM true
    THEN RAISE EXCEPTION 'invalid signup'; END IF;

    -- Switching addresses always abandons the previous request, including
    -- when the new address is unavailable. Its old code must not reveal eligibility.
    DELETE FROM fedis.signup_requests WHERE browser=identifier AND email<>mailbox;
    INSERT INTO fedis.signup_limits VALUES(sha256(convert_to(mailbox,'UTF8')),clock_timestamp()+interval '2 minutes')
        ON CONFLICT(mailbox_hash) DO UPDATE SET retry_at=excluded.retry_at
        WHERE fedis.signup_limits.retry_at<=clock_timestamp();
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT fedis.signup_domain_blocked(mailbox), EXISTS (SELECT FROM fedis.users WHERE email=mailbox)
        INTO blocked, occupied;
    IF blocked OR occupied THEN RETURN false; END IF;
    DELETE FROM fedis.signup_requests WHERE browser=identifier;
    INSERT INTO fedis.signup_requests(browser,email,proof,expires)
        VALUES(identifier,mailbox,confirmation,clock_timestamp()+interval '15 minutes');
    RETURN true;
END
$$;

CREATE OR REPLACE FUNCTION fedis.prepare_outgoing_mail(job bigint, lease bigint)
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
          AND NOT fedis.signup_domain_blocked(r.email)
          AND EXISTS (SELECT FROM fedis.instance WHERE public_signup);
    IF NOT FOUND THEN
        DELETE FROM fedis.jobs WHERE id=job AND fedis.jobs.kind='mail' AND generation=lease;
    END IF;
END
$$;

CREATE OR REPLACE FUNCTION fedis.activate_signup(identifier bytea, target text, credential bytea, material text)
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
    IF NOT FOUND OR fedis.signup_domain_blocked(r.email) THEN RETURN false; END IF;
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

REVOKE ALL ON FUNCTION fedis.email_domain_block_entity(fedis.email_domain_blocks),
    fedis.valid_owner_mailbox(text), fedis.signup_domain_blocked(text),
    fedis.read_email_domain_blocks(bytea,bigint,bigint,bigint,boolean,integer),
    fedis.change_email_domain_block(bytea,bigint,text) FROM PUBLIC,fedis_runtime,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.read_email_domain_blocks(bytea,bigint,bigint,bigint,boolean,integer),
    fedis.change_email_domain_block(bytea,bigint,text) TO fedis_runtime;
