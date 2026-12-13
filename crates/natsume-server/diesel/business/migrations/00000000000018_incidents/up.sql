CREATE TABLE workstation_incidents (
    incident_id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL CHECK (length(CAST(title AS BLOB)) BETWEEN 1 AND 96)
) STRICT;

CREATE TABLE workstation_incident_updates (
    revision INTEGER PRIMARY KEY NOT NULL CHECK (revision BETWEEN 1 AND 9007199254740991),
    incident_id TEXT NOT NULL REFERENCES workstation_incidents(incident_id),
    status TEXT NOT NULL CHECK (status IN ('investigating', 'identified', 'monitoring', 'resolved')),
    message TEXT NOT NULL CHECK (length(CAST(message AS BLOB)) BETWEEN 1 AND 512),
    created_at_unix_ms INTEGER NOT NULL CHECK (created_at_unix_ms BETWEEN 1 AND 9007199254740991)
) STRICT;

CREATE INDEX workstation_incident_timeline ON workstation_incident_updates(incident_id, revision DESC);
