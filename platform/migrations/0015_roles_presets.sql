-- Roles: `user` (default) and `admin`. A disabled account cannot sign in and its sessions are removed.
ALTER TABLE users
  ADD COLUMN role     VARCHAR(16) NOT NULL DEFAULT 'user',
  ADD COLUMN disabled TINYINT(1)  NOT NULL DEFAULT 0;

-- Agent connections the platform provides. A user adds them in the client from a list; the client
-- never shows their address or token and cannot edit them.
CREATE TABLE preset_connections (
  id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  name       VARCHAR(100) NOT NULL,
  address    VARCHAR(255) NOT NULL,
  token      VARCHAR(255) NOT NULL,
  agent      VARCHAR(100) NOT NULL DEFAULT '',
  enabled    TINYINT(1)   NOT NULL DEFAULT 1,
  created_at DATETIME(3)  NOT NULL,
  PRIMARY KEY (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
