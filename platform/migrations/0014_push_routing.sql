ALTER TABLE mobile_push ADD installation BINARY(32) NULL UNIQUE;
CREATE TABLE team_requests (
 user_id BIGINT UNSIGNED NOT NULL,
 request_id BINARY(16) NOT NULL,
 payload_hash BINARY(32) NOT NULL,
 created_at DATETIME NOT NULL,
 PRIMARY KEY(user_id,request_id),
 INDEX(created_at),
 FOREIGN KEY(user_id) REFERENCES users(id) ON DELETE CASCADE
);
