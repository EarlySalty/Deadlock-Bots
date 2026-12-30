SET LOCAL lock_timeout TO '5s';

ALTER TABLE public.llm_usage
    ADD COLUMN IF NOT EXISTS guild_id bigint,
    ADD COLUMN IF NOT EXISTS origin text,
    ADD COLUMN IF NOT EXISTS cache_read_tokens bigint,
    ADD COLUMN IF NOT EXISTS cache_write_tokens bigint,
    ADD COLUMN IF NOT EXISTS question_id text;

ALTER TABLE public.llm_usage
    DROP CONSTRAINT IF EXISTS llm_usage_guild_id_check,
    ADD CONSTRAINT llm_usage_guild_id_check CHECK (guild_id > 0),
    DROP CONSTRAINT IF EXISTS llm_usage_origin_check,
    ADD CONSTRAINT llm_usage_origin_check CHECK (origin IN ('member', 'system', 'probe'));

CREATE INDEX IF NOT EXISTS llm_usage_guild_finished_idx
    ON public.llm_usage (guild_id, finished_at);

CREATE TABLE IF NOT EXISTS core.ai_price_table (
    provider text NOT NULL CHECK (provider <> ''),
    model text NOT NULL CHECK (model <> ''),
    valid_from timestamptz NOT NULL,
    input_micro_usd_per_mtok bigint NOT NULL CHECK (input_micro_usd_per_mtok >= 0),
    output_micro_usd_per_mtok bigint NOT NULL CHECK (output_micro_usd_per_mtok >= 0),
    cache_read_micro_usd_per_mtok bigint NOT NULL CHECK (cache_read_micro_usd_per_mtok >= 0),
    cache_write_micro_usd_per_mtok bigint NOT NULL CHECK (cache_write_micro_usd_per_mtok >= 0),
    updated_by bigint CHECK (updated_by > 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (provider, model, valid_from)
);

CREATE TABLE IF NOT EXISTS core.foreign_brain_budget (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    monthly_limit_minor bigint CHECK (monthly_limit_minor >= 0),
    currency text NOT NULL DEFAULT 'USD' CHECK (currency = 'USD'),
    anomaly_factor double precision NOT NULL DEFAULT 3 CHECK (anomaly_factor > 0),
    anomaly_min_minor bigint NOT NULL DEFAULT 100 CHECK (anomaly_min_minor >= 0),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_by bigint CHECK (updated_by > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);

INSERT INTO core.foreign_brain_budget (singleton) VALUES (true) ON CONFLICT (singleton) DO NOTHING;

CREATE TABLE IF NOT EXISTS bot.brain_dm_origin (
    user_id bigint NOT NULL CHECK (user_id > 0),
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    last_used_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, guild_id)
);

CREATE OR REPLACE VIEW core.foreign_ai_usage AS
WITH calls AS (
    SELECT u.guild_id,
           u.origin,
           u.purpose AS slot,
           COALESCE(u.finished_at, u.ts::timestamptz) AT TIME ZONE 'Europe/Berlin' AS at_berlin,
           u.tokens_in,
           u.tokens_out,
           u.cache_read_tokens,
           u.cache_write_tokens,
           CASE WHEN u.tokens_in IS NOT NULL AND u.tokens_out IS NOT NULL THEN
               (GREATEST(u.tokens_in - COALESCE(u.cache_read_tokens, 0)
                                     - COALESCE(u.cache_write_tokens, 0), 0)::numeric
                    * p.input_micro_usd_per_mtok
                + u.tokens_out::numeric * p.output_micro_usd_per_mtok
                + COALESCE(u.cache_read_tokens, 0)::numeric * p.cache_read_micro_usd_per_mtok
                + COALESCE(u.cache_write_tokens, 0)::numeric * p.cache_write_micro_usd_per_mtok
               ) / 1000000
           END AS known_cost,
           (u.tokens_in IS NULL OR u.tokens_out IS NULL) AS without_tokens,
           p.provider IS NULL AS without_price,
           u.error_code
      FROM public.llm_usage u
      LEFT JOIN LATERAL (
            SELECT price.*
              FROM core.ai_price_table price
             WHERE price.provider = u.provider
               AND price.model = u.model
               AND price.valid_from <= COALESCE(u.finished_at, u.ts::timestamptz)
             ORDER BY price.valid_from DESC
             LIMIT 1
      ) p ON true
     WHERE u.purpose LIKE 'brain\_guild\_%'
        OR u.purpose LIKE 'moderation\_guild\_%'
        OR u.purpose LIKE 'bot\_guild\_%'
), filled AS (
    SELECT calls.*,
           CASE
               WHEN NOT without_tokens THEN known_cost
               WHEN error_code IN ('billing', 'rate_limited', 'busy', 'invalid_request') THEN 0
               WHEN without_price THEN NULL
               ELSE COALESCE(
                   avg(known_cost) OVER (PARTITION BY slot, date_trunc('month', at_berlin)), 0)
           END AS cost
      FROM calls
)
SELECT guild_id,
       at_berlin::date AS day,
       date_trunc('month', at_berlin)::date AS month,
       CASE
           WHEN slot LIKE 'brain\_guild\_%' THEN 'brain'
           WHEN slot LIKE 'moderation\_guild\_%' THEN 'moderation'
           ELSE 'other'
       END AS slot_group,
       slot,
       origin,
       count(*) AS calls,
       count(*) FILTER (WHERE without_tokens) AS calls_without_tokens,
       count(*) FILTER (WHERE without_price) AS calls_without_price,
       COALESCE(sum(tokens_in), 0)::bigint AS tokens_in,
       COALESCE(sum(tokens_out), 0)::bigint AS tokens_out,
       COALESCE(sum(cache_read_tokens), 0)::bigint AS cache_read_tokens,
       COALESCE(sum(cache_write_tokens), 0)::bigint AS cache_write_tokens,
       CASE
           WHEN count(*) FILTER (WHERE cost IS NULL) > 0 THEN NULL
           ELSE round(sum(cost))::bigint
       END AS cost_micro_usd
  FROM filled
 GROUP BY guild_id, at_berlin::date, date_trunc('month', at_berlin)::date, slot, origin;

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('core', 'ai_price_table', 'updated_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Operator who entered a price; cleared on erasure'),
    ('core', 'foreign_brain_budget', 'updated_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Operator who changed the budget; cleared on erasure'),
    ('bot', 'brain_dm_origin', 'user_id', 'user_id', 'expire_with_domain',
     'delete_row_on_user_delete', 'dl-bot', 'From which server a member last used the Brain in private messages; deleted on erasure')
ON CONFLICT DO NOTHING;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            core.ai_price_table,
            core.foreign_brain_budget,
            bot.brain_dm_origin
        TO deadlock;
        GRANT SELECT ON core.foreign_ai_usage TO deadlock;
    END IF;
END
$roles$;
