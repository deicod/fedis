-- Run on the primary under a separate read-only monitoring identity.
-- Collapse even unexpected queue names before aggregation.
WITH queues AS (
    SELECT CASE WHEN kind IN ('expand','actor_update','domain_cleanup','home','search',
        'notifications','notification_decision','remote_alert','mention','quote','favourite',
        'follow','follow_request','media','push','incoming_flag','deliver')
        THEN kind ELSE 'other' END AS queue,
        count(*) AS depth,
        greatest(0,extract(epoch FROM statement_timestamp()-min(coalesce(lease_until,run_at)))) AS overdue_seconds
    FROM fedis.jobs GROUP BY 1
)
SELECT json_build_object(
    'queues',coalesce((SELECT json_object_agg(queue,json_build_object(
        'depth',depth,'overdue_seconds',overdue_seconds)) FROM queues),'{}'::json),
    'peers_cooling',(SELECT count(*) FROM fedis.delivery_origins WHERE cooldown>statement_timestamp()),
    'live_pending',(SELECT count(*) FROM fedis.live_changes WHERE batch_position IS NULL),
    'database_bytes',pg_database_size(current_database()),
    'media_bytes',(SELECT coalesce(sum(byte_count),0) FROM fedis.media_files),
    'replicas',(SELECT count(*) FROM pg_stat_replication),
    'unknown_replay_positions',(SELECT count(*) FROM pg_stat_replication WHERE replay_lsn IS NULL),
    'max_replay_bytes',(SELECT max(pg_wal_lsn_diff(pg_current_wal_lsn(),replay_lsn)) FROM pg_stat_replication),
    'archive_enabled',current_setting('archive_mode') <> 'off',
    'archive_failures',failed_count,
    'archive_age_seconds',extract(epoch FROM statement_timestamp()-last_archived_time),
    'archive_failed',coalesce(last_failed_time > coalesce(last_archived_time,'-infinity'),false)
)::text FROM pg_stat_archiver
