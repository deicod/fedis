-- Personal preferences are scoped to a membership, including on shared accounts.
ALTER TABLE fedis.posting_defaults ADD COLUMN home_order text NOT NULL DEFAULT 'activity'
    CHECK (home_order IN ('activity','original'));

CREATE OR REPLACE FUNCTION fedis.member_credentials(member bigint) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT
        (jsonb_build_object('header', '', 'header_static', '') ||
         fedis.profile_card(a.id,NULL,'read:accounts')::jsonb || jsonb_build_object(
            'created_at', to_char(to_timestamp((a.id >> 16)/1000.0) AT TIME ZONE 'UTC',
                                  'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'emojis', '[]'::jsonb,
            'discoverable', a.discoverable,
            'source', jsonb_build_object('note', a.bio, 'fields', fedis.account_fields(a.id,true),
                'indexable', a.indexable, 'sensitive', false,
                'privacy', coalesce(d.privacy, CASE WHEN a.locked THEN 'private' ELSE 'public' END),
                'home_order', coalesce(d.home_order, 'activity'),
                'language', d.language, 'quote_policy', d.quote_policy)
        ))::text
    FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
    LEFT JOIN fedis.posting_defaults d ON d.membership_id=m.id
    WHERE m.id=member;
END;

-- Reuse the credential writer's locks, scope check and profile permissions.
-- An omitted order preserves the saved preference on other profile updates.
CREATE FUNCTION fedis.update_profile(digest bytea, new_name text, new_note text,
    names text[], vals text[], new_locked boolean, new_discoverable boolean,
    new_indexable boolean, visibility text, lang text, policy text, ordering text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    details text;
    member_id bigint;
BEGIN
    details := fedis.update_profile(digest,new_name,new_note,names,vals,new_locked,
        new_discoverable,new_indexable,visibility,lang,policy);
    IF details IS NULL OR ordering IS NULL THEN RETURN details; END IF;
    SELECT membership_id INTO STRICT member_id FROM fedis.user_tokens WHERE token_digest=digest;
    INSERT INTO fedis.posting_defaults(membership_id,home_order) VALUES(member_id,ordering)
    ON CONFLICT (membership_id) DO UPDATE SET home_order=excluded.home_order;
    RETURN fedis.member_credentials(member_id);
END
$$;
REVOKE ALL ON FUNCTION fedis.update_profile(bytea,text,text,text[],text[],boolean,boolean,boolean,text,text,text,text)
    FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.update_profile(bytea,text,text,text[],text[],boolean,boolean,boolean,text,text,text,text)
    TO fedis_runtime;

CREATE FUNCTION fedis.home_originals(digest bytea) RETURNS boolean
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (SELECT FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.posting_defaults d ON d.membership_id=t.membership_id
        WHERE v.scopes && ARRAY['read','read:statuses'] AND d.home_order='original');
END;
REVOKE ALL ON FUNCTION fedis.home_originals(bytea) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.home_originals(bytea) TO fedis_runtime;

-- The original's time-based ID positions a boost. The wrapper ID makes
-- the order total even when the reader follows both accounts.
CREATE INDEX home_by_original ON fedis.posts(author_id,coalesce(boost_of_id,id),id)
    WHERE deleted_at IS NULL;

-- Resolve only the three possible HTTP bounds. Keep a boost's position
-- through undo and unfollow. This lookup supplies no post contents or
-- access grants. Home candidates still require a current follow below.
CREATE FUNCTION fedis.home_boost_bounds(digest bytea, targets bigint[])
RETURNS TABLE(wrapper bigint, original bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT p.id,p.boost_of_id FROM fedis.verify_token(digest) r
    JOIN fedis.posts p ON p.id=ANY(targets)
    WHERE cardinality(targets)<=3 AND r.scopes && ARRAY['read','read:statuses']
      AND p.boost_of_id IS NOT NULL
      AND (p.author_id=r.account_id OR EXISTS (SELECT FROM fedis.local_follow_versions f
          WHERE f.follower=r.account_id AND f.followed=p.author_id)
          OR EXISTS (SELECT FROM fedis.local_follows f
          WHERE f.follower=r.account_id AND f.followed=p.author_id AND f.active));
END;
REVOKE ALL ON FUNCTION fedis.home_boost_bounds(bytea,bigint[]) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.home_boost_bounds(bytea,bigint[]) TO fedis_runtime;

CREATE FUNCTION fedis.home_original_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer,
    skip boolean, lo_order bigint, hi_order bigint)
RETURNS TABLE(candidate bigint, order_id bigint, author bigint, audience_name text, viewer bigint,
    addressed boolean, following boolean, blocked boolean, followers_access boolean,
    direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT account_id FROM fedis.verify_token(digest)
        WHERE scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
    ), hidden AS MATERIALIZED (
        SELECT DISTINCT m.author_id FROM reader r JOIN fedis.list_members m ON m.owner_id=r.account_id
        JOIN fedis.lists l ON l.id=m.list_id AND l.exclusive
    ), authors AS (
        SELECT account_id AS id, NULL::bigint AS through_id FROM reader
        UNION ALL
        SELECT followed, CASE WHEN NOT a.pull AND f.home_generation=a.generation
                              THEN f.missing_through END
        FROM reader r JOIN fedis.local_follows f ON f.follower=r.account_id
        LEFT JOIN fedis.home_authors a ON a.author=f.followed
        WHERE f.active AND NOT EXISTS (SELECT FROM hidden WHERE author_id=f.followed)
    ), tagged AS MATERIALIZED (
        -- Tags belong to the Note itself, never to an Announce wrapper.
        SELECT recent.id FROM reader r JOIN fedis.tag_follows f USING(account_id)
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.post_tags t JOIN fedis.posts p ON p.id=t.post_id
            WHERE fedis.discoverable_by(p.author_id,r.account_id) AND t.tag=f.tag AND p.audience='public' AND p.deleted_at IS NULL
              AND (t.post_id,t.post_id)>(lo_order,lo) AND (hi IS NULL OR (t.post_id,t.post_id)<(hi_order,hi))
              AND NOT EXISTS (SELECT FROM hidden WHERE author_id=p.author_id)
            ORDER BY CASE WHEN newer THEN t.post_id END, t.post_id DESC LIMIT amount
        ) recent
    ), candidates AS (
        SELECT id,id AS position FROM tagged
        UNION
        SELECT p.id,coalesce(p.boost_of_id,p.id) FROM reader r JOIN fedis.home_entries h USING(account_id)
        JOIN fedis.posts p ON p.id=h.post_id
        WHERE NOT EXISTS (SELECT FROM hidden WHERE author_id=p.author_id)
          AND (coalesce(p.boost_of_id,p.id),p.id)>(lo_order,lo)
          AND (hi IS NULL OR (coalesce(p.boost_of_id,p.id),p.id)<(hi_order,hi))
        UNION
        SELECT recent.id,recent.position FROM authors a CROSS JOIN LATERAL (
            SELECT p.id,coalesce(p.boost_of_id,p.id) AS position FROM fedis.posts p
            -- Coverage and evictions still use storage IDs. Apply the
            -- timeline bounds independently before limiting each source.
            WHERE a.through_id IS DISTINCT FROM 0 AND p.id<=coalesce(a.through_id,9223372036854775807)
              AND p.author_id=a.id AND p.deleted_at IS NULL
              AND (coalesce(p.boost_of_id,p.id),p.id)>(lo_order,lo)
              AND (hi IS NULL OR (coalesce(p.boost_of_id,p.id),p.id)<(hi_order,hi))
            ORDER BY CASE WHEN newer THEN coalesce(p.boost_of_id,p.id) END,
                     CASE WHEN newer THEN p.id END, coalesce(p.boost_of_id,p.id) DESC,p.id DESC LIMIT amount
        ) recent
    ), batch AS MATERIALIZED (
        SELECT id,position FROM candidates
        ORDER BY CASE WHEN newer THEN position END, CASE WHEN newer THEN id END,
                 position DESC,id DESC LIMIT amount
    )
    SELECT b.id,b.position,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON s.post_id=b.id AND (SELECT fedis.include_reply(p,s.viewer,NULL,skip,digest) FROM fedis.posts p WHERE p.id=b.id)
      AND (s.author=s.viewer OR s.following OR b.id IN (SELECT id FROM tagged))
    ORDER BY CASE WHEN newer THEN b.position END, CASE WHEN newer THEN b.id END,
             b.position DESC,b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.home_original_page(bytea,bigint,bigint,boolean,integer,boolean,bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.home_original_page(bytea,bigint,bigint,boolean,integer,boolean,bigint,bigint) TO fedis_runtime;
