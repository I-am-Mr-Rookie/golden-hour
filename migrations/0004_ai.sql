CREATE TABLE ai_spend (
    kind TEXT NOT NULL,
    bucket BIGINT NOT NULL,
    subject TEXT NOT NULL,
    micros BIGINT NOT NULL CHECK (micros >= 0),
    PRIMARY KEY (kind, bucket, subject)
);
