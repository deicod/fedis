-- App grants must match the current generation, even after re-enrollment.
ALTER TABLE fedis.oauth_applications
    ADD COLUMN grant_generation bigint NOT NULL DEFAULT 0;

CREATE TABLE fedis.client_enrollment_history (
    login name NOT NULL,
    client_id text COLLATE "C" NOT NULL,
    action text NOT NULL CHECK (action IN ('enroll', 'withdraw')),
    changed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON fedis.client_enrollment_history FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.set_client_enrollment(target text, desired boolean)
RETURNS void LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    previous boolean;
BEGIN
    SELECT confidential INTO STRICT previous
    FROM fedis.oauth_applications WHERE client_id = target FOR UPDATE;
    IF previous = desired THEN
        RETURN;
    END IF;

    UPDATE fedis.oauth_applications
    SET confidential = desired,
        grant_generation = grant_generation + CASE WHEN desired THEN 0 ELSE 1 END
    WHERE client_id = target;

    INSERT INTO fedis.client_enrollment_history (login, client_id, action)
    VALUES (session_user, target, CASE WHEN desired THEN 'enroll' ELSE 'withdraw' END);
END
$$;

CREATE FUNCTION fedis.enroll_client(client_id text)
RETURNS void LANGUAGE sql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
RETURN fedis.set_client_enrollment(client_id, true);

CREATE FUNCTION fedis.withdraw_client(client_id text)
RETURNS void LANGUAGE sql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
RETURN fedis.set_client_enrollment(client_id, false);

REVOKE ALL ON FUNCTION fedis.set_client_enrollment(text, boolean),
    fedis.enroll_client(text), fedis.withdraw_client(text)
    FROM PUBLIC, fedis_runtime, fedis_operator;
GRANT USAGE ON SCHEMA fedis TO fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.enroll_client(text), fedis.withdraw_client(text)
    TO fedis_operator;
