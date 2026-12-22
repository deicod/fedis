ALTER TABLE fedis.accounts
    ADD COLUMN display_name text NOT NULL DEFAULT '' CHECK (length(display_name)<=256),
    ADD COLUMN bio text NOT NULL DEFAULT '' CHECK (length(bio)<=4096),
    ADD COLUMN discoverable boolean NOT NULL DEFAULT false;

-- Review is independent of post activity. Absent rows are unreviewed.
CREATE TABLE fedis.tag_reviews (
    tag text COLLATE "C" PRIMARY KEY CHECK (fedis.tag_name(tag) IS NOT DISTINCT FROM tag),
    approved boolean NOT NULL
);
REVOKE ALL ON fedis.tag_reviews FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.account_page(digest bytea, raw text, mode text, followed_only boolean,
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
REVOKE ALL ON FUNCTION fedis.account_page(bytea,text,text,boolean,integer,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.account_page(bytea,text,text,boolean,integer,integer) TO fedis_runtime;

CREATE FUNCTION fedis.tag_page(digest bytea, raw text, exclude_unreviewed boolean,
    amount integer, skipped integer)
RETURNS TABLE(name text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id FROM fedis.verify_token(digest) v
        WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read','read:search']
        UNION ALL SELECT NULL::bigint WHERE digest IS NULL AND skipped=0
    ), input AS MATERIALIZED (
        SELECT regexp_replace(fedis.fold_tag(btrim(raw)), '^#', '') AS prefix
        WHERE octet_length(raw) BETWEEN 1 AND 1024 AND amount BETWEEN 1 AND 40
          AND skipped BETWEEN 0 AND 1000
    )
    SELECT DISTINCT t.tag FROM reader r CROSS JOIN input i CROSS JOIN fedis.post_tags t
    JOIN fedis.posts p ON p.id=t.post_id JOIN fedis.accounts a ON a.id=p.author_id
    LEFT JOIN fedis.tag_reviews review ON review.tag=t.tag
    WHERE i.prefix<>'' AND starts_with(t.tag,i.prefix)
      AND coalesce(review.approved,NOT exclude_unreviewed)
      AND p.audience='public' AND p.deleted_at IS NULL AND p.boost_of_id IS NULL
      AND NOT a.suspended AND a.kind<>'instance'
      AND NOT EXISTS (SELECT FROM fedis.local_blocks b
          WHERE (b.blocker,b.blocked) IN ((r.account_id,a.id),(a.id,r.account_id)))
    -- C ordering puts the exact prefix first and never depends on post counts.
    ORDER BY t.tag LIMIT greatest(0,least(amount,40)) OFFSET greatest(0,least(skipped,1000));
END;
REVOKE ALL ON FUNCTION fedis.tag_page(bytea,text,boolean,integer,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.tag_page(bytea,text,boolean,integer,integer) TO fedis_runtime;
