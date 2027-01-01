CREATE TABLE engine_rule_reads (
    run_id bigint NOT NULL,
    n bigint NOT NULL,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','reading','ready','failed')),
    reason text,
    attempts jsonb NOT NULL DEFAULT '[]',
    reported_at timestamptz,
    PRIMARY KEY (run_id,n),
    FOREIGN KEY (run_id,n) REFERENCES city_events(run_id,n)
);

CREATE INDEX engine_rule_reads_pending ON engine_rule_reads(run_id,n)
    WHERE status IN ('pending','reading');
