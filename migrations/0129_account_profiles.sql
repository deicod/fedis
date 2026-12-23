-- The Android client refreshes its own account through verify_credentials
-- and profile saves. Use the same active follows and public post count as
-- the account endpoint, keeping private source fields in this function.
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
                'language', d.language, 'quote_policy', d.quote_policy)
        ))::text
    FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
    LEFT JOIN fedis.posting_defaults d ON d.membership_id=m.id
    WHERE m.id=member;
END;

-- Fill a missing card from a public status served by the actor's own
-- origin. Only use the existing, verified URI and handle binding. Never
-- supersede an explicit profile read or its retry window.
CREATE FUNCTION fedis.seed_profiles(cards text) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout='250ms' AS $$
DECLARE
    subjects jsonb := cards::jsonb;
    item record;
BEGIN
    IF jsonb_typeof(subjects)<>'array' OR jsonb_array_length(subjects)>64 THEN RETURN; END IF;
    FOR item IN
        SELECT DISTINCT ON (i.id) i.id,i.actor_uri,r.handle,card->'details' AS details
        FROM jsonb_array_elements(subjects) card
        JOIN fedis.account_ids i ON i.actor_uri=card->>'actor'
        JOIN fedis.remote_actors r ON r.account_id=i.id AND r.handle=card->>'handle'
        LEFT JOIN fedis.remote_profiles p ON p.subject=i.id AND p.handle=r.handle
        WHERE (p.details IS NULL OR p.refreshed<=now()-interval '1 day')
            AND (p.next_lookup IS NULL OR p.next_lookup<=now())
        ORDER BY i.id
    LOOP
        IF fedis.claim_profile(item.id,NULL,false)=item.actor_uri THEN
            PERFORM fedis.save_profile(item.id,item.actor_uri,item.handle,item.details::text);
        END IF;
    END LOOP;
END
$$;
REVOKE ALL ON FUNCTION fedis.seed_profiles(text) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.seed_profiles(text) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.status_profile(target bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce((
        SELECT fedis.profile_card(target,NULL,'read:accounts')::jsonb
        FROM fedis.accounts a WHERE a.id=target AND a.kind='local'
    ),(
        SELECT CASE WHEN p.refreshed > now()-interval '1 day' THEN
            jsonb_strip_nulls(jsonb_build_object(
                'display_name',p.details->'display_name','note',p.details->'note',
                'created_at',p.details->'created_at','url',p.details->'url',
                'bot',p.details->'bot','locked',p.details->'locked',
                'followers_count',p.details->'followers_count',
                'following_count',p.details->'following_count',
                'statuses_count',p.details->'statuses_count'))
            ELSE '{}'::jsonb END
            -- A feed can arrive before the first profile read. Offer a
            -- local avatar URL for a verified handle with no cached card.
            -- The image route must refresh and authorize the actual source.
            -- A fresh card without an image (including a rejected identity)
            -- suppresses the placeholder until the next lookup is due.
            || CASE WHEN fedis.restricted(target,'sensitive') THEN '{}'::jsonb
                ELSE coalesce((
                    SELECT jsonb_object_agg(name,'https://'||i.domain||'/api/v1/accounts/'||target||'/images/'||slot)
                    FROM unnest(ARRAY['avatar','header']) slot
                    CROSS JOIN LATERAL unnest(ARRAY[slot,slot||'_static']) name
                    WHERE jsonb_typeof(p.details->slot)='string'
                       OR (slot='avatar' AND (p.refreshed IS NULL OR p.refreshed<=now()-interval '1 day'
                           OR (p.details IS NULL AND p.next_lookup<=now())))
                ),'{}'::jsonb) END
        FROM fedis.remote_actors r
        JOIN fedis.effective_accounts a ON a.id=r.account_id AND NOT a.suspended
        LEFT JOIN fedis.remote_profiles p ON p.subject=r.account_id AND p.handle=r.handle
        CROSS JOIN fedis.instance i
        WHERE r.account_id=target AND r.handle IS NOT NULL
    ),'{}'::jsonb);
END;
