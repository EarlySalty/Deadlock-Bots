BEGIN;

SET LOCAL lock_timeout TO '5s';

DO $$
BEGIN
    RAISE NOTICE 'nothing to undo: the column stays, older binaries do not name it';
END
$$;

COMMIT;
