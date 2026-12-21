CREATE TABLE fedis.oauth_applications (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    client_id text COLLATE "C" UNIQUE NOT NULL,
    secret_digest bytea NOT NULL CHECK (octet_length(secret_digest) = 32),
    name text NOT NULL,
    website text,
    callbacks text[] NOT NULL CHECK (cardinality(callbacks) > 0),
    scopes text[] NOT NULL,
    confidential boolean NOT NULL DEFAULT false
);

-- Only the operator enrollment path may set confidential, even on insert.
REVOKE ALL ON fedis.oauth_applications FROM PUBLIC, fedis_runtime;
GRANT SELECT, INSERT (client_id, secret_digest, name, website, callbacks, scopes)
    ON fedis.oauth_applications TO fedis_runtime;
