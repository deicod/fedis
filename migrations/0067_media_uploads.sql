ALTER TABLE fedis.media
    ADD COLUMN description text CHECK (length(description)<=1500),
    ADD COLUMN focus_x float8 CHECK (focus_x BETWEEN -1 AND 1),
    ADD COLUMN focus_y float8 CHECK (focus_y BETWEEN -1 AND 1),
    ADD CHECK ((focus_x IS NULL)=(focus_y IS NULL));

-- Opaque cancellation capability. A crashed writer holds capacity only until expiry.
CREATE TABLE fedis.media_reservations (
    ticket uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id bigint NOT NULL,
    uploader bigint NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '2 minutes'
);
REVOKE ALL ON fedis.media_reservations FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.media_actor(digest bytea, OUT actor bigint, OUT member bigint)
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE person bigint;
BEGIN
    SELECT m.account_id,m.id,m.user_id INTO actor,member,person
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND t.grant_generation=a.grant_generation
      AND u.state='active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && ARRAY['write','write:media']
    FOR SHARE;
    IF NOT EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'upload_media')
                   WHERE coalesce(allowed,role IN ('editor','manager','owner')))
    THEN RAISE insufficient_privilege; END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.media_actor(bytea) FROM PUBLIC;

CREATE FUNCTION fedis.reserve_media(digest bytea) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE who record; result text;
BEGIN
    SELECT * INTO who FROM fedis.media_actor(digest);
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'quota reservation requires read committed';
    END IF;
    PERFORM pg_advisory_xact_lock(67001,1);
    DELETE FROM fedis.media_reservations WHERE expires_at<=clock_timestamp();
    -- A single snapshot sees either the reservation or its committed files.
    IF (SELECT sum(bytes)>1073741824-8388608 OR
               sum(bytes) FILTER (WHERE account_id=who.actor)>67108864-8388608
        FROM (SELECT account_id,8388608 AS bytes FROM fedis.media_reservations
              UNION ALL
              SELECT m.account_id,f.byte_count FROM fedis.media_files f
              JOIN fedis.media m ON m.id=f.media_id) usage)
    THEN RETURN NULL; END IF;
    INSERT INTO fedis.media_reservations(account_id,uploader) VALUES(who.actor,who.member)
    RETURNING ticket::text INTO result;
    RETURN result;
END
$$;

CREATE FUNCTION fedis.cancel_media(reservation text) RETURNS boolean
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    WITH removed AS (DELETE FROM fedis.media_reservations WHERE ticket=reservation::uuid RETURNING 1)
    SELECT EXISTS (SELECT FROM removed);
END;

CREATE FUNCTION fedis.accept_media(digest bytea,reservation text,raw_key text,raw_bytes bigint,
    thumb_key text,thumb_bytes bigint,alt_text text,x float8,y float8) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE who record; draft bigint;
BEGIN
    SELECT * INTO who FROM fedis.media_actor(digest);
    DELETE FROM fedis.media_reservations WHERE ticket=reservation::uuid
        AND account_id=who.actor AND uploader=who.member AND expires_at>clock_timestamp();
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;
    IF raw_bytes+coalesce(thumb_bytes,0)>8388608 OR (thumb_key IS NULL)<>(thumb_bytes IS NULL)
    THEN RAISE invalid_parameter_value; END IF;
    INSERT INTO fedis.media(account_id,uploader,description,focus_x,focus_y)
        VALUES(who.actor,who.member,alt_text,x,y) RETURNING id INTO draft;
    INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
        VALUES(raw_key,draft,1,'input',raw_bytes,'application/octet-stream');
    IF thumb_key IS NOT NULL THEN
        INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
            VALUES(thumb_key,draft,1,'thumbnail_input',thumb_bytes,'application/octet-stream');
    END IF;
    PERFORM fedis.enqueue('media',draft);
    RETURN draft;
END
$$;
REVOKE ALL ON FUNCTION fedis.reserve_media(bytea), fedis.cancel_media(text),
    fedis.accept_media(bytea,text,text,bigint,text,bigint,text,float8,float8) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.reserve_media(bytea), fedis.cancel_media(text),
    fedis.accept_media(bytea,text,text,bigint,text,bigint,text,float8,float8) TO fedis_runtime;
