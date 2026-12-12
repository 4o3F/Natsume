CREATE TABLE workstation_environment (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    source_device_id TEXT NOT NULL,
    saved_at_unix_ms INTEGER NOT NULL,
    client_version TEXT NOT NULL,
    template_version TEXT NOT NULL
) STRICT;
