-- The sole writer has paused. Export only the restrictions, reservations and
-- send decisions for this incident. Keep change evidence off the new timeline.
DO $$
BEGIN
    ASSERT NOT EXISTS (SELECT FROM fedis.verify_token(sha256('revoked')));
    ASSERT (SELECT username='corrupt' FROM fedis.accounts WHERE id=70000);
    ASSERT (SELECT count(*)=2 FROM fedis.posts WHERE deleted_at IS NOT NULL);
    ASSERT (SELECT count(*)=1 FROM fedis.deliveries WHERE last_error='deleted');
    ASSERT (SELECT count(*)=1 FROM fedis.deliveries WHERE retirement IS NOT NULL AND outcome='pending');
END $$;
COPY fedis.membership_history TO '/shared/history/members';
COPY (SELECT id,actor_uri FROM fedis.account_ids WHERE actor_uri='https://one.test/users/retired')
    TO '/shared/history/actors';
COPY (SELECT id,author_id,object_uri,deleted_at,version FROM fedis.posts WHERE deleted_at IS NOT NULL)
    TO '/shared/history/posts';
COPY (SELECT d.inbox,p.object_uri || '/delete' AS activity,prior.id AS obsolete
    FROM fedis.deliveries d JOIN fedis.deliveries prior ON prior.id=d.previous
    JOIN fedis.post_events e ON e.id=d.retirement JOIN fedis.posts p ON p.id=e.post_id
    WHERE prior.outcome='permanent' AND prior.last_error='deleted' AND d.outcome='pending')
    TO '/shared/history/sends';
