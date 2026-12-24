-- Say who is limited, as Mastodon does. The counts of a remote person come only
-- from their own server. What this instance knows about them is no total.
CREATE OR REPLACE FUNCTION fedis.profile_card(subject bigint, digest bytea, scope text)
RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT (fedis.alert_account(a.id,false) || jsonb_build_object(
        'note',replace(replace(replace(a.bio,'&','&amp;'),'<','&lt;'),'>','&gt;'),
        'fields',fedis.account_fields(a.id,false))
        || CASE WHEN a.kind='local' THEN jsonb_build_object(
            'followers_count',(SELECT count(*) FROM fedis.local_follows WHERE followed=a.id AND active),
            'following_count',(SELECT count(*) FROM fedis.local_follows WHERE follower=a.id AND active),
            'statuses_count',(SELECT count(*) FROM fedis.posts WHERE author_id=a.id
                              AND deleted_at IS NULL AND audience='public')) ELSE '{}'::jsonb END
        || CASE WHEN fedis.restricted(a.id,'silence') THEN '{"limited":true}'::jsonb
            ELSE '{}'::jsonb END)::text
    FROM fedis.effective_accounts a
    WHERE a.id=subject AND NOT a.suspended AND (a.kind='local' OR EXISTS (
        SELECT FROM fedis.remote_actors r WHERE r.account_id=a.id AND r.handle IS NOT NULL))
      AND (digest IS NULL OR EXISTS (
          SELECT FROM fedis.verify_token(digest) v WHERE v.account_id IS NOT NULL
            AND scope IN ('read:accounts','read:statuses') AND v.scopes && ARRAY['read',scope]
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((v.account_id,a.id),(a.id,v.account_id)))
      ));
END;

-- Keep the fields of a remote person as text. Their server may have verified a
-- link, but Fedis has not.
CREATE FUNCTION fedis.remote_fields(fields jsonb) RETURNS jsonb
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'name',fedis.field_text(f->>'name',false),
        'value',regexp_replace(fedis.note_html(f->>'value'),'^<p>|</p>$','','g'),
        'verified_at',NULL) ORDER BY n),'[]'::jsonb)
    FROM jsonb_array_elements(fields) WITH ORDINALITY AS e(f,n);
END;
REVOKE ALL ON FUNCTION fedis.remote_fields(jsonb) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.save_profile(target bigint, actor text, address text, payload text)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    data jsonb;
BEGIN
    IF octet_length(payload)>65536 THEN RETURN; END IF;
    data := payload::jsonb;
    UPDATE fedis.remote_profiles p SET refreshed=now(),next_lookup=now()+interval '5 minutes',
        details=CASE WHEN data IS NOT NULL THEN jsonb_build_object('display_name',data->>'display_name','note',fedis.note_html(data->>'note'),
            'created_at',data->>'created_at','url',data->>'url','bot',data->'bot','locked',data->'locked',
            'avatar',data->>'avatar','header',data->>'header','followers_count',data->'followers_count',
            'following_count',data->'following_count','statuses_count',data->'statuses_count',
            'fields',fedis.remote_fields(coalesce(data->'fields','[]'))) END
    FROM fedis.remote_actors r JOIN fedis.account_ids i ON i.id=r.account_id
        JOIN fedis.effective_accounts a ON a.id=i.id AND NOT a.suspended
    WHERE p.subject=target AND i.id=target AND i.actor_uri=actor AND r.handle=address AND p.handle=address;
END
$$;
