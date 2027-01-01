CREATE TABLE city_event_quarantine (
    run_id bigint NOT NULL,
    n bigint NOT NULL,
    bank text CHECK (bank IN ('BCB','DOEL','NEON','OHB','SKY')),
    raw_payload bytea NOT NULL,
    PRIMARY KEY (run_id, n),
    FOREIGN KEY (run_id, n) REFERENCES city_events (run_id, n)
);

CREATE FUNCTION city_money_blocked(bigint, text) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT NOT EXISTS (SELECT 1 FROM city_runs WHERE id=$1)
        OR EXISTS (
            SELECT 1 FROM city_runs r JOIN city_events e ON e.run_id=r.id AND e.n>r.replay_cursor
            WHERE r.id=$1
        )
        OR EXISTS (
            SELECT 1 FROM city_event_quarantine q
            WHERE q.run_id=$1 AND ($2 IS NULL OR q.bank IS NULL OR q.bank=$2)
        )
        OR EXISTS (
            SELECT 1 FROM engine_failures f JOIN city_events e USING (run_id,n)
            WHERE f.run_id=$1 AND ($2 IS NULL OR f.kind<>'RULE_CHANGE'
                OR NOT COALESCE(e.payload->>'bank' IN ('BCB','DOEL','NEON','OHB','SKY'), false)
                OR e.payload->>'bank'=$2)
        );
$$;
