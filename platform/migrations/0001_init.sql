-- All timestamps are UTC (the server never uses NOW(), so the MySQL time zone does not matter).

CREATE TABLE users (
  id             BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  email          VARCHAR(255) NULL,
  email_verified TINYINT(1) NOT NULL DEFAULT 0,
  password_hash  VARCHAR(255) NULL,
  display_name   VARCHAR(100) NOT NULL,
  avatar_url     VARCHAR(512) NULL,
  created_at     DATETIME(3) NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY uq_users_email (email)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE oauth_identities (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  user_id      BIGINT UNSIGNED NOT NULL,
  provider     VARCHAR(16) NOT NULL,
  provider_uid VARCHAR(128) NOT NULL,
  email        VARCHAR(255) NULL,
  created_at   DATETIME(3) NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY uq_identity (provider, provider_uid),
  KEY idx_identity_user (user_id),
  CONSTRAINT fk_identity_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE devices (
  id           CHAR(36) NOT NULL,
  user_id      BIGINT UNSIGNED NOT NULL,
  client_key   VARCHAR(64) NOT NULL,
  name         VARCHAR(100) NOT NULL,
  platform     VARCHAR(32) NOT NULL DEFAULT '',
  app_version  VARCHAR(32) NOT NULL DEFAULT '',
  kind         VARCHAR(16) NOT NULL DEFAULT 'client',
  allow_remote TINYINT(1) NOT NULL DEFAULT 1,
  created_at   DATETIME(3) NOT NULL,
  last_seen_at DATETIME(3) NOT NULL,
  last_ip      VARCHAR(45) NULL,
  PRIMARY KEY (id),
  UNIQUE KEY uq_device_key (user_id, client_key),
  CONSTRAINT fk_device_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE sessions (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  token_hash   BINARY(32) NOT NULL,
  user_id      BIGINT UNSIGNED NOT NULL,
  device_id    CHAR(36) NULL,
  created_at   DATETIME(3) NOT NULL,
  expires_at   DATETIME(3) NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY uq_session_token (token_hash),
  KEY idx_session_user (user_id),
  KEY idx_session_device (device_id),
  KEY idx_session_expires (expires_at),
  CONSTRAINT fk_session_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE,
  CONSTRAINT fk_session_device FOREIGN KEY (device_id) REFERENCES devices (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- One row per browser sign-in with GitHub / Google. The client polls it with `login_id`.
-- status: pending -> working (callback running) -> done | error
CREATE TABLE oauth_logins (
  id            BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  state_hash    BINARY(32) NOT NULL,
  login_hash    BINARY(32) NOT NULL,
  provider      VARCHAR(16) NOT NULL,
  code_verifier VARCHAR(128) NOT NULL,
  web           TINYINT(1) NOT NULL DEFAULT 0,
  status        VARCHAR(16) NOT NULL DEFAULT 'pending',
  user_id       BIGINT UNSIGNED NULL,
  error         VARCHAR(255) NULL,
  created_at    DATETIME(3) NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY uq_oauth_state (state_hash),
  UNIQUE KEY uq_oauth_login (login_hash),
  KEY idx_oauth_created (created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- Relay history. No foreign keys on the devices so the record outlives an unbound device.
CREATE TABLE tunnels (
  id           CHAR(36) NOT NULL,
  user_id      BIGINT UNSIGNED NOT NULL,
  from_device  CHAR(36) NOT NULL,
  to_device    CHAR(36) NOT NULL,
  purpose      VARCHAR(32) NOT NULL DEFAULT '',
  created_at   DATETIME(3) NOT NULL,
  connected_at DATETIME(3) NULL,
  ended_at     DATETIME(3) NULL,
  bytes_ab     BIGINT UNSIGNED NOT NULL DEFAULT 0,
  bytes_ba     BIGINT UNSIGNED NOT NULL DEFAULT 0,
  end_reason   VARCHAR(64) NULL,
  PRIMARY KEY (id),
  KEY idx_tunnel_user (user_id, created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
