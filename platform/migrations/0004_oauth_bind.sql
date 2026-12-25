-- A sign-in attempt can be a signed-in user binding another provider to their account, not signing in.
ALTER TABLE oauth_logins ADD COLUMN bind_user_id BIGINT UNSIGNED NULL;
