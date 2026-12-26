-- Teams: the roster, invitations by handle, exceptions, leaving and what a change does.

-- The profile somebody was invited by. It names them to the owners and stays as it
-- was, whatever happens to that profile later. Whoever set the team up has none. It is
-- no foreign key, so an invitation never locks the profile of the invited person.
ALTER TABLE fedis.team_invitations ADD COLUMN invited_as bigint;
ALTER TABLE fedis.account_memberships ADD COLUMN invited_as bigint;

-- Exceptions can take away the powers of an owner. Such an owner could neither lift
-- them nor appoint somebody else, so a team needs another one before this one goes.
-- Call after locking the profile.
CREATE FUNCTION fedis.other_owner(profile bigint, leaving bigint) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM 1 FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
        WHERE m.account_id = profile AND m.id <> leaving AND m.role = 'owner'
            AND u.state = 'active' AND NOT EXISTS (
                SELECT FROM fedis.membership_permissions p WHERE p.membership_id = m.id
                AND NOT p.allowed
                AND p.permission IN ('invite','manage_memberships','transfer_ownership'))
        LIMIT 1 FOR SHARE OF u;
    RETURN FOUND;
END
$$;

-- Use that rule, keep the name of an invitation and tell what is missing (P0404) and
-- what conflicts (P0409) from a refusal. Whatever ended an offer, the recipient only
-- learns that it is gone.
DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ('change_membership(bytea,bigint,bigint,text)',
         $a$    SELECT * INTO STRICT member FROM fedis.account_memberships
    WHERE account_id = profile AND id = target;
$a$,
         $b$    SELECT * INTO member FROM fedis.account_memberships
    WHERE account_id = profile AND id = target;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'unknown member' USING ERRCODE = 'P0404';
    END IF;
$b$),
        ('change_membership(bytea,bigint,bigint,text)', $a$'unchanged role';$a$,
         $b$'unchanged role' USING ERRCODE = 'P0409';$b$),
        ('change_membership(bytea,bigint,bigint,text)', $a$'successor unavailable';$a$,
         $b$'successor unavailable' USING ERRCODE = 'P0409';$b$),
        ('change_membership(bytea,bigint,bigint,text)',
         $a$        PERFORM 1 FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
        WHERE m.account_id = profile AND m.id <> target AND m.role = 'owner'
            AND u.state = 'active' LIMIT 1 FOR SHARE OF u;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'last owner';
$a$,
         $b$        IF NOT fedis.other_owner(profile, target) THEN
            RAISE EXCEPTION 'last owner' USING ERRCODE = 'P0409';
$b$),
        ('check_invitation_parties(bigint,bigint,bigint)', $a$'invitation denied';$a$,
         $b$'invitation denied' USING ERRCODE = 'P0404';$b$),
        ('accept_invitation(bigint,bigint)', $a$'invitation unavailable';$a$,
         $b$'invitation unavailable' USING ERRCODE = 'P0404';$b$),
        ('accept_invitation(bigint,bigint)', $a$RETURNING * INTO STRICT offer;$a$,
         $b$RETURNING * INTO offer;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'invitation used' USING ERRCODE = 'P0404';
    END IF;$b$),
        ('accept_invitation(bigint,bigint)', $a$'invitation expired';$a$,
         $b$'invitation expired' USING ERRCODE = 'P0404';$b$),
        ('accept_invitation(bigint,bigint)',
         $a$(account_id, user_id, role)
        VALUES (offer.account_id, person, offer.role)$a$,
         $b$(account_id, user_id, role, invited_as)
        VALUES (offer.account_id, person, offer.role, offer.invited_as)$b$)
    ) AS edits(target, anchor, body)
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF array_length(string_to_array(definition, edit.anchor), 1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of % at %', edit.target, edit.anchor;
        END IF;
        EXECUTE replace(definition, edit.anchor, edit.body);
    END LOOP;
END
$$;

-- What owners learn about a member. A login stays private: neither its ID nor its
-- address nor any other profile of that person appears here.
CREATE FUNCTION fedis.team_member(m fedis.account_memberships) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('membership', m.id::text, 'role', m.role,
        'active', (SELECT state = 'active' FROM fedis.users WHERE id = m.user_id),
        'invited_as', (SELECT jsonb_build_object('account', id::text, 'username', username)
            FROM fedis.accounts WHERE id = m.invited_as),
        'exceptions', (SELECT coalesce(jsonb_object_agg(permission, allowed), '{}')
            FROM fedis.membership_permissions WHERE membership_id = m.id));
END;

-- Null for everybody but an owner with a fresh login.
CREATE FUNCTION fedis.team_roster(browser bytea, profile bigint) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    own bigint;
BEGIN
    SELECT m.membership_id INTO own FROM fedis.use_session(browser) auth
        CROSS JOIN LATERAL fedis.active_memberships(auth.owner_id) m
        WHERE auth.fresh AND m.account_id = profile AND m.role = 'owner';
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN (SELECT jsonb_build_object(
        'members', (SELECT jsonb_agg(entry) FROM (
            SELECT fedis.team_member(m) || jsonb_build_object('current', m.id = own) entry
            FROM fedis.account_memberships m WHERE m.account_id = profile
            ORDER BY m.id <> own, m.role <> 'owner', m.id LIMIT 500) members),
        'invitations', (SELECT coalesce(jsonb_agg(entry), '[]') FROM (
            SELECT jsonb_build_object('id', i.id::text, 'account', a.id::text,
                'username', a.username, 'role', i.role, 'expires_at', i.expires_at) entry
            FROM fedis.team_invitations i LEFT JOIN fedis.accounts a ON a.id = i.invited_as
            WHERE i.account_id = profile AND i.expires_at > clock_timestamp()
            ORDER BY i.id LIMIT 500) invitations),
        'more', (SELECT count(*) > 500 FROM fedis.account_memberships WHERE account_id = profile)
            OR (SELECT count(*) > 500 FROM fedis.team_invitations
                WHERE account_id = profile AND expires_at > clock_timestamp())))::text;
END
$$;

-- Every change to a team by somebody who is signed in. The answer holds the members
-- it concerns as they were and as they are, so the caller can compare their rights.
-- P0404 means not found and P0409 a conflict. Any other error is a refusal.
DROP FUNCTION fedis.team_change(bytea,bigint,bigint,text,boolean);
CREATE FUNCTION fedis.team_change(browser bytea, profile bigint, operation text,
    target bigint DEFAULT NULL, detail text DEFAULT NULL, handle text DEFAULT NULL,
    choice boolean DEFAULT NULL)
RETURNS TABLE(item bigint, earlier text, later text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor fedis.account_memberships;
    member fedis.account_memberships;
    proof bytea := sha256(uuid_send(gen_random_uuid()));
    person bigint;
    named bigint;
    exceptions jsonb;
BEGIN
    -- What is read after the wait has to include every change that came first.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed required';
    END IF;
    PERFORM 1 FROM fedis.effective_accounts WHERE id = profile AND NOT suspended FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'account unavailable'; END IF;
    SELECT m.* INTO actor FROM fedis.use_session(browser) auth
        JOIN fedis.account_memberships m ON m.user_id = auth.owner_id
        WHERE auth.fresh AND m.account_id = profile AND (m.role = 'owner' OR operation = 'leave');
    IF NOT FOUND THEN RAISE EXCEPTION 'owner proof required'; END IF;
    IF operation = 'leave' THEN target := actor.id; END IF;
    item := target;
    SELECT jsonb_agg(fedis.team_member(m) ORDER BY m.id) INTO earlier
        FROM fedis.account_memberships m WHERE m.account_id = profile AND m.id IN (actor.id, target);

    IF operation IN ('invite', 'withdraw') AND EXISTS (
        SELECT FROM fedis.membership_permissions
        WHERE membership_id = actor.id AND permission = 'invite' AND NOT allowed) THEN
        RAISE EXCEPTION 'invitation denied';
    ELSIF operation NOT IN ('withdraw', 'exception', 'leave') THEN
        INSERT INTO fedis.owner_proofs SELECT proof, actor.id, authenticated_at
            FROM fedis.browser_sessions WHERE digest = browser;
    END IF;

    CASE operation
    WHEN 'invite' THEN
        -- A shared profile does not name one person.
        SELECT m.user_id, a.id INTO person, named
            FROM fedis.effective_accounts a JOIN fedis.account_memberships m ON m.account_id = a.id
            WHERE a.kind = 'local' AND a.username = handle AND NOT a.suspended AND m.role = 'owner'
            AND NOT EXISTS (SELECT FROM fedis.account_memberships o
                            WHERE o.account_id = a.id AND o.id <> m.id);
        -- The roster shows these to the owner anyway.
        IF person = actor.user_id OR EXISTS (SELECT FROM fedis.account_memberships
                WHERE account_id = profile AND user_id = person AND invited_as = named)
            OR EXISTS (SELECT FROM fedis.team_invitations WHERE account_id = profile
                AND recipient = person AND invited_as = named AND expires_at > clock_timestamp()) THEN
            RAISE EXCEPTION 'already invited' USING ERRCODE = 'P0409';
        END IF;
        -- One answer for all other reasons, here and in check_invitation_parties. It must
        -- not tell that a profile is shared, that a login is disabled or that a member or
        -- an invited person has this profile as well.
        IF EXISTS (SELECT FROM fedis.team_invitations WHERE account_id = profile
                AND recipient = person AND expires_at > clock_timestamp()) THEN
            RAISE EXCEPTION 'nobody to invite' USING ERRCODE = 'P0404';
        END IF;
        item := fedis.invite_member(proof, profile, person, detail);
        UPDATE fedis.team_invitations SET invited_as = named WHERE id = item;

    WHEN 'withdraw' THEN
        DELETE FROM fedis.team_invitations WHERE id = target AND account_id = profile
            AND expires_at > clock_timestamp();
        IF NOT FOUND THEN RAISE EXCEPTION 'unknown invitation' USING ERRCODE = 'P0404'; END IF;

    WHEN 'exception' THEN
        -- As for a change of the role, a request that holds the membership ends first.
        SELECT * INTO member FROM fedis.account_memberships
            WHERE account_id = profile AND id = target FOR UPDATE;
        IF NOT FOUND THEN RAISE EXCEPTION 'unknown member' USING ERRCODE = 'P0404'; END IF;
        IF member.id = actor.id OR EXISTS (SELECT FROM fedis.membership_permissions
            WHERE membership_id = actor.id AND NOT allowed AND (permission = 'manage_memberships'
                OR (permission = 'transfer_ownership' AND member.role = 'owner'))) THEN
            RAISE EXCEPTION 'exception denied';
        END IF;
        exceptions := fedis.team_member(member)->'exceptions';
        -- Triggers revoke grants and codes, but only if a row changes.
        IF choice IS NULL THEN
            DELETE FROM fedis.membership_permissions
                WHERE membership_id = target AND permission = detail;
        ELSE
            INSERT INTO fedis.membership_permissions AS p VALUES (target, detail, choice)
                ON CONFLICT (membership_id, permission) DO UPDATE SET allowed = excluded.allowed
                WHERE p.allowed <> excluded.allowed;
        END IF;
        IF FOUND THEN
            INSERT INTO fedis.membership_history
                (actor_user_id, actor_membership_id, account_id, user_id, membership_id,
                 old_role, new_role, old_overrides, new_overrides)
            VALUES (actor.user_id, actor.id, profile, member.user_id, member.id, member.role,
                member.role, exceptions, fedis.team_member(member)->'exceptions');
        END IF;

    WHEN 'leave' THEN
        IF actor.role = 'owner' AND NOT fedis.other_owner(profile, actor.id) THEN
            RAISE EXCEPTION 'last owner' USING ERRCODE = 'P0409';
        END IF;
        PERFORM fedis.apply_role(actor, actor, NULL);

    ELSE
        PERFORM fedis.change_membership(proof, profile, target, operation);
    END CASE;

    SELECT coalesce(jsonb_agg(fedis.team_member(m) ORDER BY m.id), '[]') INTO later
        FROM fedis.account_memberships m WHERE m.account_id = profile AND m.id IN (actor.id, target);
    RETURN NEXT;
END
$$;

REVOKE ALL ON FUNCTION fedis.other_owner(bigint,bigint), fedis.team_member(fedis.account_memberships),
    fedis.team_roster(bytea,bigint),
    fedis.team_change(bytea,bigint,text,bigint,text,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.team_roster(bytea,bigint),
    fedis.team_change(bytea,bigint,text,bigint,text,text,boolean) TO fedis_runtime;
