CREATE TABLE engine_judgments (
    case_id text NOT NULL REFERENCES engine_cases(id),
    evidence_key text NOT NULL,
    bank text NOT NULL,
    requested_at text NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    result jsonb,
    PRIMARY KEY (case_id, evidence_key)
);
