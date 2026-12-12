CREATE TABLE workstation_batches (
    operation_id TEXT PRIMARY KEY NOT NULL REFERENCES target_submission_receipts(operation_id) ON DELETE CASCADE,
    operator_id TEXT NOT NULL,
    submitted_at_unix_ms INTEGER NOT NULL,
    action TEXT NOT NULL,
    expires_at_unix_ms INTEGER,
    versions_json TEXT NOT NULL
) STRICT;
CREATE INDEX workstation_batches_recent ON workstation_batches(operator_id, submitted_at_unix_ms DESC, operation_id DESC);
CREATE TABLE workstation_foregrounds (
    device_id TEXT PRIMARY KEY NOT NULL REFERENCES devices(device_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK(revision > 0)
) STRICT;
