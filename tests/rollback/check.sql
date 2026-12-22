-- Same connection as reconcile.sql. Compare the rebuilt queue to the later
-- destination and activity identity before allowing any client activity.
RESET ROLE;
DO $$
BEGIN
    ASSERT (SELECT count(*)=1 FROM fedis.deliveries WHERE outcome='pending');
    ASSERT EXISTS (
        SELECT FROM sends s JOIN fedis.deliveries d ON (d.inbox,d.previous)=(s.inbox,s.obsolete)
        JOIN fedis.deliveries prior ON prior.id=s.obsolete
        JOIN fedis.post_events e ON e.id=d.retirement JOIN fedis.posts p ON p.id=e.post_id
        WHERE p.object_uri || '/delete'=s.activity AND d.outcome='pending'
            AND prior.outcome='permanent' AND prior.last_error='deleted');
    ASSERT NOT EXISTS (SELECT FROM fedis.outbound_creates WHERE payload IS NOT NULL);
    ASSERT NOT EXISTS (SELECT FROM fedis.live_changes WHERE event<>'delete');
    ASSERT NOT EXISTS (SELECT id,author_id,object_uri,deleted_at,version FROM tombstones
        EXCEPT SELECT id,author_id,object_uri,deleted_at,version FROM fedis.posts);
END $$;

-- Existing reservations must survive even a repeated timestamp and suffix.
BEGIN;
SET LOCAL ROLE fedis_operator;
SELECT account_id, created FROM fedis.reserve_account_id('https://one.test/users/retired',11) \gset
RESET ROLE;
SELECT :account_id AS reserved, :'created'::boolean AS created INTO TEMP TABLE attempt;
DO $$
BEGIN
    ASSERT (SELECT NOT created AND reserved=id FROM attempt, retired);
    ALTER SEQUENCE fedis.status_suffix RESTART WITH 2;
    ASSERT fedis.insert_text_post(70000,11,'again','again','',false,NULL,'public','{}','{}')
        = (11<<16)+3;
END $$;
ROLLBACK;
