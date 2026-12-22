-- Addressed by the publisher, never rebuilt from mutable post text on retry.
ALTER TABLE fedis.outbound_creates ADD COLUMN payload jsonb
    CHECK (octet_length(payload::text) <= 1048576);

-- One still-authorized route suffices for an exact shared inbox. Never
-- substitute a new follower or a newly advertised endpoint for the old one.
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT sender.actor_uri, recipient.actor_uri, d.inbox, c.uri, c.payload::text,
           floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.outbound_creates c ON c.event=d.event
    JOIN fedis.post_events e ON e.id=c.event
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version AND p.audience=c.audience
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    JOIN fedis.account_ids sender ON sender.id=a.id
    JOIN fedis.delivery_recipients r ON r.delivery=d.id
    JOIN fedis.remote_actors remote ON remote.account_id=r.recipient
    JOIN fedis.accounts b ON b.id=r.recipient AND NOT b.suspended
    JOIN fedis.account_ids recipient ON recipient.id=b.id
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending' AND p.deleted_at IS NULL
      AND d.inbox=CASE WHEN r.personal THEN remote.inbox ELSE remote.shared_inbox END
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND CASE WHEN b.id=ANY(c.explicit_ids) THEN r.personal AND EXISTS (
          SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=b.id)
      ELSE b.id<=c.last_follower AND EXISTS (
          SELECT FROM fedis.local_follows WHERE follower=b.id AND followed=a.id AND active
            AND pg_visible_in_snapshot(activation,c.publication))
      END
    ORDER BY r.recipient LIMIT 1
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;
