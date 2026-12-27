-- What an administrator lets a user pick for the model and the reasoning effort: JSON arrays of values
-- (or names) as the agents list them. NULL or empty: no limit.
ALTER TABLE users
  ADD COLUMN allowed_models  TEXT NULL,
  ADD COLUMN allowed_efforts TEXT NULL;
