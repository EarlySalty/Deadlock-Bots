-- Isolated additive migration; NOT registered in the production migration runner.
BEGIN;
CREATE TABLE brain_knowledge.projection_generation (
 singleton boolean PRIMARY KEY CHECK(singleton),
 generation bigint NOT NULL CHECK(generation >= 0)
);
INSERT INTO brain_knowledge.projection_generation VALUES(true,0);
CREATE TABLE brain_knowledge.tombstones (
 resource_id text PRIMARY KEY,
 release_id text NOT NULL,
 revision bigint NOT NULL,
 content_sha256 text NOT NULL CHECK(content_sha256 ~ '^[0-9a-f]{64}$'),
 policy_revision text NOT NULL CHECK(policy_revision ~ '^[0-9a-f]{64}$'),
 request_id text NOT NULL UNIQUE,
 generation bigint NOT NULL UNIQUE CHECK(generation > 0),
 FOREIGN KEY(release_id,resource_id,revision) REFERENCES brain_knowledge.registry(release_id,resource_id,revision)
);
-- Durable invalidation sequence: no document bytes, no external dispatch.
-- Consumers must not serve an older generation. External caches, embeddings
-- and graphs remain disabled until they implement this contract and recovery.
CREATE TABLE brain_knowledge.invalidations (
 generation bigint PRIMARY KEY CHECK(generation > 0),
 release_id text NOT NULL REFERENCES brain_knowledge.releases,
 resource_id text,
 kind text NOT NULL CHECK(kind IN ('activation','withdrawal')),
 CHECK((kind='withdrawal')=(resource_id IS NOT NULL))
);
REVOKE ALL ON brain_knowledge.projection_generation, brain_knowledge.tombstones, brain_knowledge.invalidations FROM PUBLIC;
COMMIT;
