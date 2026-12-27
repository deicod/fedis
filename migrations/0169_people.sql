-- Staff find people by name, lift a single freeze and decide without a case.

-- `words` begin the handle or any word of the name. `restricted` is everybody whom
-- a decision, a rule or their own server limits in any way.
DROP FUNCTION fedis.find_accounts(bigint[],text,text,text,text,text,text[],text[],bigint,bigint,boolean,integer);
CREATE FUNCTION fedis.find_accounts(targets bigint[], origin text, status text, host text, username text, shown text,
    words text, roles text[], ruled text[], lo bigint, hi bigint, newer boolean, amount integer) RETURNS bigint[]
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT ARRAY(
        SELECT a.id FROM fedis.accounts a JOIN fedis.account_ids i ON i.id = a.id
        LEFT JOIN fedis.remote_actors r ON r.account_id = a.id
        LEFT JOIN fedis.remote_profiles p ON p.subject = a.id AND p.handle = r.handle
        WHERE a.kind IN ('local','remote') AND a.id > lo AND (hi IS NULL OR a.id < hi)
          AND (targets IS NULL OR a.id = ANY(targets))
          AND (origin IS NULL OR a.kind = origin)
          AND (host IS NULL OR (a.kind = 'remote'
            AND coalesce(nullif(split_part(r.handle, '@', 2), ''), fedis.origin_host(i.actor_uri)) = lower(host)))
          AND (find_accounts.username IS NULL OR starts_with(lower(a.username), lower(find_accounts.username)))
          AND (shown IS NULL OR starts_with(lower(coalesce(p.details->>'display_name', a.display_name)), lower(shown)))
          AND (words IS NULL OR starts_with(lower(a.username), lower(words))
            OR strpos(' ' || lower(coalesce(p.details->>'display_name', a.display_name)), ' ' || lower(words)) > 0)
          AND (roles IS NULL OR a.id IN (SELECT m.account_id FROM fedis.staff_profiles s
            JOIN fedis.account_memberships m ON m.id = s.membership_id
            WHERE fedis.account_role(m.account_id)->>'id' = ANY(roles)))
          AND (status IS NULL OR CASE status
            WHEN 'active' THEN NOT (a.suspended OR (a.kind = 'remote'
                AND fedis.origin_host(i.actor_uri) = ANY(ruled)))
            WHEN 'suspended' THEN a.suspended OR (a.kind = 'remote'
                AND fedis.origin_host(i.actor_uri) = ANY(ruled))
            WHEN 'silenced' THEN a.id IN (SELECT d.account_id FROM fedis.account_decisions d
                    WHERE d.action = 'silence' AND d.reversed_at IS NULL)
                OR (a.kind = 'remote' AND fedis.origin_host(i.actor_uri) = ANY(ruled))
            WHEN 'sensitized' THEN a.id IN (SELECT d.account_id FROM fedis.account_decisions d
                WHERE d.action = 'sensitive' AND d.reversed_at IS NULL)
            WHEN 'disabled' THEN a.kind = 'local' AND NOT a.suspended AND NOT EXISTS (
                SELECT FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
                WHERE m.account_id = a.id AND u.state <> 'disabled')
            WHEN 'restricted' THEN a.suspended
                OR a.id IN (SELECT d.account_id FROM fedis.account_decisions d
                    WHERE d.action <> 'none' AND d.reversed_at IS NULL)
                OR a.id IN (SELECT f.account_id FROM fedis.login_freezes f WHERE f.ended_at IS NULL)
                OR a.id IN (SELECT m.account_id FROM fedis.login_freezes f
                    JOIN fedis.account_memberships m ON m.user_id = f.user_id WHERE f.ended_at IS NULL)
                OR CASE a.kind WHEN 'remote' THEN fedis.origin_host(i.actor_uri) = ANY(ruled)
                    ELSE NOT EXISTS (SELECT FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
                        WHERE m.account_id = a.id AND u.state <> 'disabled') END
            ELSE false END)
        ORDER BY CASE WHEN newer THEN a.id END, a.id DESC LIMIT amount);
END;

-- The newest decision about a profile itself. Whoever decides without a case has seen it.
CREATE FUNCTION fedis.last_decision(subject bigint) RETURNS bigint
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN greatest((SELECT max(id) FROM fedis.account_decisions WHERE account_id = subject),
    (SELECT max(id) FROM fedis.login_freezes WHERE account_id = subject), 0);
CREATE INDEX decided_accounts ON fedis.account_decisions(account_id, id);
CREATE INDEX frozen_accounts ON fedis.login_freezes(account_id, id);

-- Lift one freeze that was imposed on this profile. A login acts for all its
-- profiles, so this needs a grant for each of them, as the freeze did.
CREATE FUNCTION fedis.lift_freeze(bearer bytea, subject bigint, item bigint) RETURNS bigint
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    actor bigint := fedis.authorize_staff(bearer, NULL, 'moderate_account', subject::text);
    held fedis.login_freezes;
    earlier text;
