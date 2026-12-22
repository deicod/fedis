CREATE TABLE fedis.users (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    email text COLLATE "C" UNIQUE NOT NULL CHECK (
        length(email) <= 254 AND length(split_part(email, '@', 1)) <= 64
        AND email ~ '^[a-z0-9_+-]+([.][a-z0-9_+-]+)*@([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?[.])+[a-z]{2,63}$'
    ),
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'active', 'disabled')),
    handoff_digest bytea CHECK (octet_length(handoff_digest) = 32),
    handoff_expires_at timestamptz,
    CHECK ((handoff_digest IS NULL) = (handoff_expires_at IS NULL)),
    CHECK (state = 'pending' OR handoff_digest IS NULL)
);

CREATE TABLE fedis.accounts (
    id bigint PRIMARY KEY REFERENCES fedis.account_ids,
    kind text NOT NULL CHECK (kind IN ('local', 'remote', 'instance')),
    username text COLLATE "C" NOT NULL,
    suspended boolean NOT NULL DEFAULT false,
    UNIQUE (id, kind)
);

CREATE TABLE fedis.account_memberships (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL,
    -- Keep the local-only invariant even if an account changes kind.
    account_kind text GENERATED ALWAYS AS ('local') STORED,
    FOREIGN KEY (account_id, account_kind) REFERENCES fedis.accounts(id, kind),
    user_id bigint NOT NULL REFERENCES fedis.users,
    role text NOT NULL CHECK (role IN ('owner', 'manager', 'editor')),
    UNIQUE (account_id, user_id)
);
CREATE INDEX memberships_by_user ON fedis.account_memberships(user_id);

CREATE FUNCTION fedis.guard_membership_identity() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF (NEW.id, NEW.account_id, NEW.user_id) IS DISTINCT FROM
       (OLD.id, OLD.account_id, OLD.user_id) THEN
        RAISE EXCEPTION 'membership identity cannot change';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER immutable_identity BEFORE UPDATE ON fedis.account_memberships
FOR EACH ROW EXECUTE FUNCTION fedis.guard_membership_identity();

-- Each entry records creation of a pending login and its first owner role.
CREATE TABLE fedis.provisioning_history (
    login name NOT NULL,
    user_id bigint NOT NULL,
    account_id bigint NOT NULL,
    membership_id bigint NOT NULL,
    provisioned_at timestamptz NOT NULL
);
REVOKE ALL ON fedis.users, fedis.accounts, fedis.account_memberships,
    fedis.provisioning_history FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.provision_owner(mailbox text, handle text, proof_digest bytea)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
DECLARE
    actor text;
    profile bigint;
    person bigint;
    membership bigint;
    issued timestamptz := clock_timestamp();
BEGIN
    IF handle IS NULL OR handle COLLATE "C" !~ '^[a-z0-9_]{1,30}$' OR proof_digest IS NULL THEN
        RAISE EXCEPTION 'invalid provisioning input';
    END IF;
    SELECT 'https://' || domain || '/users/' || handle INTO STRICT actor
    FROM fedis.instance WHERE singleton;

    SELECT account_id INTO STRICT profile FROM fedis.reserve_account_id(
        actor, floor(extract(epoch FROM issued) * 1000)::bigint
    ) WHERE created;

    INSERT INTO fedis.users(email, handoff_digest, handoff_expires_at)
    VALUES (mailbox, proof_digest, issued + interval '15 minutes') RETURNING id INTO person;
    INSERT INTO fedis.accounts(id, kind, username) VALUES (profile, 'local', handle);
    INSERT INTO fedis.account_memberships(account_id, user_id, role)
    VALUES (profile, person, 'owner') RETURNING id INTO membership;
    INSERT INTO fedis.provisioning_history VALUES (session_user, person, profile, membership, issued);
    RETURN person;
END
$$;

CREATE FUNCTION fedis.active_memberships(person bigint)
RETURNS TABLE(membership_id bigint, account_id bigint, username text, role text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT m.id, a.id, a.username, m.role
    FROM fedis.users u JOIN fedis.account_memberships m ON m.user_id = u.id
    JOIN fedis.accounts a ON a.id = m.account_id
    WHERE u.id = person AND u.state = 'active' AND NOT a.suspended;
END;

REVOKE ALL ON FUNCTION fedis.guard_membership_identity(),
    fedis.provision_owner(text, text, bytea), fedis.active_memberships(bigint)
    FROM PUBLIC, fedis_runtime, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.provision_owner(text, text, bytea) TO fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.active_memberships(bigint) TO fedis_runtime;
