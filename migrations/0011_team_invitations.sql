-- Joining has no previous role.
ALTER TABLE fedis.membership_history ALTER COLUMN old_role DROP NOT NULL;

CREATE TABLE fedis.team_invitations (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    inviter bigint NOT NULL REFERENCES fedis.account_memberships ON DELETE CASCADE,
    recipient bigint NOT NULL REFERENCES fedis.users,
    account_id bigint NOT NULL REFERENCES fedis.accounts,
    role text COLLATE "C" NOT NULL CHECK (role IN ('editor','manager')),
    expires_at timestamptz NOT NULL,
    UNIQUE (recipient, account_id)
);
CREATE INDEX invitations_by_inviter ON fedis.team_invitations(inviter);
REVOKE ALL ON fedis.team_invitations FROM PUBLIC, fedis_runtime, fedis_operator;

-- Restoring authority must never restore old invitations. Membership removal
-- cascades through the FK. Role changes retain the membership ID.
CREATE FUNCTION fedis.cancel_invitations() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    CASE TG_TABLE_NAME
        WHEN 'account_memberships' THEN
            DELETE FROM fedis.team_invitations WHERE inviter = NEW.id;
        WHEN 'membership_permissions' THEN
            DELETE FROM fedis.team_invitations WHERE inviter = NEW.membership_id;
        WHEN 'accounts' THEN
            DELETE FROM fedis.team_invitations WHERE account_id = NEW.id;
        WHEN 'users' THEN
            DELETE FROM fedis.team_invitations WHERE recipient = NEW.id OR inviter IN
                (SELECT id FROM fedis.account_memberships WHERE user_id = NEW.id);
    END CASE;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.cancel_invitations() FROM PUBLIC, fedis_runtime, fedis_operator;
CREATE TRIGGER cancel_invitations AFTER UPDATE OF role ON fedis.account_memberships
    FOR EACH ROW WHEN (NEW.role <> 'owner') EXECUTE FUNCTION fedis.cancel_invitations();
CREATE TRIGGER cancel_invitations AFTER INSERT OR UPDATE ON fedis.membership_permissions
    FOR EACH ROW WHEN (NEW.permission = 'invite' AND NOT NEW.allowed)
    EXECUTE FUNCTION fedis.cancel_invitations();
CREATE TRIGGER cancel_invitations AFTER UPDATE OF suspended ON fedis.accounts
    FOR EACH ROW WHEN (NEW.suspended) EXECUTE FUNCTION fedis.cancel_invitations();
CREATE TRIGGER cancel_invitations AFTER UPDATE OF state ON fedis.users
    FOR EACH ROW WHEN (NEW.state <> 'active') EXECUTE FUNCTION fedis.cancel_invitations();

-- Call only after locking the profile, as with change_membership.
CREATE FUNCTION fedis.check_invitation_parties(issuer bigint, profile bigint, person bigint)
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM 1 FROM fedis.account_memberships m
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.users r ON r.id = person
    WHERE m.id = issuer AND m.account_id = profile AND m.role = 'owner'
        AND u.state = 'active' AND r.state = 'active'
        AND NOT EXISTS (SELECT FROM fedis.membership_permissions
                        WHERE membership_id = issuer AND permission = 'invite' AND NOT allowed)
        AND NOT EXISTS (SELECT FROM fedis.account_memberships
                        WHERE account_id = profile AND user_id = person)
    FOR SHARE OF u, r;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'invitation denied';
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.check_invitation_parties(bigint,bigint,bigint)
    FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.invite_member(proof_digest bytea, profile bigint, person bigint, offer text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    proof fedis.owner_proofs;
    issued timestamptz;
    invitation bigint;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed required';
    END IF;
    PERFORM 1 FROM fedis.accounts WHERE id = profile AND NOT suspended FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'account unavailable';
    END IF;
    DELETE FROM fedis.owner_proofs WHERE digest = proof_digest RETURNING * INTO STRICT proof;
    PERFORM fedis.check_invitation_parties(proof.membership_id, profile, person);
    issued := clock_timestamp();
    IF proof.authenticated_at > issued OR proof.authenticated_at <= issued - interval '5 minutes' THEN
        RAISE EXCEPTION 'fresh authentication required';
    END IF;
    DELETE FROM fedis.team_invitations
        WHERE recipient = person AND account_id = profile AND expires_at <= issued;
    INSERT INTO fedis.team_invitations(inviter, recipient, account_id, role, expires_at)
        VALUES (proof.membership_id, person, profile, offer, issued + interval '24 hours')
        RETURNING id INTO invitation;
    RETURN invitation;
END
$$;

-- person is supplied by the authenticated session, never by the form.
CREATE FUNCTION fedis.invitation_inbox(person bigint)
RETURNS TABLE(id bigint, account_id bigint, username text, role text, expires_at timestamptz)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT i.id, i.account_id, a.username, i.role, i.expires_at
    FROM fedis.team_invitations i JOIN fedis.accounts a ON a.id = i.account_id
    WHERE i.recipient = person AND i.expires_at > clock_timestamp();
END;

CREATE FUNCTION fedis.accept_invitation(person bigint, invitation bigint)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    offer fedis.team_invitations;
    membership bigint;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed required';
    END IF;
    PERFORM 1 FROM fedis.accounts a JOIN fedis.team_invitations i ON i.account_id = a.id
        WHERE i.id = invitation AND i.recipient = person AND NOT a.suspended FOR UPDATE OF a;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'invitation unavailable';
    END IF;
    DELETE FROM fedis.team_invitations WHERE id = invitation AND recipient = person
        RETURNING * INTO STRICT offer;
    PERFORM fedis.check_invitation_parties(offer.inviter, offer.account_id, person);
    IF offer.expires_at <= clock_timestamp() THEN
        RAISE EXCEPTION 'invitation expired';
    END IF;
    INSERT INTO fedis.account_memberships(account_id, user_id, role)
        VALUES (offer.account_id, person, offer.role) RETURNING id INTO membership;
    INSERT INTO fedis.membership_history
        (actor_user_id, actor_membership_id, account_id, user_id, membership_id,
         old_role, new_role, old_overrides, new_overrides)
    SELECT user_id, id, offer.account_id, person, membership, NULL, offer.role, '{}', '{}'
    FROM fedis.account_memberships WHERE id = offer.inviter;
    RETURN membership;
END
$$;
REVOKE ALL ON FUNCTION fedis.invite_member(bytea,bigint,bigint,text),
    fedis.invitation_inbox(bigint), fedis.accept_invitation(bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.invite_member(bytea,bigint,bigint,text),
    fedis.invitation_inbox(bigint), fedis.accept_invitation(bigint,bigint) TO fedis_runtime;
