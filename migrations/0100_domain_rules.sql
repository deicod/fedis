-- Only active rules. A recreated rule has a fresh identity, so old work
-- cannot become current even if all the settings happen to match again.
CREATE TABLE fedis.domain_rules (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    domain text COLLATE "C" UNIQUE NOT NULL CHECK (length(domain)<=253 AND
        domain ~ '^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?([.][a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)*$'),
    revision bigint NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_by bigint NOT NULL,
    source text NOT NULL DEFAULT 'manual' CHECK (source='manual'),
    severity text NOT NULL CHECK (severity IN ('noop','silence','suspend')),
    reject_media boolean NOT NULL,
    reject_reports boolean NOT NULL,
    obfuscate boolean NOT NULL,
    private_comment text NOT NULL CHECK (length(private_comment)<=1000),
    public_comment text NOT NULL CHECK (length(public_comment)<=1000)
);
CREATE TABLE fedis.domain_cleanup (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    rule_id bigint NOT NULL,
    revision bigint NOT NULL,
    after_source bytea NOT NULL DEFAULT ''
);
REVOKE ALL ON fedis.domain_rules,fedis.domain_cleanup FROM PUBLIC,fedis_runtime,fedis_operator;

ALTER TABLE fedis.audit_events DROP CONSTRAINT audit_events_action_check,
    ADD CHECK (action IN ('set_staff','remove_staff','read_audit','read_report',
        'read_evidence','assign_to_self','unassign','resolve','reopen','account_action','reverse_action',
        'read_appeal','approve','reject','manage_domain'));

