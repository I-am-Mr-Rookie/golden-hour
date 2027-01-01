CREATE TABLE city_runs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    city_url text NOT NULL,
    city_instance text NOT NULL,
    external_run_id text NOT NULL,
    replay_cursor bigint NOT NULL DEFAULT 0 CHECK (replay_cursor >= 0),
    ended_at timestamptz,
    UNIQUE (city_url, city_instance, external_run_id)
);

CREATE TABLE city_events (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    n bigint NOT NULL CHECK (n > 0),
    kind text NOT NULL,
    payload jsonb NOT NULL,
    received_at timestamptz NOT NULL DEFAULT now(),
    processed_at timestamptz,
    PRIMARY KEY (run_id, n)
);

CREATE INDEX city_events_pending ON city_events (run_id, n) WHERE processed_at IS NULL;
