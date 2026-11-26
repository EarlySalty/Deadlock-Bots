-- Bounded visible wait for a single, already bound upload session.
ALTER TABLE community_clips.publication_lease_history ADD COLUMN quota_attempt integer NOT NULL DEFAULT 0 CHECK(quota_attempt BETWEEN 0 AND 3);
ALTER TABLE community_clips.publication_lease_history ADD COLUMN quota_until timestamptz;
