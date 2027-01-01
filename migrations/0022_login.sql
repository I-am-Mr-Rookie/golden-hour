ALTER TABLE portal_users ADD COLUMN passkey jsonb, ADD COLUMN recovery_hash bytea;
ALTER TABLE portal_sessions
    ADD COLUMN created_at timestamptz NOT NULL DEFAULT now(),
    ADD COLUMN last_active timestamptz NOT NULL DEFAULT now(),
    ADD COLUMN browser text NOT NULL DEFAULT 'Unknown';

CREATE TABLE portal_challenges (
    id text PRIMARY KEY DEFAULT gen_random_uuid()::text,
    user_id bigint NOT NULL REFERENCES portal_users ON DELETE CASCADE,
    registration_session bytea REFERENCES portal_sessions(token_hash) ON DELETE CASCADE,
    origin text NOT NULL,
    state jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '2 minutes'
);
CREATE INDEX ON portal_challenges(expires_at);

CREATE TABLE portal_auth_events (
    user_id bigint REFERENCES portal_users ON DELETE SET NULL,
    happened_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    event text NOT NULL,
    browser text
);
CREATE INDEX ON portal_auth_events(user_id, happened_at DESC);

CREATE TABLE portal_ip_limits (
    peer text PRIMARY KEY,
    started timestamptz NOT NULL DEFAULT now(),
    attempts integer NOT NULL DEFAULT 1
);
CREATE INDEX ON portal_ip_limits(started);
