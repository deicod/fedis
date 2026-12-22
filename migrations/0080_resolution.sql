CREATE TABLE fedis.search_mutes (
    reader bigint REFERENCES fedis.accounts(id) ON DELETE CASCADE,
    subject bigint REFERENCES fedis.accounts(id) ON DELETE CASCADE,
    PRIMARY KEY (reader,subject)
);
REVOKE ALL ON fedis.search_mutes FROM PUBLIC, fedis_runtime, fedis_operator;

-- Filter muted subjects before ranking, including on cached fallback.
CREATE OR REPLACE FUNCTION fedis.account_page(digest bytea, raw text, mode text, followed_only boolean,
    amount integer, skipped integer)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    viewer bigint;
    granted text[];
    needle text;
    host text;
BEGIN
    IF digest IS NOT NULL THEN
        SELECT v.account_id,coalesce(v.scopes,t.scopes) INTO viewer,granted
        FROM fedis.verify_token(digest) v
        LEFT JOIN fedis.app_tokens t ON t.token_digest=digest AND t.application_id=v.id;
        IF NOT FOUND THEN RETURN QUERY SELECT 401,NULL::text; RETURN; END IF;
        IF NOT coalesce(granted && ARRAY['read', CASE WHEN mode='combined'
            THEN 'read:search' ELSE 'read:accounts' END],false) THEN
            RETURN QUERY SELECT 403,NULL::text; RETURN;
        END IF;
    END IF;
    IF viewer IS NULL AND (mode='search' OR skipped<>0 OR followed_only) THEN
        RETURN QUERY SELECT CASE WHEN digest IS NULL THEN 401 ELSE 422 END,NULL::text;
        RETURN;
    END IF;
    IF (mode IN ('lookup','search','combined') AND amount BETWEEN 1 AND 40
        AND skipped BETWEEN 0 AND 1000 AND octet_length(raw) BETWEEN 1 AND 1024) IS NOT TRUE THEN
        RETURN QUERY SELECT 400,NULL::text; RETURN;
    END IF;
    SELECT domain INTO STRICT host FROM fedis.instance WHERE singleton;
    needle := regexp_replace(fedis.fold_tag(btrim(raw)), '^@', '');
    RETURN QUERY
    WITH candidates AS (
        SELECT a.*,i.actor_uri,coalesce(r.handle,a.username) AS acct,
            coalesce(r.handle,a.username || '@' || host) AS qualified
        FROM fedis.accounts a JOIN fedis.account_ids i ON i.id=a.id
        LEFT JOIN fedis.remote_actors r ON r.account_id=a.id
        WHERE NOT a.suspended AND (a.kind='local' OR r.handle IS NOT NULL)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((viewer,a.id),(a.id,viewer)))
          AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=viewer AND m.subject=a.id)
          AND (NOT followed_only OR EXISTS (SELECT FROM fedis.local_follows f
              WHERE f.follower=viewer AND f.followed=a.id AND f.active))
    ), ranked AS (
        SELECT c.*, CASE
            WHEN needle IN (acct,qualified) THEN 0
            WHEN mode='lookup' THEN NULL
            WHEN starts_with(qualified,needle) OR starts_with(fedis.fold_tag(display_name),needle) THEN 1
            WHEN discoverable AND strpos(fedis.fold_tag(bio),needle)>0 THEN 2
        END AS priority FROM candidates c WHERE needle<>''
    ), page AS (
        SELECT * FROM ranked WHERE priority IS NOT NULL
        ORDER BY priority,acct COLLATE "C",id LIMIT amount OFFSET skipped
    )
    SELECT 200,coalesce(json_agg(json_build_object('id',id::text,'username',username,
        'acct',acct,'display_name',display_name,'locked',locked,'uri',actor_uri,
        'url',CASE WHEN kind='local' THEN 'https://' || host || '/@' || username ELSE actor_uri END)
        ORDER BY priority,acct COLLATE "C",id)::text,'[]') FROM page;
END;
$$;

-- Never use the remote response as a payload or as a grant. Pin a discovered
-- handle to its stable ID even across reassignment during the network trip.
CREATE FUNCTION fedis.resolved_search(digest bytea, target bigint, uri text, accounts_only boolean,
    followed_only boolean)
RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor FROM fedis.verify_token(digest) v
        WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read',
            CASE WHEN accounts_only THEN 'read:accounts' ELSE 'read:search' END]
    )
    SELECT json_build_object('account', (p.payload::json)->0)::text
    FROM reader CROSS JOIN fedis.remote_actors r
    JOIN fedis.account_ids i ON i.id=r.account_id
    CROSS JOIN LATERAL fedis.account_page(digest,r.handle,
        CASE WHEN accounts_only THEN 'search' ELSE 'combined' END,followed_only,1,0) p
    WHERE r.account_id=target AND (uri IS NULL OR i.actor_uri=uri)
      AND p.payload::json->0->>'id'=target::text
    UNION ALL
    SELECT json_build_object('status',s.payload::json)::text
    FROM reader r JOIN fedis.posts p ON p.object_uri=uri
    CROSS JOIN LATERAL fedis.status_batch(ARRAY[p.id],digest) s
    WHERE target IS NULL AND NOT accounts_only AND p.boost_of_id IS NULL
      AND s.viewer=r.actor AND s.post_id=p.id
      AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=r.actor AND m.subject=p.author_id)
      AND NOT EXISTS (SELECT FROM fedis.post_quotes q JOIN fedis.posts quoted ON quoted.id=q.target_id
          JOIN fedis.search_mutes m ON m.subject=quoted.author_id AND m.reader=r.actor
          WHERE q.post_id=p.id AND q.state='accepted');
END;
REVOKE ALL ON FUNCTION fedis.resolved_search(bytea,bigint,text,boolean,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.resolved_search(bytea,bigint,text,boolean,boolean) TO fedis_runtime;