BEGIN
    SELECT * INTO held FROM fedis.login_freezes WHERE id = item AND account_id = subject AND ended_at IS NULL;
    IF NOT FOUND OR actor IS NULL OR EXISTS (SELECT FROM fedis.account_memberships m WHERE m.user_id = held.user_id
        AND fedis.authorize_staff(bearer, NULL, 'moderate_account', m.account_id::text) IS DISTINCT FROM actor)
    THEN RETURN NULL; END IF;
    earlier := fedis.end_freeze(item, actor);
    IF earlier IS NULL THEN RETURN NULL; END IF;
    INSERT INTO fedis.audit_events(actor_user_id, target_user_id, case_id, action, reason_code, old_state, new_state)
    VALUES (actor, held.user_id, held.report_id, 'reverse_action', 'moderation',
        jsonb_build_object('target', subject, 'decision', item, 'type', 'disable', 'active', true, 'state', 'disabled'),
        jsonb_build_object('target', subject, 'decision', item, 'type', 'disable', 'active', false, 'state', earlier));
    RETURN item;
END
$$;
REVOKE ALL ON FUNCTION fedis.last_decision(bigint), fedis.lift_freeze(bytea,bigint,bigint),
    fedis.find_accounts(bigint[],text,text,text,text,text,text,text[],text[],bigint,bigint,boolean,integer) FROM PUBLIC;

DO $edit$
DECLARE
    change record;
    definition text;
BEGIN
    FOR change IN SELECT * FROM (VALUES
        ('fedis.list_accounts(bytea,jsonb,bigint,bigint,boolean,integer)',
         'wanted->>''username'', wanted->>''display_name'', roles,', 'wanted->>''username'', wanted->>''display_name'', wanted->>''q'', roles,'),
        ('fedis.list_accounts(bytea,jsonb,bigint,bigint,boolean,integer)',
         'THEN fedis.ruled_servers(''suspend'') END,', 'THEN fedis.ruled_servers(''suspend'')
                WHEN wanted->>''status'' = ''restricted'' THEN fedis.ruled_servers(''silence'') || fedis.ruled_servers(''suspend'') END,'),
        ('fedis.show_account(bytea,bigint)', '    logins jsonb;', '    logins jsonb;
    newest bigint;'),
        -- In the same query as the list, so nobody counts a decision as seen that is not in it.
        ('fedis.show_account(bytea,bigint)', ' ORDER BY d.id DESC), ''[]'') INTO decisions FROM',
         ' ORDER BY d.id DESC), ''[]''), fedis.last_decision(subject) INTO decisions, newest FROM'),
        ('fedis.show_account(bytea,bigint)', '''logins'', logins)', '''logins'', logins, ''last_decision'', newest::text)'),
        -- A hundred removed posts must not hide that the profile is limited as well.
        ('fedis.show_account(bytea,bigint)', 'ORDER BY c.lifted_at IS NULL DESC, c.id DESC LIMIT 100',
         'ORDER BY c.lifted_at IS NULL DESC, c.post_id IS NULL DESC, c.id DESC LIMIT 100'),
        ('fedis.account_action(bytea,bigint,text,bigint,text,bigint,bigint)',
         '        IF NOT FOUND OR command IS DISTINCT FROM ''reverse'' THEN RETURN NULL; END IF;',
         '        IF command IS DISTINCT FROM ''reverse'' THEN RETURN NULL; END IF;
        IF NOT FOUND THEN RETURN fedis.lift_freeze(bearer,subject,reversal); END IF;'),
        -- Without a case the newest decision tells what somebody has seen. Repeating
        -- a request returns the first answer.
        ('fedis.account_action(bytea,bigint,text,bigint,text,bigint,bigint)',
         '            UPDATE fedis.reports SET revision=revision+1,changed_at=clock_timestamp() WHERE id=report;
        END IF;', '            UPDATE fedis.reports SET revision=revision+1,changed_at=clock_timestamp() WHERE id=report;
        ELSIF fedis.last_decision(subject)<>expected THEN
            RETURN coalesce((SELECT min(d.id) FROM fedis.account_decisions d WHERE d.account_id=subject
                AND d.id>expected AND d.actor_id=actor AND d.report_id IS NULL
                AND d.action=kind_name AND d.reason=explanation AND d.reversed_at IS NULL),0);
        END IF;'),
        ('fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[],bigint)',
         '        THEN RETURN; END IF;
    actor :=', '        THEN RETURN; END IF;
    -- Decisions about a profile become visible one after the other, in the order of their IDs.
    IF NOT fedis.lock_subject(bearer,subject) THEN RETURN; END IF;
    actor :='),
        ('fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[],bigint)',
         'AND f.report_id=report AND f.case_revision=expected',
         'AND (f.report_id=report AND f.case_revision=expected
                OR report IS NULL AND f.report_id IS NULL AND f.id>expected)'),
        ('fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[],bigint)',
         '        IF held<>expected THEN decision := 0; RETURN NEXT; RETURN; END IF;
    END IF;', '        IF held<>expected THEN decision := 0; RETURN NEXT; RETURN; END IF;
    ELSIF fedis.last_decision(subject)<>expected THEN decision := 0; RETURN NEXT; RETURN;
    END IF;')
    ) edits(target,anchor,replacement) LOOP
        definition := pg_get_functiondef(change.target::regprocedure);
        IF length(definition)-length(replace(definition,change.anchor,''))<>length(change.anchor) THEN
            RAISE EXCEPTION 'unexpected % at %',change.target,change.anchor;
        END IF;
        EXECUTE replace(definition,change.anchor,change.replacement);
    END LOOP;
END
$edit$;
