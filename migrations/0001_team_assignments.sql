CREATE TABLE league_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    guild_id TEXT NOT NULL
);

CREATE TABLE team_assignments (
    assignment_id INTEGER PRIMARY KEY,
    team_key TEXT NOT NULL,
    member_id TEXT NOT NULL,
    started_at INTEGER NOT NULL DEFAULT (unixepoch()),
    ended_at INTEGER
);

CREATE UNIQUE INDEX one_current_assignment_per_team
    ON team_assignments (team_key) WHERE ended_at IS NULL;
