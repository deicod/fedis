-- The public actor and its signed Updates use the same presentation.
-- Never include credential source, posting defaults, or private media.
CREATE FUNCTION fedis.actor_profile(uri text) RETURNS text
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object(
        '@context',jsonb_build_array('https://www.w3.org/ns/activitystreams',
            'https://w3id.org/security/v1',
            '{"manuallyApprovesFollowers":"as:manuallyApprovesFollowers",
              "discoverable":"http://joinmastodon.org/ns#discoverable",
              "indexable":"http://joinmastodon.org/ns#indexable",
              "PropertyValue":"http://schema.org/PropertyValue","value":"http://schema.org/value"}'::jsonb),
        'name',a.display_name,'summary',replace(fedis.field_text(a.bio,false),E'\n','<br>'),
        'discoverable',a.discoverable,'indexable',a.indexable,'manuallyApprovesFollowers',a.locked,
        'attachment',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'type','PropertyValue','name',f.name,'value',fedis.field_text(f.value,false)) ORDER BY f.position)
            FROM fedis.profile_fields f WHERE f.account_id=a.id),'[]'::jsonb),
        'icon',CASE WHEN images ? 'avatar' THEN jsonb_build_object(
            'type','Image','mediaType','image/png','url',images->'avatar') END,
        'image',CASE WHEN images ? 'header' THEN jsonb_build_object(
            'type','Image','mediaType','image/png','url',images->'header') END)::text
    FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
    CROSS JOIN LATERAL fedis.profile_images(a.id) images
    WHERE a.kind='local' AND NOT a.suspended AND i.actor_uri=uri;
END;
REVOKE ALL ON FUNCTION fedis.actor_profile(text) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.actor_profile(text) TO fedis_runtime;

-- Coalesce fields and both images written by one profile save. The
-- existing actor update path fences superseded events and rechecks the
-- exact activation, origin, blocks and suspension before signing.
ALTER TABLE fedis.actor_updates ADD COLUMN profile_change xid8;
CREATE FUNCTION fedis.capture_profile() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    subject bigint;
    work bigint;
BEGIN
    IF TG_TABLE_NAME='accounts' THEN subject := NEW.id;
    ELSIF TG_OP='DELETE' THEN subject := OLD.account_id;
    ELSE subject := NEW.account_id; END IF;
    IF NOT EXISTS (SELECT FROM fedis.accounts WHERE id=subject AND kind='local' AND NOT suspended)
       OR EXISTS (SELECT FROM fedis.actor_updates WHERE account_id=subject AND profile_change=pg_current_xact_id())
       THEN RETURN NULL; END IF;
    INSERT INTO fedis.actor_updates(account_id,suspended,audience,last_id,profile_change)
        SELECT subject,false,pg_current_snapshot(),max(follower),pg_current_xact_id()
        FROM fedis.local_follows WHERE followed=subject AND active HAVING max(follower) IS NOT NULL
        RETURNING id INTO work;
    IF FOUND THEN PERFORM fedis.enqueue('actor_update',work); END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_profile() FROM PUBLIC;
CREATE TRIGGER capture_profile AFTER UPDATE OF display_name,bio,locked,discoverable,indexable
ON fedis.accounts FOR EACH ROW WHEN (NEW.kind='local' AND
    (OLD.display_name,OLD.bio,OLD.locked,OLD.discoverable,OLD.indexable) IS DISTINCT FROM
    (NEW.display_name,NEW.bio,NEW.locked,NEW.discoverable,NEW.indexable))
EXECUTE FUNCTION fedis.capture_profile();
CREATE TRIGGER capture_fields AFTER INSERT OR UPDATE OR DELETE ON fedis.profile_fields
FOR EACH ROW EXECUTE FUNCTION fedis.capture_profile();
CREATE TRIGGER capture_images AFTER UPDATE OF profile_slot ON fedis.media
FOR EACH ROW WHEN (OLD.profile_slot IS DISTINCT FROM NEW.profile_slot)
EXECUTE FUNCTION fedis.capture_profile();

DO $$
DECLARE
    definition text := pg_get_functiondef('fedis.delivery_target(bigint,bigint,bigint)'::regprocedure);
    actor text := $anchor$'object',jsonb_build_object('type','Person'$anchor$;
BEGIN
    IF strpos(definition,actor)=0 THEN RAISE EXCEPTION 'missing actor target'; END IF;
    EXECUTE replace(definition,actor,
        $body$'object',coalesce(fedis.actor_profile(sender.actor_uri)::jsonb,'{}') ||
                jsonb_build_object('type','Person'$body$);
END
$$;
