-- UserRepository owns this column.
ALTER TABLE users
    ADD COLUMN locale VARCHAR(5) NOT NULL DEFAULT 'en_US',
    ADD CHECK (locale ~ '^[a-z]{2}(-[A-Z]{2}|_[A-Z]{2})?$');
