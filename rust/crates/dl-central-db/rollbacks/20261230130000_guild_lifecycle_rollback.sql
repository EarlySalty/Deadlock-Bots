BEGIN;

SET LOCAL lock_timeout TO '5s';

DO $$
BEGIN
    RAISE NOTICE 'nothing to undo: new tables and the home server guard stay';
END
$$;

COMMIT;
