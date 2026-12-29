-- Private messages for a device that is not online: sealed on the sender's device with the receiver's public key,
-- kept here as bytes the platform cannot read, handed over when the device is next online, then deleted.
CREATE TABLE dm_mailbox (
  id          BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  to_device   CHAR(36) NOT NULL,
  from_device CHAR(36) NOT NULL,
  from_user   BIGINT UNSIGNED NOT NULL,
  dedup       VARCHAR(100) NOT NULL,
  size        INT UNSIGNED NOT NULL,
  data        LONGBLOB NOT NULL,
  created_at  BIGINT UNSIGNED NOT NULL,
  UNIQUE KEY uq_dm_mailbox (to_device, from_device, dedup),
  KEY idx_dm_mailbox_to (to_device, id),
  KEY idx_dm_mailbox_created (created_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
