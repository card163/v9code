-- Which platform connections each user may use. A user with no rows has none.
-- (users.allowed_models from 0016 is no longer used: models are not limited.)
CREATE TABLE user_presets (
  user_id   BIGINT UNSIGNED NOT NULL,
  preset_id BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (user_id, preset_id),
  KEY idx_user_presets_preset (preset_id),
  CONSTRAINT fk_user_presets_user   FOREIGN KEY (user_id)   REFERENCES users (id) ON DELETE CASCADE,
  CONSTRAINT fk_user_presets_preset FOREIGN KEY (preset_id) REFERENCES preset_connections (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
