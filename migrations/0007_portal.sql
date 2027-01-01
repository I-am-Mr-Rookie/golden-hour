CREATE TABLE portal_users (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    email text NOT NULL UNIQUE CHECK (email = lower(email)),
    password_hash text NOT NULL,
    role text NOT NULL,
    bank text,
    status text NOT NULL,
    seeded boolean NOT NULL DEFAULT false,
    login_attempts integer NOT NULL DEFAULT 0,
    login_window timestamptz NOT NULL DEFAULT now(),
    CHECK ((role = 'admin' AND bank IS NULL AND status = 'approved') OR
        (role = 'bank' AND bank IS NOT NULL AND bank IN ('BCB','DOEL','NEON','OHB','SKY')
         AND status IN ('pending','approved','suspended')))
);

CREATE UNIQUE INDEX portal_one_approved_bank ON portal_users (bank) WHERE status = 'approved';

CREATE TABLE portal_sessions (
    token_hash bytea PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES portal_users(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);
CREATE INDEX portal_sessions_user ON portal_sessions (user_id);
CREATE INDEX portal_sessions_expiry ON portal_sessions (expires_at);

CREATE TABLE case_records (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    id text PRIMARY KEY,
    record jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX portal_case_banks ON case_records USING gin ((record->'banks'));

CREATE TABLE notices (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    bank text NOT NULL CHECK (bank IN ('BCB','DOEL','NEON','OHB','SKY')),
    title text NOT NULL,
    body text NOT NULL
);
CREATE INDEX portal_notices_bank ON notices (bank, id);

CREATE TABLE corrections (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    case_id text NOT NULL REFERENCES case_records(id),
    bank text NOT NULL CHECK (bank IN ('BCB','DOEL','NEON','OHB','SKY')),
    reason text NOT NULL
);
CREATE INDEX portal_corrections_case ON corrections (case_id, id);

CREATE TABLE portal_documents (
    id text PRIMARY KEY,
    issuer text NOT NULL CHECK (issuer IN ('CITY','BCB','DOEL','NEON','OHB','SKY')),
    title text NOT NULL,
    body text
);
