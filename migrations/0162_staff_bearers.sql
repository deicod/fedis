-- Let the instance's own pages act for staff, and tell clients what an
-- appointment covers.

-- Settings and rules belong to the instance as a whole, so there is one target.
ALTER TABLE fedis.staff_permissions DROP CONSTRAINT staff_permissions_check,
    ADD CONSTRAINT staff_permissions_check CHECK (
        action IN ('read_report','assign_report','resolve_report','moderate_post',
            'moderate_account','warn','manage_domain','review_appeal','read_audit')
        OR (action IN ('instance_admin','manage_instance') AND target = 'instance'));

CREATE OR REPLACE FUNCTION fedis.authorize_staff(bearer bytea, browser bytea, op text, subject text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
    profile fedis.staff_profiles;
    required text;
BEGIN
    IF subject IS NULL OR (bearer IS NULL) = (browser IS NULL)
        OR current_setting('transaction_isolation') <> 'read committed' THEN RETURN NULL; END IF;
    IF browser IS NOT NULL THEN
        SELECT user_id INTO person FROM fedis.browser_sessions WHERE digest = browser;
    ELSE
        SELECT m.user_id INTO person FROM fedis.user_tokens t
            JOIN fedis.account_memberships m ON m.id = t.membership_id WHERE t.token_digest = bearer;
    END IF;
    PERFORM 1 FROM fedis.users WHERE id = person AND state = 'active' FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT p.* INTO profile FROM fedis.staff_profiles p
        JOIN fedis.staff_permissions g USING (user_id)
        JOIN fedis.account_memberships m ON m.id = p.membership_id AND m.user_id = p.user_id
        JOIN fedis.accounts a ON a.id = m.account_id
        WHERE p.user_id = person AND NOT a.suspended AND (
          (g.action='instance_admin' AND op IN ('read_report','assign_report','resolve_report',
            'moderate_post','moderate_account','warn','manage_domain','read_domain','review_appeal',
            'read_audit','manage_instance'))
          OR (g.action<>'instance_admin' AND g.action = CASE WHEN op='read_domain' THEN 'manage_domain' ELSE op END
          AND g.target = subject))
        FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;

    IF browser IS NOT NULL THEN
        IF fedis.staff_session(browser, profile.membership_id) THEN RETURN person; END IF;
        RETURN NULL;
    END IF;

    -- The reference has no scope for settings. Only the general one covers them.
    required := CASE
        WHEN op = 'read_report' THEN 'admin:read:reports'
        WHEN op IN ('assign_report','resolve_report') THEN 'admin:write:reports'
        WHEN op IN ('moderate_post','moderate_account','warn') THEN 'admin:write:accounts'
        WHEN op = 'read_domain' THEN 'admin:read:domain_blocks'
        WHEN op = 'manage_domain' THEN 'admin:write:domain_blocks'
        WHEN op = 'review_appeal' THEN 'admin:write:appeals'
        WHEN op = 'read_audit' THEN 'admin:read:audit'
        WHEN op = 'manage_instance' THEN 'admin:write'
    END;
    PERFORM 1 FROM fedis.user_tokens t JOIN fedis.oauth_applications a ON a.id = t.application_id
        WHERE t.token_digest = bearer AND t.membership_id = profile.membership_id
          AND t.grant_generation = a.grant_generation AND t.scopes <@ a.scopes
          AND t.scopes && ARRAY[required, split_part(required, ':', 1) || ':' || split_part(required, ':', 2)]
        FOR SHARE;
    IF FOUND THEN RETURN person; END IF;
    RETURN NULL;
END
$$;

-- The role of one member in the terms of the reference's UserRole. Colleagues
-- on the same profile have none. Its lowest bit, administrator, would promise
-- everything the reference can do, so nobody gets it.
CREATE FUNCTION fedis.staff_role(member bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object(
        'id', CASE WHEN count(*) = 0 THEN '-99' WHEN bool_or(g.action = 'instance_admin') THEN '1' ELSE '2' END,
        'name', CASE WHEN count(*) = 0 THEN '' WHEN bool_or(g.action = 'instance_admin')
            THEN 'Administrator' ELSE 'Staff' END,
        'color', '',
        'permissions', coalesce(bit_or(r.bits), 0)::text,
        'highlighted', false,
        'collection_limit', 0)
    FROM fedis.staff_profiles p
    JOIN fedis.staff_permissions g ON g.user_id = p.user_id
    JOIN (VALUES
        ('read_audit', 4), -- view_audit_log
        ('read_report', 16), ('assign_report', 16), ('resolve_report', 16),
        ('moderate_post', 16), -- manage_reports
        ('manage_domain', 32), -- manage_federation
        ('review_appeal', 512), -- manage_appeals
        ('moderate_account', 1024), ('warn', 1024), -- manage_users
        ('manage_instance', 64 + 128 + 4096) -- manage_settings, manage_blocks, manage_rules
    ) r(action, bits) ON g.action IN (r.action, 'instance_admin')
    WHERE p.membership_id = member;
END;
REVOKE ALL ON FUNCTION fedis.staff_role(bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.member_credentials(member bigint) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT
        (jsonb_build_object('header', '', 'header_static', '') ||
         fedis.profile_card(a.id,NULL,'read:accounts')::jsonb || jsonb_build_object(
            'created_at', to_char(to_timestamp((a.id >> 16)/1000.0) AT TIME ZONE 'UTC',
                                  'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'emojis', '[]'::jsonb, 'role', fedis.staff_role(m.id),
            'discoverable', a.discoverable,
            'source', jsonb_build_object('note', a.bio, 'fields', fedis.account_fields(a.id,true),
                'indexable', a.indexable, 'sensitive', false,
                'privacy', coalesce(d.privacy, CASE WHEN a.locked THEN 'private' ELSE 'public' END),
                'home_order', coalesce(d.home_order, 'activity'),
                'language', d.language, 'quote_policy', d.quote_policy)
        ))::text
    FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
    LEFT JOIN fedis.posting_defaults d ON d.membership_id=m.id
    WHERE m.id=member;
END;

-- A bearer of the instance's own pages belongs either to a browser grant and
-- acts as a client, or to a login and acts as staff. Neither can turn into the
-- other, whatever the application may hold.
UPDATE fedis.oauth_applications SET scopes = scopes || ARRAY['admin:read','admin:write'] WHERE id = 0;
ALTER TABLE fedis.issued_tokens
    ADD COLUMN session_id bigint REFERENCES fedis.browser_sessions(id) ON DELETE CASCADE,
    DROP CONSTRAINT token_origin,
    ADD CONSTRAINT token_origin CHECK (CASE WHEN application_id = 0
        THEN expires_at IS NOT NULL AND num_nonnulls(code_digest, callback, s256) = 0
            AND num_nonnulls(grant_id, session_id) = 1
            AND scopes <@ CASE WHEN session_id IS NULL THEN ARRAY['read','write','follow','push']
                ELSE ARRAY['admin:read','admin:write'] END
        ELSE num_nulls(code_digest, callback) = 0
            AND num_nonnulls(grant_id, session_id, expires_at) = 0 END);
CREATE INDEX tokens_by_session ON fedis.issued_tokens(session_id, created_at)
    WHERE session_id IS NOT NULL;

-- Check the login and the appointment exactly as consent to admin scopes does.
-- use_session holds the user, staff_session the appointment, membership and
-- profile. A withdrawal therefore finds the bearer or prevents it.
CREATE FUNCTION fedis.elevate_browser(browser bytea, chosen bigint, bearer bytea)
RETURNS TABLE(granted text[], seconds integer)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    s fedis.browser_sessions;
    issued timestamptz;
BEGIN
    -- A withdrawal that commits during the wait must be visible afterwards.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed required';
    END IF;
    PERFORM 1 FROM fedis.use_session(browser);
    IF fedis.staff_session(browser, chosen) IS NOT TRUE THEN RETURN; END IF;
    SELECT * INTO STRICT s FROM fedis.browser_sessions WHERE digest = browser;
    issued := clock_timestamp();
    DELETE FROM fedis.issued_tokens WHERE session_id = s.id AND (expires_at <= issued
        OR token_digest IN (SELECT token_digest FROM fedis.issued_tokens
            WHERE session_id = s.id ORDER BY created_at DESC, token_digest OFFSET 31));
    RETURN QUERY INSERT INTO fedis.issued_tokens AS t (token_digest, membership_id, application_id,
            grant_generation, scopes, session_id, expires_at)
        SELECT bearer, chosen, a.id, a.grant_generation, ARRAY['admin:read','admin:write'], s.id,
            least(issued + interval '30 minutes', s.idle_until, s.ends_at)
        FROM fedis.oauth_applications a WHERE a.id = 0
        RETURNING t.scopes, floor(extract(epoch FROM t.expires_at - issued))::integer;
END
$$;
REVOKE ALL ON FUNCTION fedis.elevate_browser(bytea,bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.elevate_browser(bytea,bigint,bytea) TO fedis_runtime;
