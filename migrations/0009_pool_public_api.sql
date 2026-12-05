-- Whether a pool is offered through the open, account-free API. Off until someone who can edit
-- the pool turns it on, and only honoured while the pool is in the public tier.
ALTER TABLE question_pools
    ADD COLUMN IF NOT EXISTS api_public BOOLEAN NOT NULL DEFAULT FALSE;
