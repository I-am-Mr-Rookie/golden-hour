CREATE TABLE rule_cards (
    scope text NOT NULL,
    cache_version smallint NOT NULL CHECK (cache_version > 0),
    source_hash bytea NOT NULL CHECK (octet_length(source_hash) = 32),
    issuer text NOT NULL,
    document_id text NOT NULL,
    card jsonb NOT NULL,
    cached_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (scope, source_hash)
);

CREATE INDEX rule_cards_by_issuer ON rule_cards (scope, issuer, document_id, cached_at DESC);

CREATE TABLE rule_rejections (
    run_id bigint NOT NULL REFERENCES city_runs(id),
    bank text NOT NULL,
    basis text NOT NULL,
    attempt_key text NOT NULL,
    reason text NOT NULL CHECK (reason IN (
        'BASIS_INVALID', 'EVIDENCE_MISSING', 'POLICE_REPORT_REQUIRED',
        'OVER_LIMIT', 'WRONG_CHANNEL', 'DUPLICATE_REQUEST'
    )),
    PRIMARY KEY (run_id, bank, basis, attempt_key, reason)
);
