-- Expand exactly one page through the normal worker interface. No transport.
SET ROLE fedis_runtime;
DO $$
DECLARE
    lease record;
BEGIN
    SELECT * INTO STRICT lease FROM fedis.claim_jobs('expand',1);
    ASSERT NOT fedis.expand_create(lease.job_id,lease.generation);
    ASSERT fedis.finish_job(lease.job_id,lease.generation,NULL);
END $$;
