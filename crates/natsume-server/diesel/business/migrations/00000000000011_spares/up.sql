CREATE TABLE workstation_spares (
    device_id TEXT PRIMARY KEY NOT NULL REFERENCES devices(device_id),
    baseline_reset_epoch INTEGER NOT NULL CHECK (baseline_reset_epoch >= 0)
) STRICT;

CREATE TABLE workstation_replacements (
    previous_binding_id TEXT PRIMARY KEY NOT NULL,
    original_device_id TEXT NOT NULL REFERENCES devices(device_id),
    replacement_device_id TEXT NOT NULL REFERENCES devices(device_id),
    replacement_binding_id TEXT NOT NULL UNIQUE,
    CHECK (original_device_id <> replacement_device_id)
) STRICT;
