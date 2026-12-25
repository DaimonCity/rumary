-- UserRepository owns this table. Authentication sessions, TOTP credentials,
-- moderation state and external identities live in their repository tables.
CREATE TABLE IF NOT EXISTS users (
    user_id     UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    login         TEXT NOT NULL UNIQUE,
    nickname      TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    token_version INTEGER NOT NULL DEFAULT 0 CHECK (token_version >= 0),
    is_public     BOOLEAN NOT NULL DEFAULT true,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    locale VARCHAR(5) NOT NULL DEFAULT 'en_US',
    CHECK (locale ~ '^[a-z]{2}(-[A-Z]{2}|_[A-Z]{2})?$'),
    CHECK (char_length(login) BETWEEN 3 AND 20),
    CHECK (char_length(nickname) BETWEEN 3 AND 16),
    CHECK (password_hash <> '')
);

