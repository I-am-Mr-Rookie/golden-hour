\set ON_ERROR_STOP on
CREATE TEMP TABLE engine_actions (city_action text, request jsonb);
INSERT INTO engine_actions VALUES
    (NULL, '{"type":"REQUEST_FREEZE","account_id":"BC-target","temporary":false}'),
    ('unrelated', '{"type":"REQUEST_FREEZE","account_id":"other","temporary":false}'),
    ('temp', '{"type":"REQUEST_FREEZE","account_id":"BC-target","temporary":true}');
CREATE TEMP VIEW hold_classification(temp, perm) AS
\ir hold_classification.sql
;
DO $$ BEGIN
    IF (SELECT row(temp, perm) FROM hold_classification AS t(temp, perm)) <> row(true, false) THEN
        RAISE EXCEPTION 'wrong classification for queued permanent and dispatched temporary';
    END IF;
END $$;
INSERT INTO engine_actions VALUES ('perm', '{"type":"REQUEST_FREEZE","account_id":"BC-target","temporary":false}');
DO $$ BEGIN
    IF (SELECT row(temp, perm) FROM hold_classification AS t(temp, perm)) <> row(true, true) THEN
        RAISE EXCEPTION 'dispatched direct permanent hold not found';
    END IF;
END $$;
DELETE FROM engine_actions WHERE city_action = 'perm';
INSERT INTO engine_actions VALUES ('confirm', '{"type":"CONFIRM_FREEZE","freeze_id":"sandbox-hold"}');
DO $$ BEGIN
    IF (SELECT row(temp, perm) FROM hold_classification AS t(temp, perm)) <> row(true, true) THEN
        RAISE EXCEPTION 'dispatched confirmation not found';
    END IF;
END $$;
