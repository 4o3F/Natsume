CREATE TABLE workstation_layout (
    singleton INTEGER PRIMARY KEY NOT NULL CHECK (singleton = 1),
    layout_json TEXT NOT NULL
) STRICT;
