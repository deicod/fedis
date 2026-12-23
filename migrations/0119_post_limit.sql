-- Permit 5,000 four-byte Unicode scalars per revision. Retain the history
-- limit, permission checks and existing runtime grants on the edit wrappers.
DO $$
DECLARE
    definition text := pg_get_functiondef('fedis.edit_text_status(bigint,bytea,text)'::regprocedure);
    bound constant text := 'octet_length(source) > 16384';
BEGIN
    IF strpos(definition,bound)=0 THEN RAISE EXCEPTION 'unknown edit source limit'; END IF;
    EXECUTE replace(definition,bound,'octet_length(source) > 20000');
END
$$;
