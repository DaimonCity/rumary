-- StorageRepository owns these tables.
-- Содержимое лежит на диске один раз под именем sha256, здесь описание файла
-- и его место в сборках.
CREATE TABLE stored_files (
    sha256     TEXT PRIMARY KEY CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    sha1       TEXT NOT NULL CHECK (sha1 ~ '^[0-9a-f]{40}$'),
    size       BIGINT NOT NULL CHECK (size >= 0),
    name       TEXT NOT NULL CHECK (name <> ''),
    created_by UUID REFERENCES users(user_id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Общий состав сборки. Внешний ключ не даёт удалить используемый файл.
CREATE TABLE instance_files (
    instance_id UUID NOT NULL REFERENCES instances(id) ON DELETE CASCADE,
    path        TEXT NOT NULL CHECK (path <> ''),
    sha256      TEXT NOT NULL REFERENCES stored_files(sha256),
    required    BOOLEAN NOT NULL DEFAULT true
);

-- Отличия конфигурации от общего состава: sha256 IS NULL — файл исключён.
CREATE TABLE configuration_files (
    configuration_id UUID NOT NULL REFERENCES configurations(id) ON DELETE CASCADE,
    path             TEXT NOT NULL CHECK (path <> ''),
    sha256           TEXT REFERENCES stored_files(sha256),
    required         BOOLEAN NOT NULL DEFAULT true
);

-- lower(path): на Windows mods/A.jar и mods/a.jar — один и тот же файл.
CREATE UNIQUE INDEX instance_files_path_key
    ON instance_files (instance_id, lower(path));
CREATE UNIQUE INDEX configuration_files_path_key
    ON configuration_files (configuration_id, lower(path));
CREATE INDEX idx_instance_files_sha256 ON instance_files (sha256);
CREATE INDEX idx_configuration_files_sha256 ON configuration_files (sha256);

INSERT INTO permission_nodes (holder_type, holder_id, node_key, value) VALUES
    ('group', 'admin', 'file.*', true);
