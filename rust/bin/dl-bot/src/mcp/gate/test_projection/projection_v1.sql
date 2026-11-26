-- Isolated projection migration. Not registered with the production runner.
-- Owner only; deliberately no service grants. Do not run against production.
BEGIN;
CREATE SCHEMA brain_knowledge;
REVOKE ALL ON SCHEMA brain_knowledge FROM PUBLIC;
CREATE TABLE brain_knowledge.releases (
  release_id text PRIMARY KEY,
  commit_id text NOT NULL CHECK (commit_id ~ '^[0-9a-f]{40}$'),
  policy_revision text NOT NULL CHECK (policy_revision ~ '^[0-9a-f]{64}$'),
  manifest_json jsonb NOT NULL
);
CREATE TABLE brain_knowledge.registry (
  release_id text NOT NULL REFERENCES brain_knowledge.releases,
  resource_id text NOT NULL,
  revision bigint NOT NULL CHECK (revision > 0),
  classification text NOT NULL CHECK (classification IN ('public','internal','confidential')),
  public_id text,
  CHECK ((classification = 'public') = (public_id IS NOT NULL)),
  PRIMARY KEY(release_id,resource_id),
  UNIQUE(resource_id,revision),
  UNIQUE(release_id,public_id),
  UNIQUE(release_id,resource_id,revision)
);
CREATE TABLE brain_knowledge.public_documents (
  release_id text NOT NULL,
  public_id text NOT NULL,
  content_sha256 text NOT NULL CHECK (content_sha256 ~ '^[0-9a-f]{64}$'),
  body text NOT NULL CHECK (length(body)>0),
  search_vector tsvector GENERATED ALWAYS AS (to_tsvector('simple'::regconfig,body)) STORED,
  PRIMARY KEY(release_id,public_id),
  FOREIGN KEY(release_id,public_id) REFERENCES brain_knowledge.registry(release_id,public_id)
);
CREATE TABLE brain_knowledge.protected_documents (
  release_id text NOT NULL,
  resource_id text NOT NULL,
  revision bigint NOT NULL,
  record_json jsonb NOT NULL CHECK (record_json->>'visibility' IN ('internal','private')),
  search_vector tsvector GENERATED ALWAYS AS (to_tsvector('simple'::regconfig,record_json->>'content')) STORED,
  PRIMARY KEY(release_id,resource_id),
  FOREIGN KEY(release_id,resource_id,revision) REFERENCES brain_knowledge.registry(release_id,resource_id,revision)
);
CREATE INDEX public_knowledge_search ON brain_knowledge.public_documents USING gin(search_vector);
CREATE INDEX protected_knowledge_search ON brain_knowledge.protected_documents USING gin(search_vector);
CREATE TABLE brain_knowledge.active_release (
  singleton boolean PRIMARY KEY CHECK(singleton),
  release_id text NOT NULL REFERENCES brain_knowledge.releases
);
REVOKE ALL ON ALL TABLES IN SCHEMA brain_knowledge FROM PUBLIC;
COMMIT;
