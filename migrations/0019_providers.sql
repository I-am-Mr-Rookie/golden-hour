CREATE TABLE ai_provider_calls (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    outcome text NOT NULL,
    usage jsonb NOT NULL
);
