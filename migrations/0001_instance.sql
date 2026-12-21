CREATE TABLE fedis.instance (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    domain text NOT NULL
);

REVOKE ALL ON SCHEMA fedis FROM PUBLIC, fedis_runtime;
REVOKE ALL ON fedis.instance, fedis._sqlx_migrations FROM PUBLIC, fedis_runtime;
GRANT USAGE ON SCHEMA fedis TO fedis_runtime;
GRANT SELECT ON fedis.instance, fedis._sqlx_migrations TO fedis_runtime;
