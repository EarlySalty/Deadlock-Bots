SET LOCAL lock_timeout TO '5s';
ALTER TABLE turnier."player_points"
    ALTER COLUMN "total_points" TYPE NUMERIC(12, 1);
