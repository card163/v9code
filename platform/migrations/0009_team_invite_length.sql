-- Keep already issued 15-character codes and rotate legacy codes.
UPDATE teams
SET invite = LEFT(LOWER(HEX(RANDOM_BYTES(8))), 15)
WHERE CHAR_LENGTH(invite) <> 15;

ALTER TABLE teams MODIFY COLUMN invite CHAR(15) NOT NULL;
