BEGIN;

SET LOCAL lock_timeout TO '5s';

DO $$
BEGIN
    RAISE NOTICE 'nothing to undo: columns, checks, index and view stay';
END
$$;

COMMIT;
