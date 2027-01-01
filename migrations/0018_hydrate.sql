CREATE TABLE hydration_activation (
    singleton boolean PRIMARY KEY CHECK (singleton),
    city_url text NOT NULL,
    city_instance text NOT NULL,
    digest text NOT NULL CHECK (length(digest) = 64),
    catalog_digest text CHECK (length(catalog_digest) = 64),
    ready boolean NOT NULL DEFAULT false
);

CREATE TABLE hydration_attempts (
    source_hash text PRIMARY KEY,
    extraction jsonb,
    cost_microusd bigint CHECK (cost_microusd >= 0),
    CHECK ((extraction IS NULL) = (cost_microusd IS NULL))
);
