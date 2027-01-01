INSERT INTO ai_spend (kind, bucket, subject, micros)
SELECT 'meta_total', 0, '', COALESCE(SUM((usage->>'cost_microusd')::bigint), 0)::bigint
FROM ai_provider_calls
WHERE usage->>'provider' = 'meta';
