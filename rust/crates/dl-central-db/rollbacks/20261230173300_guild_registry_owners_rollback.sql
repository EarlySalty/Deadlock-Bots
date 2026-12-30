BEGIN;

SET LOCAL lock_timeout TO '5s';

DO $$
BEGIN
    RAISE NOTICE 'nothing to undo: the registry only describes tables, older binaries do not read it';
END
$$;

COMMIT;
