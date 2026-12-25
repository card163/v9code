-- Codes sent by SMS for signing in with a phone number. Only a hash of the code is kept.
CREATE TABLE phone_codes (
  id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  phone      VARCHAR(20) NOT NULL,
  code_hash  BINARY(32) NOT NULL,
  created_at DATETIME(3) NOT NULL,
  expires_at DATETIME(3) NOT NULL,
  attempts   TINYINT UNSIGNED NOT NULL DEFAULT 0,
  used       TINYINT(1) NOT NULL DEFAULT 0,
  PRIMARY KEY (id),
  KEY idx_phone_codes (phone, created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
