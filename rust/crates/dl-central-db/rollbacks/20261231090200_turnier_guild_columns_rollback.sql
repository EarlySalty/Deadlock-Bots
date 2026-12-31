BEGIN;

SET LOCAL lock_timeout TO '5s';

DO $$
BEGIN
    RAISE NOTICE 'nothing to undo: the columns stay, older binaries do not name them';
END
$$;

COMMIT;
