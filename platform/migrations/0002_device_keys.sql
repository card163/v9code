-- The device's long-term public key (X25519, 32 bytes, base64url without padding = 43 characters).
-- The private key never leaves the device. The platform is the directory the devices look each
-- other's key up in, so they can set up an end-to-end encrypted session through it.
ALTER TABLE devices ADD COLUMN public_key CHAR(43) NULL;
