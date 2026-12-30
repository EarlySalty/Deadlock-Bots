BEGIN;

SET LOCAL lock_timeout TO '5s';

DO $$
BEGIN
    RAISE NOTICE 'nothing to undo: only new tables, they stay';
END
$$;

COMMIT;
