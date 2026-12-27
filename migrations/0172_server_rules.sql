ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','list_accounts','read_account','account_action','post_action','reverse_action',
        'list_appeals','read_appeal','approve','reject','manage_domain','manage_instance','manage_rule',
        'list_domains','read_domain','preview_domain'));

CREATE FUNCTION fedis.domain_covers(parent text, host text) RETURNS boolean
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
RETURN host = parent OR right(host,length(parent)+1) = '.' || parent;

CREATE FUNCTION fedis.domain_entity(rule fedis.domain_rules, comments boolean) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN (to_jsonb(rule) - ARRAY['created_by','private_comment','public_comment'])
    || jsonb_build_object('id', rule.id::text, 'created_at', fedis.api_time(rule.created_at),
        'digest', encode(sha256(convert_to(rule.domain, 'UTF8')), 'hex'))
    || CASE WHEN comments THEN jsonb_build_object('private_comment', rule.private_comment,
        'public_comment', rule.public_comment) ELSE '{}'::jsonb END;

-- Lock a live appointment even for an empty page. For a lookup, a parent
-- appointment only reveals rules on domains it explicitly names.
CREATE FUNCTION fedis.domain_reader(bearer bytea, host text) RETURNS bigint
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.authorize_staff(bearer, NULL, 'read_domain', g.target)
    FROM fedis.user_tokens t JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.staff_permissions g ON g.user_id = m.user_id
    WHERE t.token_digest = bearer AND (g.action = 'instance_admin'
        OR (g.action = 'manage_domain' AND (host IS NULL OR fedis.domain_covers(g.target, host))))
    LIMIT 1;
END;

DROP FUNCTION fedis.read_domains(bytea,bigint,bigint);
CREATE FUNCTION fedis.read_domains(bearer bytea, item bigint, needle text, lo bigint, hi bigint,
    newer boolean, amount integer) RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    actor bigint;
    all_rules boolean;
    rule fedis.domain_rules;
    shown jsonb;
    named bigint[];
BEGIN
    IF item IS NOT NULL THEN
        SELECT * INTO rule FROM fedis.domain_rules WHERE id = item;
        actor := fedis.authorize_staff(bearer, NULL, 'read_domain', rule.domain);
        IF actor IS NULL THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;
        INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,new_state)
            VALUES(actor,actor,'read_domain','inspection',jsonb_build_object('rule',rule.id));
        RETURN QUERY SELECT 200, fedis.domain_entity(rule, true)::text;
        RETURN;
    END IF;

    actor := fedis.domain_reader(bearer, NULL);
    IF actor IS NULL THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
    all_rules := fedis.sees_all(actor);
    SELECT coalesce(jsonb_agg(fedis.domain_entity(p.rule, true) ORDER BY p.id DESC), '[]'),
        coalesce(array_agg(p.id ORDER BY p.id DESC), '{}')
        INTO shown, named FROM (
            SELECT r AS rule, r.id FROM fedis.domain_rules r
            WHERE r.id > lo AND (hi IS NULL OR r.id < hi)
              AND (needle IS NULL OR strpos(r.domain, needle) > 0)
              AND (all_rules OR EXISTS (
                  SELECT FROM fedis.staff_permissions g
                  WHERE g.user_id = actor AND g.action = 'manage_domain' AND g.target = r.domain))
            ORDER BY CASE WHEN newer THEN r.id END, r.id DESC
            LIMIT least(greatest(amount, 1), 500)
        ) p;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,new_state)
        VALUES(actor,actor,'list_domains','inspection',jsonb_build_object('rules',named));
    RETURN QUERY SELECT 200, shown::text;
END
$$;

-- Browse local follows by the same actor URI host used for policy. A reversed
-- hostname makes both an exact host and the complete-label suffix indexable.
CREATE INDEX account_origin_suffix ON fedis.account_ids
    (reverse(fedis.origin_host(actor_uri)) COLLATE "C");

CREATE FUNCTION fedis.preview_domain(bearer bytea, host text, count_follows boolean)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    actor bigint;
    all_rules boolean;
    follows bigint;
    shown jsonb;
