CREATE TABLE engine_cases (
    id text PRIMARY KEY,
    run_id bigint NOT NULL REFERENCES city_runs(id),
    city_case text NOT NULL,
    root_ref text,
    receiver text,
    dirty boolean NOT NULL DEFAULT true,
    closed boolean NOT NULL DEFAULT false,
    state jsonb NOT NULL,
    UNIQUE (run_id, city_case),
    UNIQUE (run_id, root_ref)
);

CREATE INDEX engine_cases_run ON engine_cases (run_id, id);

CREATE TABLE engine_callers (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    message_id text NOT NULL,
    case_id text NOT NULL REFERENCES engine_cases(id),
    PRIMARY KEY (run_id, message_id)
);

CREATE TABLE engine_actions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    case_id text NOT NULL REFERENCES engine_cases(id),
    purpose text NOT NULL,
    bank text NOT NULL,
    request jsonb NOT NULL,
    state text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued','pending','done')),
    city_action text,
    retry_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    ready_city text,
    summary jsonb NOT NULL DEFAULT '{}',
    UNIQUE (case_id, purpose)
);

CREATE INDEX engine_actions_case_state ON engine_actions (case_id, state, retry_at);

CREATE TABLE engine_replies (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    n bigint NOT NULL,
    reply text NOT NULL,
    cost_microusd bigint NOT NULL,
    delivery_uncertain boolean NOT NULL DEFAULT false,
    PRIMARY KEY (run_id, n)
);

CREATE TABLE engine_rule_usage (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    n bigint NOT NULL,
    usage jsonb NOT NULL,
    PRIMARY KEY (run_id, n)
);

CREATE TABLE engine_failures (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    n bigint NOT NULL,
    kind text NOT NULL,
    PRIMARY KEY (run_id, n)
);

CREATE TABLE engine_closures (
    case_id text PRIMARY KEY REFERENCES engine_cases(id),
    request jsonb NOT NULL
);
