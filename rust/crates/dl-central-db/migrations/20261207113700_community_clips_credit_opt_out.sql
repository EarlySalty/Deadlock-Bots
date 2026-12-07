SET LOCAL lock_timeout = '5s';
ALTER TABLE community_clips.guild_clips ADD CONSTRAINT guild_clips_credit_opt_out_anonymous
 CHECK (NOT (credit_snapshot ? 'opt_out') OR credit_snapshot = '{"opt_out":true}'::jsonb);
ALTER TABLE community_clips.publication_items ADD CONSTRAINT publication_items_credit_opt_out_anonymous
 CHECK (NOT (credit_snapshot ? 'opt_out') OR credit_snapshot = '{"opt_out":true}'::jsonb);
ALTER TABLE community_clips.submission_intents ADD CONSTRAINT submission_intents_credit_opt_out_anonymous
 CHECK (input IS NULL OR NOT (input->'credit' ? 'opt_out') OR input->'credit' = '{"opt_out":true}'::jsonb);
ALTER TABLE community_clips.pending_submissions ADD CONSTRAINT pending_submissions_no_credit_opt_out
 CHECK (NOT (input->'credit' ? 'opt_out'));
