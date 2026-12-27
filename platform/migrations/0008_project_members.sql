CREATE TABLE team_project_members (
 project_id BIGINT UNSIGNED NOT NULL,
 user_id BIGINT UNSIGNED NOT NULL,
 PRIMARY KEY(project_id,user_id),
 FOREIGN KEY(project_id) REFERENCES team_projects(id) ON DELETE CASCADE,
 FOREIGN KEY(user_id) REFERENCES users(id)
) ENGINE=InnoDB;

INSERT INTO team_project_members(project_id,user_id)
SELECT p.id,t.owner_id FROM team_projects p JOIN teams t ON t.id=p.team_id;
