CREATE TABLE fedis.home_entries (
    account_id bigint REFERENCES fedis.accounts,
    post_id bigint REFERENCES fedis.posts,
    PRIMARY KEY (account_id, post_id)
);
CREATE INDEX home_by_post ON fedis.home_entries(post_id,account_id);
CREATE TABLE fedis.home_progress (
    job_id bigint PRIMARY KEY REFERENCES fedis.jobs ON DELETE CASCADE,
    after_id bigint NOT NULL
);
REVOKE ALL ON fedis.home_entries, fedis.home_progress FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.prepare_home(task bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    batch CONSTANT integer := 64;
    item record;
    page bigint[];
    readers bigint[];
    removed integer;
BEGIN
    IF NOT fedis.lock_job(task,token) THEN RAISE insufficient_privilege; END IF;
    SELECT p.id, p.author_id, p.audience, p.deleted_at, a.suspended,
           c.last_follower, c.publication, coalesce(h.after_id,0) AS cursor_id
    INTO item FROM fedis.jobs j
    JOIN fedis.post_events e ON e.id=j.work_id
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local'
    LEFT JOIN fedis.outbound_creates c ON c.event=e.id
    LEFT JOIN fedis.home_progress h ON h.job_id=j.id
    WHERE j.id=task AND j.kind='home';
    IF NOT FOUND THEN RETURN false; END IF;

    IF item.deleted_at IS NOT NULL THEN
        DELETE FROM fedis.home_entries WHERE post_id=item.id AND account_id IN (
            SELECT account_id FROM fedis.home_entries WHERE post_id=item.id
            ORDER BY account_id LIMIT batch);
        GET DIAGNOSTICS removed = ROW_COUNT;
        RETURN removed=batch;
    END IF;
    IF item.suspended THEN RETURN false; END IF;

    -- Reuse the publication bound retained through edits. Direct addresses
    -- are a small explicit set and never expand to the full follower list.
    IF item.audience='direct' THEN
        page := ARRAY(SELECT account_id FROM fedis.post_recipients
            WHERE post_id=item.id AND account_id>item.cursor_id ORDER BY account_id LIMIT batch);
    ELSE
        page := ARRAY(SELECT follower FROM fedis.local_follows
            WHERE followed=item.author_id AND active AND follower>item.cursor_id
            AND follower<=item.last_follower ORDER BY follower LIMIT batch);
    END IF;

    -- Serialize concurrent writers in account order. Trim in a separate
    -- statement so it sees the preceding writer's commit after a lock wait.
    readers := ARRAY(
        SELECT a.id FROM fedis.accounts a
        JOIN fedis.local_follows f ON f.follower=a.id AND f.followed=item.author_id
        WHERE a.id=ANY(page) AND a.kind='local' AND NOT a.suspended AND f.active
          AND pg_visible_in_snapshot(f.activation,item.publication)
          AND EXISTS (SELECT FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
                      WHERE m.account_id=a.id AND u.state='active')
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((a.id,item.author_id),(item.author_id,a.id)))
        ORDER BY a.id FOR NO KEY UPDATE OF a);
    INSERT INTO fedis.home_entries SELECT unnest(readers), item.id ON CONFLICT DO NOTHING;
    -- At most one extra row per account, even for an out-of-order arrival.
    DELETE FROM fedis.home_entries h USING unnest(readers) r(id)
    CROSS JOIN LATERAL (
        SELECT post_id FROM fedis.home_entries WHERE account_id=r.id
        ORDER BY post_id DESC OFFSET 256 LIMIT 1
    ) old WHERE h.account_id=r.id AND h.post_id=old.post_id;

    IF cardinality(page)<batch THEN RETURN false; END IF;
    INSERT INTO fedis.home_progress VALUES(task,page[batch])
        ON CONFLICT (job_id) DO UPDATE SET after_id=excluded.after_id;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.prepare_home(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.prepare_home(bigint,bigint) TO fedis_runtime;
