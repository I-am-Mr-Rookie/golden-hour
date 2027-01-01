SELECT
    EXISTS (SELECT 1 FROM engine_actions
            WHERE city_action IS NOT NULL AND request->>'type' = 'REQUEST_FREEZE'
              AND request->>'account_id' = 'BC-target' AND request->'temporary' = 'true'::jsonb),
    EXISTS (SELECT 1 FROM engine_actions
            WHERE city_action IS NOT NULL AND (
                (request->>'type' = 'CONFIRM_FREEZE' AND request->>'freeze_id' = 'sandbox-hold') OR
                (request->>'type' = 'REQUEST_FREEZE' AND request->>'account_id' = 'BC-target'
                 AND request->'temporary' = 'false'::jsonb)))