-- The same exact target grant, but distinct token scopes for inspection
-- and mutation. Neither the list nor a guessed id confers authority.
CREATE OR REPLACE FUNCTION fedis.authorize_staff(bearer bytea, browser bytea, op text, subject text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
    profile fedis.staff_profiles;
    required text;

BEGIN
    IF (bearer IS NULL) = (browser IS NULL)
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
        WHERE p.user_id = person AND NOT a.suspended AND g.action = CASE WHEN op='read_domain' THEN 'manage_domain' ELSE op END
          AND g.target = subject
        FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;

    IF browser IS NOT NULL THEN
        IF fedis.staff_session(browser, profile.membership_id) THEN RETURN person; END IF;
        RETURN NULL;
    END IF;

    required := CASE
        WHEN op = 'read_report' THEN 'admin:read:reports'
        WHEN op IN ('assign_report','resolve_report') THEN 'admin:write:reports'
        WHEN op IN ('moderate_post','moderate_account','warn') THEN 'admin:write:accounts'
        WHEN op = 'read_domain' THEN 'admin:read:domain_blocks'
        WHEN op = 'manage_domain' THEN 'admin:write:domain_blocks'
        WHEN op = 'review_appeal' THEN 'admin:write:appeals'
        WHEN op = 'read_audit' THEN 'admin:read:audit'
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

CREATE FUNCTION fedis.read_domains(bearer bytea, item bigint, before_id bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    result jsonb := '[]';
    rule fedis.domain_rules;
BEGIN
    FOR rule IN
        SELECT r.* FROM fedis.user_tokens t
        JOIN fedis.staff_profiles p ON p.membership_id=t.membership_id
        JOIN fedis.staff_permissions g ON g.user_id=p.user_id AND g.action='manage_domain'
        JOIN fedis.domain_rules r ON r.domain=g.target
        WHERE t.token_digest=bearer AND (item IS NULL OR r.id=item)
            AND (before_id IS NULL OR r.id<before_id)
        ORDER BY r.id DESC LIMIT 100 FOR SHARE OF r
    LOOP
        IF fedis.authorize_staff(bearer,NULL,'read_domain',rule.domain) IS NULL THEN RETURN NULL; END IF;
        result := result || (to_jsonb(rule)-'created_by' || jsonb_build_object('id',rule.id::text));
    END LOOP;
    IF item IS NOT NULL THEN RETURN (result->0)::text; END IF;
    RETURN result::text;
END
$$;

CREATE FUNCTION fedis.change_domain(bearer bytea, item bigint, host text, patch jsonb, expected bigint)
RETURNS TABLE(code integer,payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    actor bigint;
    prior fedis.domain_rules;
    updated fedis.domain_rules;
    omitted CONSTANT text[] := ARRAY['private_comment','public_comment','created_by'];
    work bigint;
BEGIN
    IF item IS NOT NULL THEN
        SELECT * INTO prior FROM fedis.domain_rules WHERE id=item FOR UPDATE;
        host := prior.domain;
    END IF;
    actor := fedis.authorize_staff(bearer,NULL,'manage_domain',host);
    IF actor IS NULL THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
    -- Serialize short publication transactions with authorized changes.
    -- Never hold this lock during DNS, network I/O or media processing.
    PERFORM pg_advisory_xact_lock(1178944585,100);
    IF expected IS NOT NULL AND prior.revision IS DISTINCT FROM expected THEN
        RETURN QUERY SELECT 409,NULL::text; RETURN;
    END IF;
    IF item IS NULL THEN
        INSERT INTO fedis.domain_rules(domain,created_by,severity,reject_media,reject_reports,
            obfuscate,private_comment,public_comment)
        VALUES(host,actor,patch->>'severity',coalesce((patch->>'reject_media')::boolean,false),
            coalesce((patch->>'reject_reports')::boolean,false),coalesce((patch->>'obfuscate')::boolean,false),
            coalesce(patch->>'private_comment',''),coalesce(patch->>'public_comment',''))
        ON CONFLICT(domain) DO NOTHING RETURNING * INTO updated;
        IF NOT FOUND THEN RETURN QUERY SELECT 409,NULL::text; RETURN; END IF;
    ELSIF patch IS NULL THEN
        DELETE FROM fedis.domain_rules WHERE id=item;
    ELSE
        UPDATE fedis.domain_rules SET revision=revision+1,
            severity=coalesce(patch->>'severity',severity),
            reject_media=coalesce((patch->>'reject_media')::boolean,reject_media),
            reject_reports=coalesce((patch->>'reject_reports')::boolean,reject_reports),
            obfuscate=coalesce((patch->>'obfuscate')::boolean,obfuscate),
            private_comment=coalesce(patch->>'private_comment',private_comment),
            public_comment=coalesce(patch->>'public_comment',public_comment)
        WHERE id=item RETURNING * INTO updated;
    END IF;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,old_state,new_state)
    VALUES(actor,actor,'manage_domain','moderation',
        CASE WHEN prior.id IS NOT NULL THEN to_jsonb(prior)-omitted END,
        CASE WHEN updated.id IS NOT NULL THEN to_jsonb(updated)-omitted END);
    IF updated.reject_media OR updated.severity='suspend' THEN
        INSERT INTO fedis.domain_cleanup(rule_id,revision) VALUES(updated.id,updated.revision)
            RETURNING id INTO work;
        PERFORM fedis.enqueue('domain_cleanup',work);
    END IF;
    RETURN QUERY SELECT 200,CASE WHEN updated.id IS NULL THEN '{}' ELSE
        (to_jsonb(updated)-omitted || jsonb_build_object('id',updated.id::text))::text END;
END
$$;
REVOKE ALL ON FUNCTION fedis.read_domains(bytea,bigint,bigint),
    fedis.change_domain(bytea,bigint,text,jsonb,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.read_domains(bytea,bigint,bigint),
    fedis.change_domain(bytea,bigint,text,jsonb,bigint) TO fedis_runtime;

-- Input URLs have already passed canonical HTTPS validation. Only match
-- complete DNS labels. Ancestry is bounded by the DNS name length.
CREATE FUNCTION fedis.origin_host(uri text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
RETURN lower(rtrim(substring(uri FROM '^https://([^/:?#]+)'),'.'));

CREATE FUNCTION fedis.domain_limits(host text)
RETURNS TABLE(suspended boolean, silenced boolean, media boolean, reports boolean)
LANGUAGE sql STABLE ROWS 1 SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH RECURSIVE names(name) AS (
        SELECT host WHERE length(host)<=253
        UNION ALL
        SELECT substr(name,strpos(name,'.')+1) FROM names WHERE strpos(name,'.')>0
    )
    SELECT coalesce(bool_or(severity='suspend'),false),coalesce(bool_or(severity='silence'),false),
           coalesce(bool_or(reject_media),false),coalesce(bool_or(reject_reports),false)
    FROM names JOIN fedis.domain_rules ON domain=name;
END;

CREATE FUNCTION fedis.permit_origins(actor text, destination text, operation text)
RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT NOT EXISTS (SELECT FROM (SELECT fedis.origin_host(actor) AS host
        UNION SELECT fedis.origin_host(destination)) origins
        CROSS JOIN LATERAL fedis.domain_limits(host) r
        WHERE host IS NULL OR length(host)>253 OR r.suspended OR (operation='media' AND r.media)
            OR (operation='report' AND r.reports));
END;
REVOKE ALL ON FUNCTION fedis.origin_host(text),fedis.domain_limits(text),
    fedis.permit_origins(text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.permit_origins(text,text,text) TO fedis_runtime;

-- Preserve the account row and its independent suspension bit. All existing
-- visibility checks, including locked reads, must see the composed state.
CREATE VIEW fedis.effective_accounts AS
    SELECT a.id,a.kind,a.username,
        a.suspended OR (a.kind='remote' AND EXISTS (
            SELECT FROM fedis.account_ids i CROSS JOIN LATERAL
                fedis.domain_limits(fedis.origin_host(i.actor_uri)) r
            WHERE i.id=a.id AND r.suspended)) AS suspended,
        a.locked,a.indexable,a.display_name,a.bio,a.discoverable,a.notification_policy,
        a.bot,a.silenced,a.origin_suspended
    FROM fedis.accounts a;
REVOKE ALL ON fedis.effective_accounts FROM PUBLIC,fedis_runtime,fedis_operator;

-- Rebind the account reads in migration-owned functions, including parsed
-- BEGIN ATOMIC bodies. Keep profile writers on the base table and batch
-- post reads separately. CREATE OR REPLACE retains the original grants.
DO $$
DECLARE
    definition text;
BEGIN
    FOR definition IN SELECT pg_get_functiondef(oid) FROM pg_proc
        WHERE pronamespace='fedis'::regnamespace AND proowner=current_user::regrole
            AND prokind='f' AND proname NOT IN ('apply_suspension','cache_actor','cache_origin_actor','visible_posts')
    LOOP
        IF definition LIKE '%fedis.accounts%' AND definition LIKE '%suspended%' THEN
            EXECUTE replace(regexp_replace(definition,'\maccounts[.]','effective_accounts.','g'),
                'fedis.accounts','fedis.effective_accounts');
        END IF;
    END LOOP;
END
$$;

CREATE OR REPLACE VIEW fedis.public_search AS
    SELECT d.post_id,d.terms FROM fedis.post_search d
    JOIN fedis.posts p ON p.id=d.post_id JOIN fedis.effective_accounts a ON a.id=p.author_id
    WHERE d.public_entry AND a.indexable AND NOT a.suspended
        AND p.audience='public' AND p.deleted_at IS NULL AND p.boost_of_id IS NULL;

CREATE OR REPLACE FUNCTION fedis.restricted(subject bigint, restriction text) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN EXISTS (SELECT FROM fedis.account_decisions
    WHERE account_id=subject AND action=restriction AND reversed_at IS NULL)
    OR (restriction='silence' AND EXISTS (
        SELECT FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
        CROSS JOIN LATERAL fedis.domain_limits(fedis.origin_host(i.actor_uri)) r
        WHERE a.id=subject AND a.kind='remote' AND r.silenced));

-- Every returned cache entry and every publication uses the live rule.
-- Old opaque source hashes have no origin metadata. Retire the bounded
-- disposable cache on upgrade; the orphan sweep recovers its files.
DELETE FROM fedis.remote_cache;
ALTER TABLE fedis.remote_cache ADD COLUMN actor_host text, ADD COLUMN file_host text;
CREATE OR REPLACE FUNCTION fedis.remote_file(target bigint, rev bigint, pos integer, small boolean,
    digest bytea, claim boolean)
RETURNS TABLE(author text, destination text, reader text, icon boolean, sid bytea,
    result text, lease text, discarded text[], object_key text, byte_count bigint, mime text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    item fedis.remote_cache;
    victim fedis.remote_cache;
    used bigint;
    entries int;
    pending bigint;
    reserve CONSTANT bigint := 17825792; -- 17 MiB sandbox output ceiling
BEGIN
    IF pos NOT BETWEEN 1 AND 4 THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF claim THEN
        -- Serialize reservations and eviction, never transfers or ordinary hits.
        PERFORM pg_advisory_xact_lock(1178944585,75);
    END IF;
    SELECT a.actor_uri, CASE WHEN use_icon THEN doc->>'icon' ELSE doc->>'url' END,
        CASE WHEN restricted THEN r.actor_uri END, use_icon
    INTO author,destination,reader,icon
    FROM fedis.visible_posts(ARRAY[target],digest) v
    JOIN fedis.remote_documents d ON d.post_id=v.post_id AND d.revision=rev
    JOIN fedis.account_ids a ON a.id=v.author
    LEFT JOIN fedis.account_ids r ON r.id=v.viewer
    CROSS JOIN LATERAL (SELECT d.documents->(pos-1) AS doc,
        v.audience_name NOT IN ('public','unlisted') AS restricted) facts
    CROSS JOIN LATERAL (SELECT small AND doc ? 'icon' AND doc->>'icon' <> doc->>'url'
        AND (NOT restricted OR split_part(a.actor_uri,'/',3)=split_part(doc->>'icon','/',3))
        AS use_icon) choice
    WHERE doc IS NOT NULL AND (NOT restricted OR r.actor_uri IS NOT NULL);
    IF NOT FOUND OR NOT fedis.permit_origins(author,destination,'media') THEN RETURN; END IF;
    sid := sha256(convert_to(jsonb_build_array(target,rev,pos,author,destination,reader,icon)::text,'UTF8'));
    SELECT * INTO item FROM fedis.remote_cache WHERE source=sid AND expires>clock_timestamp();
    IF FOUND THEN
        result := item.state;
        object_key := CASE WHEN small THEN item.preview_key ELSE item.full_key END;
        byte_count := CASE WHEN small THEN item.preview_size ELSE item.bytes-item.preview_size END;
        mime := CASE WHEN small THEN 'image/png' ELSE item.full_type END;
    ELSIF NOT claim THEN
        result := 'miss';
    ELSE
        discarded := ARRAY[]::text[];
        SELECT coalesce(sum(bytes),0),count(*),
            coalesce(sum(bytes) FILTER (WHERE state='pending' AND expires>clock_timestamp()),0)
        INTO used,entries,pending FROM fedis.remote_cache;
        IF pending+reserve>134217728 THEN
            result := 'busy';
            RETURN NEXT;
            RETURN;
        END IF;
        FOR victim IN SELECT * FROM fedis.remote_cache
            WHERE state<>'pending' OR expires<=clock_timestamp() ORDER BY expires
        LOOP
            EXIT WHEN victim.expires>clock_timestamp() AND used+reserve<=134217728 AND entries<1024;
            DELETE FROM fedis.remote_cache WHERE source=victim.source;
            used := used-victim.bytes;
            entries := entries-1;
            discarded := discarded || array_remove(ARRAY[victim.full_key,victim.preview_key],NULL);
        END LOOP;
        IF used+reserve>134217728 OR entries>=1024 THEN
            result := 'busy';
        ELSE
            INSERT INTO fedis.remote_cache(source,ticket,state,expires,bytes,actor_host,file_host)
                VALUES(sid,gen_random_uuid(),'pending',clock_timestamp()+interval '45 seconds',reserve,
                    fedis.origin_host(author),fedis.origin_host(destination))
                RETURNING ticket::text INTO lease;
            result := 'fetch';
        END IF;
    END IF;
    RETURN NEXT;
END
$$;

-- Maintain policy-before-cache lock order on both claim and completion.
CREATE OR REPLACE FUNCTION fedis.finish_remote_file(target bigint, rev bigint, pos integer, small boolean,
    digest bytea, lease text, outcome text, original text, original_size bigint,
    content_type text, preview text, preview_bytes bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    PERFORM pg_advisory_xact_lock(1178944585,75);
    UPDATE fedis.remote_cache SET ticket=NULL,state=outcome,
        expires=clock_timestamp()+CASE WHEN outcome='ready' THEN interval '1 day'
            WHEN outcome='missing' THEN interval '30 seconds' ELSE interval '2 seconds' END,
        full_key=original,full_type=content_type,preview_key=preview,
        bytes=original_size+preview_bytes,preview_size=preview_bytes
    WHERE ticket=lease::uuid AND expires>clock_timestamp()
      AND source=(SELECT sid FROM fedis.remote_file(target,rev,pos,small,digest,false));
    RETURN FOUND;
END
$$;

-- Scan a bounded keyset page, including nonmatches. The rule lock pins
-- just this revision until the lease, cursor and deletions commit.
CREATE FUNCTION fedis.cleanup_domain(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    work fedis.domain_cleanup;
    rule fedis.domain_rules;
    page bytea[];
BEGIN
    IF NOT fedis.lock_job(job,token) THEN RAISE insufficient_privilege; END IF;
    SELECT c.* INTO STRICT work FROM fedis.domain_cleanup c JOIN fedis.jobs j ON j.work_id=c.id
        WHERE j.id=job AND j.kind='domain_cleanup' FOR UPDATE OF c;
    SELECT * INTO rule FROM fedis.domain_rules WHERE id=work.rule_id AND revision=work.revision
        AND (severity='suspend' OR reject_media) FOR SHARE;
    IF FOUND THEN
        PERFORM pg_advisory_xact_lock(1178944585,75);
        page := ARRAY(SELECT source FROM fedis.remote_cache
            WHERE source>work.after_source ORDER BY source LIMIT 64);
        DELETE FROM fedis.remote_cache WHERE source=ANY(page)
            AND (('.'||actor_host) LIKE '%.'||rule.domain OR ('.'||file_host) LIKE '%.'||rule.domain);
        IF cardinality(page)=64 THEN
            UPDATE fedis.domain_cleanup SET after_source=page[64] WHERE id=work.id;
            RETURN true;
        END IF;
    END IF;
    DELETE FROM fedis.domain_cleanup WHERE id=work.id;
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.cleanup_domain(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.cleanup_domain(bigint,bigint) TO fedis_runtime;

-- Enforce current sender policy even on first contact or a delayed job.
ALTER FUNCTION fedis.apply_flag(bigint,bigint,boolean) RENAME TO process_flag;
REVOKE ALL ON FUNCTION fedis.process_flag(bigint,bigint,boolean) FROM fedis_runtime;
CREATE FUNCTION fedis.apply_flag(job bigint, token bigint, permitted boolean) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    actor text;
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    actor := fedis.flag_sender(job,token);
    PERFORM fedis.process_flag(job,token,permitted AND fedis.permit_origins(actor,actor,'report'));
END
$$;
REVOKE ALL ON FUNCTION fedis.apply_flag(bigint,bigint,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.apply_flag(bigint,bigint,boolean) TO fedis_runtime;

ALTER FUNCTION fedis.cache_origin_actor(text,text,text,text,text,text,text,boolean) RENAME TO store_origin_actor;
REVOKE ALL ON FUNCTION fedis.store_origin_actor(text,text,text,text,text,text,text,boolean) FROM fedis_runtime;
CREATE FUNCTION fedis.cache_origin_actor(actor text, username text, host text,
    kid text, pem text, individual text, shared text, withheld boolean)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF NOT fedis.permit_origins(actor,individual,'federation')
        OR (shared IS NOT NULL AND NOT fedis.permit_origins(actor,shared,'federation'))
        THEN RETURN NULL; END IF;
    RETURN fedis.store_origin_actor(actor,username,host,kid,pem,individual,shared,withheld);
END
$$;
REVOKE ALL ON FUNCTION fedis.cache_origin_actor(text,text,text,text,text,text,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.cache_origin_actor(text,text,text,text,text,text,text,boolean) TO fedis_runtime;

-- Gate pre-existing runtime entry points as well as validated discovery.
ALTER FUNCTION fedis.cache_actor(text,text,text,text,text,text,text) RENAME TO store_actor;
REVOKE ALL ON FUNCTION fedis.store_actor(text,text,text,text,text,text,text) FROM fedis_runtime;
CREATE FUNCTION fedis.cache_actor(actor text, username text, host text,
    kid text, pem text, individual text, shared text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF NOT fedis.permit_origins(actor,actor,'federation') THEN RETURN NULL; END IF;
    RETURN fedis.store_actor(actor,username,host,kid,pem,individual,shared);
END
$$;
REVOKE ALL ON FUNCTION fedis.cache_actor(text,text,text,text,text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.cache_actor(text,text,text,text,text,text,text) TO fedis_runtime;

ALTER FUNCTION fedis.import_note(bigint) RENAME TO import_allowed_note;
REVOKE ALL ON FUNCTION fedis.import_allowed_note(bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.import_note(work bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    RETURN fedis.import_allowed_note(work);
END
$$;
REVOKE ALL ON FUNCTION fedis.import_note(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.import_note(bigint) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.update_note(work bigint, expected bigint, fetched text)
RETURNS TABLE(action text, object_uri text, generation bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF fedis.note_retired(work) THEN RETURN; END IF;
    RETURN QUERY SELECT * FROM fedis.update_live_note(work,expected,fetched);
END
$$;

-- Evaluate each distinct remote origin once per status page, including
-- originals of boosts. A local account never inherits a DNS restriction.
CREATE OR REPLACE FUNCTION fedis.visible_posts(targets bigint[], digest bytea, required_scope text)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS (
        SELECT m.account_id AS actor,
            coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok,
            coalesce(d.allowed,d.role IN ('manager','owner')) AS direct_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
        WHERE v.scopes && ARRAY['read',required_scope]
        UNION ALL
        SELECT NULL::bigint,false,false WHERE digest IS NULL
    ), authors AS MATERIALIZED (
        SELECT DISTINCT a.id,a.username,
            CASE WHEN a.kind='remote' THEN fedis.origin_host(i.actor_uri) END AS host
        FROM fedis.posts p LEFT JOIN fedis.posts original ON original.id=p.boost_of_id
        JOIN fedis.accounts a ON a.id IN (p.author_id,original.author_id)
        JOIN fedis.account_ids i ON i.id=a.id
        WHERE p.id=ANY(targets) AND NOT a.suspended
    ), origins AS MATERIALIZED (
        SELECT host,r.suspended,r.silenced FROM (SELECT DISTINCT host FROM authors WHERE host IS NOT NULL) h
        CROSS JOIN LATERAL fedis.domain_limits(host) r
    ), allowed AS MATERIALIZED (
        SELECT a.id,a.username,coalesce(o.silenced,false) AS silenced
        FROM authors a LEFT JOIN origins o USING(host) WHERE o.suspended IS NOT TRUE
    ), facts AS (
        SELECT p.*, a.username, r.*,
            EXISTS (SELECT FROM fedis.post_recipients
                    WHERE post_id=p.id AND account_id=r.actor) AS recipient,
            EXISTS (SELECT FROM fedis.local_follows
                    WHERE follower=r.actor AND followed=p.author_id AND active) AS follows,
            EXISTS (SELECT FROM fedis.local_blocks b
                    WHERE (b.blocker,b.blocked) IN ((r.actor,p.author_id),(p.author_id,r.actor))) AS denied
        FROM fedis.posts p JOIN allowed a ON a.id=p.author_id
        CROSS JOIN reader r
        WHERE p.id=ANY(targets) AND p.deleted_at IS NULL
          AND (required_scope<>'read:search' OR (
              NOT a.silenced AND NOT EXISTS (SELECT FROM fedis.account_decisions d
                  WHERE d.account_id=a.id AND d.action='silence' AND d.reversed_at IS NULL))
              OR a.id=r.actor OR EXISTS (SELECT FROM fedis.local_follows
                  WHERE follower=r.actor AND followed=a.id AND active))
          AND (p.boost_of_id IS NULL OR EXISTS (
              SELECT FROM fedis.posts original JOIN allowed owner ON owner.id=original.author_id
              WHERE original.id=p.boost_of_id AND original.deleted_at IS NULL
                AND original.boost_of_id IS NULL
                AND original.audience IN ('public','unlisted')
                AND NOT EXISTS (SELECT FROM fedis.local_blocks b WHERE (b.blocker,b.blocked)
                    IN ((r.actor,owner.id),(owner.id,r.actor)))))
    )
    SELECT id,author_id,audience,actor,recipient,follows,denied,followers_ok,direct_ok,
        json_build_object('id',id::text,'uri',object_uri,'url',url,
            'account',json_build_object('id',author_id::text,'username',username),
            'created_at',published_at,'edited_at',edited_at,'content',content_html,
            'spoiler_text',spoiler_text,'sensitive',sensitive OR fedis.media_sensitive(author_id,id,version),'language',language)::text
    FROM facts
    WHERE NOT denied AND CASE audience
        WHEN 'public' THEN true
        WHEN 'unlisted' THEN true
        WHEN 'followers' THEN followers_ok AND (actor=author_id OR recipient OR follows)
        WHEN 'direct' THEN direct_ok AND (actor=author_id OR recipient)
        WHEN 'limited' THEN direct_ok AND (actor=author_id OR recipient)
        ELSE false END;
END;
