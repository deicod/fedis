-- Only test fixtures issue proofs until authenticated sessions are connected.
CREATE TABLE fedis.owner_proofs (
    digest bytea PRIMARY KEY CHECK (octet_length(digest) = 32),
    membership_id bigint NOT NULL REFERENCES fedis.account_memberships ON DELETE CASCADE,
    authenticated_at timestamptz NOT NULL
);

-- No FK to live memberships. Removal must leave the evidence intact.
CREATE TABLE fedis.membership_history (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    actor_user_id bigint NOT NULL,
    actor_membership_id bigint NOT NULL,
    account_id bigint NOT NULL,
    user_id bigint NOT NULL,
    membership_id bigint NOT NULL,
    old_role text NOT NULL,
    new_role text,
    old_overrides jsonb NOT NULL,
    new_overrides jsonb NOT NULL
);
REVOKE ALL ON fedis.owner_proofs, fedis.membership_history FROM PUBLIC, fedis_runtime, fedis_operator;

-- Private to the migrator. All role transitions reset exceptions.
CREATE FUNCTION fedis.apply_role(actor fedis.account_memberships,
                                member fedis.account_memberships, next_role text)
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.membership_history
        (actor_user_id, actor_membership_id, account_id, user_id, membership_id,
         old_role, new_role, old_overrides, new_overrides)
    SELECT actor.user_id, actor.id, member.account_id, member.user_id, member.id,
           member.role, next_role, coalesce(jsonb_object_agg(permission, allowed), '{}'), '{}'
    FROM fedis.membership_permissions WHERE membership_id = member.id;

    IF next_role IS NULL THEN
        DELETE FROM fedis.account_memberships WHERE id = member.id;
    ELSE
        DELETE FROM fedis.owner_proofs WHERE membership_id = member.id;
        DELETE FROM fedis.membership_permissions WHERE membership_id = member.id;
        UPDATE fedis.account_memberships SET role = next_role WHERE id = member.id;
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.apply_role(fedis.account_memberships, fedis.account_memberships, text)
    FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.change_membership(proof_digest bytea, profile bigint, target bigint, operation text)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
DECLARE
    actor fedis.account_memberships;
    member fedis.account_memberships;
    authenticated timestamptz;
    checked_at timestamptz;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed'
       OR operation IS NULL OR operation COLLATE "C" NOT IN ('owner','editor','manager','remove','transfer') THEN
        RAISE EXCEPTION 'invalid membership change';
    END IF;

    PERFORM 1 FROM fedis.accounts WHERE id = profile AND NOT suspended FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'account unavailable';
    END IF;

    -- Separate statements acquire fresh snapshots after any account lock wait.
    SELECT m.* INTO STRICT actor FROM fedis.owner_proofs p
    JOIN fedis.account_memberships m ON m.id = p.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    WHERE p.digest = proof_digest AND m.account_id = profile AND m.role = 'owner'
        AND u.state = 'active' FOR SHARE OF u;

    SELECT * INTO STRICT member FROM fedis.account_memberships
    WHERE account_id = profile AND id = target;
    IF operation = member.role OR (operation = 'transfer' AND member.role = 'owner') THEN
        RAISE EXCEPTION 'unchanged role';
    END IF;
    IF EXISTS (
        SELECT FROM fedis.membership_permissions
        WHERE membership_id = actor.id AND NOT allowed AND
          (-- Clearing one's own denials could grant previously forbidden actions.
           (operation = 'transfer' OR (actor.id = target AND operation <> 'remove')) OR
           permission = 'manage_memberships' OR
           (permission = 'transfer_ownership' AND
            (operation IN ('owner','transfer') OR member.role = 'owner')))
    ) THEN
        RAISE EXCEPTION 'membership change denied';
    END IF;

    IF operation IN ('owner','transfer') THEN
        PERFORM 1 FROM fedis.users WHERE id = member.user_id AND state = 'active' FOR SHARE;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'successor unavailable';
        END IF;
    ELSIF member.role = 'owner' THEN
        PERFORM 1 FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
        WHERE m.account_id = profile AND m.id <> target AND m.role = 'owner'
            AND u.state = 'active' LIMIT 1 FOR SHARE OF u;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'last owner';
        END IF;
    END IF;

    DELETE FROM fedis.owner_proofs WHERE digest = proof_digest AND membership_id = actor.id
        RETURNING authenticated_at INTO STRICT authenticated;
    checked_at := clock_timestamp();
    IF authenticated > checked_at OR authenticated <= checked_at - interval '5 minutes' THEN
        RAISE EXCEPTION 'fresh authentication required';
    END IF;

    IF operation = 'transfer' THEN
        PERFORM fedis.apply_role(actor, member, 'owner');
        PERFORM fedis.apply_role(actor, actor, 'manager');
    ELSE
        PERFORM fedis.apply_role(actor, member, nullif(operation, 'remove'));
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.change_membership(bytea, bigint, bigint, text) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.change_membership(bytea, bigint, bigint, text) TO fedis_runtime;
