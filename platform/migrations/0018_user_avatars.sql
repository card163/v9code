-- The picture the account came with (from GitHub or Google at the first sign-in), kept so that it can be
-- put back after the user picks another. Pictures themselves are files in object storage (COS).
ALTER TABLE users ADD COLUMN avatar_original VARCHAR(512) NULL;
