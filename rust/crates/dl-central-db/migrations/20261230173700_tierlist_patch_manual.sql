SET LOCAL lock_timeout TO '5s';

ALTER TABLE tierlist.tierlist_snapshots
    ADD COLUMN IF NOT EXISTS patch_manual boolean NOT NULL DEFAULT false;
