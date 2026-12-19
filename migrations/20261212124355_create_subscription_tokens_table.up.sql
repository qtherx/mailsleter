-- Add status to subscriptions
ALTER TABLE subscriptions ADD COLUMN status TEXT NOT NULL DEFAULT 'confirmed';

-- Create subscription_tokens table
CREATE TABLE subscription_tokens(
    subscription_token TEXT NOT NULL,
    subscriber_id UUID NOT NULL REFERENCES subscriptions(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    PRIMARY KEY (subscription_token)
)
