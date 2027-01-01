CREATE TABLE city_writes (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    intent text NOT NULL,
    key uuid NOT NULL DEFAULT gen_random_uuid(),
    target text NOT NULL,
    digest bytea NOT NULL,
    state text NOT NULL DEFAULT 'ready' CHECK (state IN ('ready', 'sending', 'uncertain', 'finished')),
    attempts integer NOT NULL DEFAULT 0,
    retry_at timestamptz NOT NULL DEFAULT now(),
    receipt jsonb,
    PRIMARY KEY (run_id, intent)
);

CREATE TABLE city_rate_limits (
    scope text PRIMARY KEY,
    recent timestamptz[] NOT NULL DEFAULT '{}'
);
