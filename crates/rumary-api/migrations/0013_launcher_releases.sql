-- LauncherReleaseRepository owns this table.
-- Сам файл лежит в общем хранилище, внешний ключ не даёт удалить его там.
CREATE TABLE launcher_releases (
    platform   TEXT NOT NULL CHECK (platform <> ''),
    version    TEXT NOT NULL CHECK (version ~ '^[0-9]+\.[0-9]+\.[0-9]+$'),
    file_name  TEXT NOT NULL CHECK (file_name <> ''),
    sha256     TEXT NOT NULL REFERENCES stored_files(sha256),
    signature  TEXT NOT NULL CHECK (signature ~ '^[0-9a-f]{128}$'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (platform, version)
);
CREATE INDEX idx_launcher_releases_sha256 ON launcher_releases (sha256);

INSERT INTO permission_nodes (holder_type, holder_id, node_key, value) VALUES
    ('group', 'admin', 'launcher.*', true);
