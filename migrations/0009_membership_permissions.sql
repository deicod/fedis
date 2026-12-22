CREATE TABLE fedis.membership_permissions (
    membership_id bigint NOT NULL REFERENCES fedis.account_memberships ON DELETE CASCADE,
    permission text COLLATE "C" NOT NULL CHECK (permission IN (
        'upload_media', 'publish_public', 'publish_unlisted', 'edit_public', 'edit_unlisted',
        'edit_profile', 'manage_follows', 'manage_blocks', 'read_followers_only',
        'read_direct', 'send_direct', 'invite', 'manage_memberships',
        'transfer_ownership', 'delete_account'
    )),
    allowed boolean NOT NULL,
    PRIMARY KEY (membership_id, permission)
);

-- No direct reads or writes by the service. Changes require the owner workflow.
REVOKE ALL ON fedis.membership_permissions FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.permission_inputs(person bigint, membership bigint, profile bigint, action text)
RETURNS TABLE(role text, allowed boolean)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT m.role, p.allowed
    FROM fedis.active_memberships(person) m
    LEFT JOIN fedis.membership_permissions p
        ON p.membership_id = m.membership_id AND p.permission = action
    WHERE m.membership_id = membership AND m.account_id = profile;
END;

REVOKE ALL ON FUNCTION fedis.permission_inputs(bigint, bigint, bigint, text)
    FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.permission_inputs(bigint, bigint, bigint, text) TO fedis_runtime;