BEGIN
    actor := fedis.domain_reader(bearer, host);
    IF actor IS NULL THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;
    all_rules := fedis.sees_all(actor);
    WITH RECURSIVE names(name) AS (
        SELECT host WHERE length(host) <= 253
        UNION ALL
        SELECT substr(name,strpos(name,'.')+1) FROM names WHERE strpos(name,'.')>0
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object('id',r.id::text,'domain',r.domain,'severity',r.severity,
        'reject_media',r.reject_media,'reject_reports',r.reject_reports)
        ORDER BY CASE r.severity WHEN 'suspend' THEN 0 WHEN 'silence' THEN 1 ELSE 2 END,
            length(r.domain) DESC), '[]') INTO shown
    FROM names JOIN fedis.domain_rules r ON r.domain = name
    WHERE all_rules OR EXISTS (SELECT FROM fedis.staff_permissions g
        WHERE g.user_id = actor AND g.action = 'manage_domain' AND g.target = r.domain);

    IF count_follows THEN
        IF fedis.authorize_staff(bearer, NULL, 'read_domain', host) IS NULL THEN
            RETURN QUERY SELECT 404, NULL::text; RETURN;
        END IF;
        IF EXISTS (SELECT FROM fedis.instance i WHERE fedis.domain_covers(host,i.domain)) THEN
            RETURN QUERY SELECT 422, NULL::text; RETURN;
        END IF;
        SELECT count(*) INTO follows
        FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
        JOIN fedis.local_follows f ON f.followed = i.id AND f.active AND f.local_reader
        WHERE a.kind = 'remote' AND (
            reverse(fedis.origin_host(i.actor_uri)) COLLATE "C" = reverse(host)
            OR starts_with(reverse(fedis.origin_host(i.actor_uri)) COLLATE "C", reverse(host) || '.'));
    END IF;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,new_state)
        VALUES(actor,actor,'preview_domain','inspection',jsonb_build_object('domain',host,
            'rules',jsonb_path_query_array(shown,'$[*].id'),'local_follows',follows));
    RETURN QUERY SELECT 200, jsonb_build_object('domain',host, 'rules',shown,
        'complete',all_rules,'local_follows',follows)::text;
END
$$;

CREATE OR REPLACE FUNCTION fedis.change_domain(bearer bytea, item bigint, host text, patch jsonb, expected bigint)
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
    IF patch IS NOT NULL AND EXISTS (SELECT FROM fedis.instance i WHERE fedis.domain_covers(host,i.domain)) THEN
        RETURN QUERY SELECT 422,NULL::text; RETURN;
    END IF;
    -- Serialize short publication transactions with authorized changes.
    -- Never hold this lock during DNS, network I/O or media processing.
    PERFORM pg_advisory_xact_lock(1178944585,100);
    IF expected IS NOT NULL AND prior.revision IS DISTINCT FROM expected THEN
        RETURN QUERY SELECT 409,NULL::text; RETURN;
    END IF;
    IF item IS NULL THEN
        INSERT INTO fedis.domain_rules(domain,created_by,severity,reject_media,reject_reports,
            obfuscate,private_comment,public_comment)
        VALUES(host,actor,coalesce(patch->>'severity','silence'),coalesce((patch->>'reject_media')::boolean,false),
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
    RETURN QUERY SELECT 200, CASE WHEN updated.id IS NULL THEN '{}' ELSE
        fedis.domain_entity(updated,fedis.authorize_staff(bearer,NULL,'read_domain',host) IS NOT NULL)::text END;
END
$$;

REVOKE ALL ON FUNCTION fedis.domain_covers(text,text), fedis.domain_entity(fedis.domain_rules,boolean),
    fedis.domain_reader(bytea,text), fedis.read_domains(bytea,bigint,text,bigint,bigint,boolean,integer),
    fedis.preview_domain(bytea,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.read_domains(bytea,bigint,text,bigint,bigint,boolean,integer),
    fedis.preview_domain(bytea,text,boolean) TO fedis_runtime;
