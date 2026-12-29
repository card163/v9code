use crate::{
    auth::Auth,
    error::{ApiError, ApiResult},
    state::AppState,
};
use axum::{extract::State, Json};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Create {
        name: String,
        projects: Vec<(String, String)>,
    },
    Join {
        invite: String,
    },
    Review {
        team: u64,
        user: u64,
        accept: bool,
    },
    ProjectMember { project: u64, user: u64, add: bool },
    /// The creator changes the name, adds projects the team helps with (by the creator's own key and name for each),
    /// and takes projects out (with their issues and comments).
    Update {
        team: u64,
        name: Option<String>,
        #[serde(default)]
        add: Vec<(String, String)>,
        #[serde(default)]
        remove: Vec<u64>,
    },
    /// The creator deletes the team, with its projects, issues, comments and members.
    Delete { team: u64 },
    Publish {
        project: u64,
        kind: String,
        title: String,
        body: String,
        source: String,
        target: String,
    },
    LinkPr { post: u64, pr: u64, add: bool },
    Subscribe { post: u64, enabled: bool },
    Comment { post: u64, body: String },
    Todo {
        post: u64,
        done: bool,
    },
}

fn valid(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max
}

// Stable account identifiers disambiguate teammates with the same display name.
fn mentions(text: &str) -> std::collections::BTreeSet<u64> {
    text.split("@[").skip(1).filter_map(|part| part.split_once(']')?.0.parse().ok()).collect()
}

async fn approved_members(tx: &mut sqlx::Transaction<'_, sqlx::MySql>, team: u64) -> ApiResult<Vec<u64>> {
    Ok(sqlx::query_scalar("SELECT user_id FROM team_members WHERE team_id=? AND approved")
        .bind(team).fetch_all(&mut **tx).await?)
}

/// The name of a team the user created (locked for the change), or why not.
async fn owned_team(tx: &mut sqlx::Transaction<'_, sqlx::MySql>, team: u64, me: u64) -> ApiResult<String> {
    sqlx::query_scalar("SELECT name FROM teams WHERE id=? AND owner_id=? FOR UPDATE")
        .bind(team).bind(me).fetch_optional(&mut **tx).await?
        .ok_or_else(|| ApiError::forbidden("只有创建者可以修改或删除团队"))
}

/// Everyone in the team, those still waiting to be let in too.
async fn all_members(tx: &mut sqlx::Transaction<'_, sqlx::MySql>, team: u64) -> ApiResult<Vec<u64>> {
    Ok(sqlx::query_scalar("SELECT user_id FROM team_members WHERE team_id=?").bind(team).fetch_all(&mut **tx).await?)
}

/// Removes a project with what belongs to it (the issues and pull requests, their comments and to-dos; the links, the
/// subscriptions and the project's members go with them by the tables' own rules).
async fn drop_project(tx: &mut sqlx::Transaction<'_, sqlx::MySql>, project: u64) -> ApiResult<()> {
    for sql in [
        "DELETE c FROM team_comments c JOIN team_posts p ON p.id=c.post_id WHERE p.project_id=?",
        "DELETE t FROM team_todos t JOIN team_posts p ON p.id=t.post_id WHERE p.project_id=?",
        "DELETE FROM team_posts WHERE project_id=?",
        "DELETE FROM team_projects WHERE id=?",
    ] {
        sqlx::query(sql).bind(project).execute(&mut **tx).await?;
    }
    Ok(())
}

async fn issue_project(tx: &mut sqlx::Transaction<'_, sqlx::MySql>, post: u64, me: u64) -> ApiResult<u64> {
    sqlx::query_scalar(
        "SELECT i.project_id FROM team_posts i JOIN team_projects p ON p.id=i.project_id
         JOIN team_members m ON m.team_id=p.team_id WHERE i.id=? AND i.kind<>'PR' AND m.user_id=? AND m.approved"
    ).bind(post).bind(me).fetch_optional(&mut **tx).await?
        .ok_or_else(|| ApiError::forbidden("无权访问此 Issue"))
}

async fn insert_team(
    tx: &mut sqlx::Transaction<'_, sqlx::MySql>,
    owner: u64,
    name: &str,
    mut next_invite: impl FnMut() -> String,
) -> Result<u64, sqlx::Error> {
    // The unique index arbitrates concurrent inserts. The primary key is auto-generated.
    let mut retries = 4;
    loop {
        match sqlx::query("INSERT INTO teams(owner_id,name,invite) VALUES(?,?,?)")
            .bind(owner)
            .bind(name)
            .bind(next_invite())
            .execute(&mut **tx)
            .await
        {
            Ok(row) => return Ok(row.last_insert_id()),
            Err(e) if retries > 0 && crate::db::is_duplicate(&e) => retries -= 1,
            Err(e) => return Err(e),
        }
    }
}

pub async fn change(State(st): State<AppState>, Auth(ctx): Auth, Json(mut input): Json<Value>) -> ApiResult<Json<Value>> {
    let me = ctx.user_id;
    let mut tx = st.db.begin().await?;
    if let Some(id)=input.as_object_mut().and_then(|m|m.remove("request_id")){
        let id=uuid::Uuid::parse_str(id.as_str().unwrap_or_default()).map_err(|_|ApiError::bad("无效的请求标识"))?;
        let hash=crate::util::sha256(&input.to_string());
        let result=sqlx::query("INSERT INTO team_requests(user_id,request_id,payload_hash,created_at) VALUES(?,?,?,?)")
            .bind(me).bind(id.as_bytes().as_slice()).bind(&hash).bind(crate::util::now()).execute(&mut *tx).await;
        if let Err(e)=result{
            if !crate::db::is_duplicate(&e){return Err(e.into())}
            let previous:Vec<u8>=sqlx::query_scalar("SELECT payload_hash FROM team_requests WHERE user_id=? AND request_id=? FOR UPDATE").bind(me).bind(id.as_bytes().as_slice()).fetch_one(&mut *tx).await?;
            if previous!=hash{return Err(ApiError::conflict("request_conflict","同一请求标识不能用于不同操作"))}
            return Ok(Json(json!({"ok":true,"duplicate":true})))
        }
    }
    let cmd:Change=serde_json::from_value(input).map_err(|_|ApiError::bad("无效的团队操作"))?;
    let mut approved = false;
    let mut events = vec![(me, "sync", String::new())];
    let mut update = None;
    let mut comment_mentions = std::collections::BTreeSet::new();
    match cmd {
        Change::Create { name, projects } => {
            if !valid(&name, 80) || projects.len() > 100 {
                return Err(ApiError::bad("团队名称或项目数量无效"));
            }
            let id = insert_team(&mut tx, me, name.trim(), || {
                uuid::Uuid::new_v4().simple().to_string()[..15].to_owned()
            }).await?;
            sqlx::query("INSERT INTO team_members VALUES(?,?,TRUE)")
                .bind(id)
                .bind(me)
                .execute(&mut *tx)
                .await?;
            let mut keys = std::collections::HashSet::new();
            for (key, name) in projects {
                if !valid(&key, 128) || !valid(&name, 150) || !keys.insert(key.clone()) {
                    return Err(ApiError::bad("项目无效或重复"));
                }
                let project = sqlx::query("INSERT INTO team_projects(team_id,project_key,name) VALUES(?,?,?)")
                    .bind(id)
                    .bind(key)
                    .bind(name)
                    .execute(&mut *tx)
                    .await?.last_insert_id();
                sqlx::query("INSERT INTO team_project_members(project_id,user_id) VALUES(?,?)")
                    .bind(project).bind(me).execute(&mut *tx).await?;
            }
        }
        Change::Join { invite } => {
            let team: u64 = sqlx::query_scalar("SELECT id FROM teams WHERE invite=?")
                .bind(invite.trim())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| ApiError::bad("邀请码无效"))?;
            let (owner, name): (u64, String) = sqlx::query_as("SELECT owner_id,name FROM teams WHERE id=?")
                .bind(team).fetch_one(&mut *tx).await?;
            let applicant: String = sqlx::query_scalar("SELECT display_name FROM users WHERE id=?")
                .bind(me).fetch_one(&mut *tx).await?;
            events.push((owner, "join", format!("{applicant} 申请加入「{name}」")));
            sqlx::query("INSERT INTO team_members(team_id,user_id) VALUES(?,?)")
                .bind(team)
                .bind(me)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    if e.as_database_error().is_some_and(|d| d.is_unique_violation()) {
                        ApiError::conflict("joined", "已申请或已加入")
                    } else {
                        e.into()
                    }
                })?;
        }
        Change::Review { team, user, accept } => {
            let q = if accept {
                "UPDATE team_members m JOIN teams t ON t.id=m.team_id SET m.approved=TRUE WHERE t.id=? AND t.owner_id=? AND m.user_id=? AND m.approved=FALSE"
            } else {
                "DELETE m FROM team_members m JOIN teams t ON t.id=m.team_id WHERE t.id=? AND t.owner_id=? AND m.user_id=? AND m.approved=FALSE"
            };
            if sqlx::query(q).bind(team).bind(me).bind(user).execute(&mut *tx).await?.rows_affected() != 1 {
                return Err(ApiError::forbidden("无权审批或申请已处理"));
            }
            let name: String = sqlx::query_scalar("SELECT name FROM teams WHERE id=?").bind(team).fetch_one(&mut *tx).await?;
            let result = if accept { "已通过" } else { "未通过" };
            events.push((user, "review", format!("你加入「{name}」的申请{result}")));
            if accept {
                approved = true;
                for id in approved_members(&mut tx, team).await? {
                    if id != me && id != user {
                        events.push((id, "sync", String::new()));
                    }
                }
            }
        }
        Change::ProjectMember { project, user, add } => {
            let team: u64 = sqlx::query_scalar(
                "SELECT p.team_id FROM team_projects p JOIN teams t ON t.id=p.team_id
                 JOIN team_members m ON m.team_id=t.id
                 WHERE p.id=? AND t.owner_id=? AND m.user_id=? AND m.approved AND m.user_id<>t.owner_id"
            ).bind(project).bind(me).bind(user).fetch_optional(&mut *tx).await?
             .ok_or_else(|| ApiError::forbidden("无权修改项目成员或成员无效"))?;
            let query = if add {
                "INSERT INTO team_project_members(project_id,user_id) VALUES(?,?) ON DUPLICATE KEY UPDATE user_id=VALUES(user_id)"
            } else {
                "DELETE FROM team_project_members WHERE project_id=? AND user_id=?"
            };
            sqlx::query(query).bind(project).bind(user).execute(&mut *tx).await?;
            for id in approved_members(&mut tx, team).await? {
                events.push((id, "sync", String::new()));
            }
        }
        Change::Update { team, name, add, remove } => {
            let old = owned_team(&mut tx, team, me).await?;
            if add.len() > 100 || remove.len() > 100 {
                return Err(ApiError::bad("项目数量无效"));
            }
            if let Some(name) = name.as_deref().map(str::trim).filter(|n| *n != old) {
                if !valid(name, 80) {
                    return Err(ApiError::bad("团队名称无效"));
                }
                sqlx::query("UPDATE teams SET name=? WHERE id=?").bind(name).bind(team).execute(&mut *tx).await?;
            }
            for project in remove {
                sqlx::query_scalar::<_, u64>("SELECT id FROM team_projects WHERE id=? AND team_id=?")
                    .bind(project).bind(team).fetch_optional(&mut *tx).await?
                    .ok_or_else(|| ApiError::bad("项目不属于此团队"))?;
                drop_project(&mut tx, project).await?;
            }
            for (key, project_name) in add {
                if !valid(&key, 128) || !valid(&project_name, 150) {
                    return Err(ApiError::bad("项目无效"));
                }
                let project = sqlx::query("INSERT INTO team_projects(team_id,project_key,name) VALUES(?,?,?)")
                    .bind(team).bind(&key).bind(project_name.trim()).execute(&mut *tx).await
                    .map_err(|e| if crate::db::is_duplicate(&e) { ApiError::conflict("project_exists", "项目已在团队中") } else { e.into() })?
                    .last_insert_id();
                sqlx::query("INSERT INTO team_project_members(project_id,user_id) VALUES(?,?)").bind(project).bind(me).execute(&mut *tx).await?;
            }
            for id in all_members(&mut tx, team).await? {
                if id != me {
                    events.push((id, "sync", String::new()));
                }
            }
        }
        Change::Delete { team } => {
            let name = owned_team(&mut tx, team, me).await?;
            let members = all_members(&mut tx, team).await?;
            let projects: Vec<u64> = sqlx::query_scalar("SELECT id FROM team_projects WHERE team_id=?").bind(team).fetch_all(&mut *tx).await?;
            for project in projects {
                drop_project(&mut tx, project).await?;
            }
            sqlx::query("DELETE FROM team_members WHERE team_id=?").bind(team).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM teams WHERE id=?").bind(team).execute(&mut *tx).await?;
            for id in members {
                if id != me {
                    events.push((id, "review", format!("团队「{name}」已被创建者删除")));
                }
            }
        }
        Change::Publish {
            project,
            kind,
            title,
            body,
            source,
            target,
        } => {
            if !valid(&title, 160)
                || body.len() > 32000
                || !matches!(kind.as_str(), "需求" | "Bug" | "其他" | "PR")
                || (kind == "PR" && (!valid(&source, 200) || !valid(&target, 200) || source.trim() == target.trim()))
            {
                return Err(ApiError::bad("请检查标题、正文长度和分支"));
            }
            let team: u64 = sqlx::query_scalar(
                "SELECT p.team_id FROM team_projects p JOIN team_members m ON m.team_id=p.team_id WHERE p.id=? AND m.user_id=? AND m.approved",
            )
            .bind(project)
            .bind(me)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::forbidden("无项目权限"))?;
            for id in approved_members(&mut tx, team).await? {
                if id != me {
                    events.push((id, "post", format!("新的 {kind}：{}", title.trim())));
                }
            }
            let (src, dst) = if kind == "PR" { (source.trim(), target.trim()) } else { ("", "") };
            let post = sqlx::query("INSERT INTO team_posts(project_id,author_id,kind,title,body,source,target) VALUES(?,?,?,?,?,?,?)")
                .bind(project)
                .bind(me)
                .bind(&kind)
                .bind(title.trim())
                .bind(&body)
                .bind(src)
                .bind(dst)
                .execute(&mut *tx)
                .await?
                .last_insert_id();
            if kind != "PR" {
                let text = format!("{title}\n{body}");
                let mut ids = mentions(&text);
                if text.contains('@') {
                    let roster = sqlx::query_as::<_, (u64, String)>(
                        "SELECT u.id,u.display_name FROM users u JOIN team_members m ON m.user_id=u.id WHERE m.team_id=? AND m.approved",
                    )
                    .bind(team)
                    .fetch_all(&mut *tx)
                    .await?;
                    for word in text.split(|c: char| c.is_whitespace() || "，。！？、,:：;；!()（）".contains(c)) {
                        let Some(name) = word.strip_prefix('@') else { continue };
                        let mut matches = roster.iter().filter(|m| m.1 == name);
                        if let Some((id, _)) = matches.next() {
                            if matches.next().is_some() {
                                return Err(ApiError::bad("成员重名，请使用提及队友菜单"));
                            }
                            ids.insert(*id);
                        }
                    }
                }
                if ids.len() > 100 {
                    return Err(ApiError::bad("提及成员过多"));
                }
                for uid in ids {
                    if uid == me {
                        continue;
                    }
                    if let Some(event) = events.iter_mut().find(|e| e.0 == uid) { event.1 = "mention"; }
                    if sqlx::query(
                        "INSERT INTO team_todos(post_id,user_id) SELECT ?,user_id FROM team_members WHERE team_id=? AND user_id=? AND approved",
                    )
                    .bind(post)
                    .bind(team)
                    .bind(uid)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
                        != 1
                    {
                        return Err(ApiError::bad("提及的用户不是团队成员"));
                    }
                }
            }
        }
        Change::Subscribe { post, enabled } => {
            issue_project(&mut tx, post, me).await?;
            let sql = if enabled {
                "INSERT INTO team_issue_subscriptions(issue_id,user_id) VALUES(?,?) ON DUPLICATE KEY UPDATE issue_id=issue_id"
            } else {
                "DELETE FROM team_issue_subscriptions WHERE issue_id=? AND user_id=?"
            };
            sqlx::query(sql).bind(post).bind(me).execute(&mut *tx).await?;
        }
        Change::LinkPr { post, pr, add } => {
            let project = issue_project(&mut tx, post, me).await?;
            sqlx::query_scalar::<_,u64>("SELECT id FROM team_posts WHERE id=? AND project_id=? AND kind='PR'")
                .bind(pr).bind(project).fetch_optional(&mut *tx).await?
                .ok_or_else(|| ApiError::bad("请选择同项目的 PR"))?;
            let (sql, action) = if add {
                ("INSERT INTO team_issue_prs(issue_id,pr_id) VALUES(?,?) ON DUPLICATE KEY UPDATE issue_id=issue_id", "关联了")
            } else {
                ("DELETE FROM team_issue_prs WHERE issue_id=? AND pr_id=?", "取消关联了")
            };
            if sqlx::query(sql).bind(post).bind(pr).execute(&mut *tx).await?.rows_affected() > 0 {
                update = Some((post, "link_pr", format!("Issue #{post} {action} PR #{pr}")));
            }
        }
        Change::Comment { post, body } => {
            if body.trim().is_empty() || body.len() > 32000 {
                return Err(ApiError::bad("评论不能为空或超过 32000 字节"));
            }
            issue_project(&mut tx, post, me).await?;
            sqlx::query("INSERT INTO team_comments(post_id,author_id,body) VALUES(?,?,?)")
                .bind(post).bind(me).bind(body.trim_end()).execute(&mut *tx).await?;
            comment_mentions = mentions(&body);
            update = Some((post, "comment", format!("Issue #{post} 有新评论")));
        }
        Change::Todo { post, done } => {
            if sqlx::query("UPDATE team_todos SET done=? WHERE post_id=? AND user_id=?")
                .bind(done)
                .bind(post)
                .bind(me)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                == 0
            {
                return Err(ApiError::bad("待办不存在或已更新"));
            }
            update = Some((post, "todo", format!("Issue #{post} 的待办状态已更新")));
        }
    }
    // Keep every team board current, but only notify subscribers.
    if let Some((post, kind, body)) = update {
        let recipients = sqlx::query_as::<_, (u64, Option<u64>)>(
            "SELECT m.user_id,s.user_id FROM team_posts i JOIN team_projects p ON p.id=i.project_id
             JOIN team_members m ON m.team_id=p.team_id
             LEFT JOIN team_issue_subscriptions s ON s.issue_id=i.id AND s.user_id=m.user_id
             WHERE i.id=? AND m.approved AND m.user_id<>?"
        ).bind(post).bind(me).fetch_all(&mut *tx).await?;
        for (id, subscribed) in recipients {
            events.push(if comment_mentions.contains(&id) { (id, "mention", format!("有人在 Issue #{post} 中提到了你")) } else if subscribed.is_some() { (id, kind, body.clone()) } else { (id, "sync", String::new()) });
        }
    }
    let mut recipients=std::collections::HashSet::new();
    for (id, kind, body) in &events {
        if *kind=="sync" || body.is_empty() || !recipients.insert(*id) {continue}
        sqlx::query("INSERT INTO mobile_outbox(session_id,kind,available,expires) SELECT p.session_id,?,?,? FROM sessions s FORCE INDEX (idx_session_user) STRAIGHT_JOIN mobile_push p FORCE INDEX (PRIMARY) ON p.session_id=s.id WHERE s.user_id=? AND s.expires_at>? AND s.id<>?")
            .bind(kind).bind(crate::util::now()).bind(crate::util::now()+chrono::Duration::minutes(15)).bind(id).bind(crate::util::now()).bind(ctx.session_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    if approved {
        // The approving device is excluded from its own teams.changed notification.
        if let Some(device) = ctx.device_id.as_deref() {
            st.hub.send_to(device, me, &json!({"type":"dm.sync"}));
        }
    }
    for (id, kind, body) in events {
        let except = if id == me { ctx.device_id.as_deref() } else { None };
        st.hub.broadcast_user(id, except, &json!({"type":"teams.changed","kind":kind,"body":body}));
    }
    Ok(Json(json!({"ok":true})))
}

pub async fn list(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<Value>> {
    let me = ctx.user_id;
    let mut tx = st.db.begin().await?;
    let teams=sqlx::query_as::<_,(u64,String,u64,Option<String>)>("SELECT t.id,t.name,t.owner_id,IF(t.owner_id=?,t.invite,NULL) FROM teams t JOIN team_members m ON t.id=m.team_id WHERE m.user_id=? AND m.approved ORDER BY t.id DESC").bind(me).bind(me).fetch_all(&mut *tx).await?;
    let members=sqlx::query_as::<_,(u64,u64,String,bool,Option<String>,Option<String>,bool)>("SELECT m.team_id,u.id,u.display_name,m.approved,u.avatar_url,u.email,u.email_verified FROM team_members m JOIN users u ON u.id=m.user_id JOIN teams t ON t.id=m.team_id JOIN team_members a ON a.team_id=t.id WHERE a.user_id=? AND a.approved AND (m.approved OR t.owner_id=?) ORDER BY u.display_name").bind(me).bind(me).fetch_all(&mut *tx).await?;
    let mut pictures = std::collections::BTreeMap::new();
    let members: Vec<_> = members.into_iter().map(|(team,id,name,approved,url,email,verified)| {
        if let Some(pic) = crate::db::account_picture(url,email.as_deref(),verified) {
            pictures.insert(id,pic);
        }
        (team,id,name,approved)
    }).collect();
    let assignments = sqlx::query_as::<_,(u64,u64,bool)>(
        "SELECT d.post_id,d.user_id,d.done FROM team_todos d JOIN team_posts i ON i.id=d.post_id
         JOIN team_projects p ON p.id=i.project_id JOIN team_members m ON m.team_id=p.team_id
         WHERE m.user_id=? AND m.approved ORDER BY d.post_id,d.user_id"
    ).bind(me).fetch_all(&mut *tx).await?;
    let project_members = sqlx::query_as::<_, (u64, u64)>(
        "SELECT pm.project_id,pm.user_id FROM team_project_members pm
         JOIN team_projects p ON p.id=pm.project_id
         JOIN team_members viewer ON viewer.team_id=p.team_id
         JOIN team_members member_row ON member_row.team_id=p.team_id AND member_row.user_id=pm.user_id
         WHERE viewer.user_id=? AND viewer.approved AND member_row.approved"
    ).bind(me).fetch_all(&mut *tx).await?;
    let projects = sqlx::query_as::<_, (u64, u64, String)>(
        "SELECT p.team_id,p.id,p.name FROM team_projects p JOIN team_members m ON m.team_id=p.team_id WHERE m.user_id=? AND m.approved",
    )
    .bind(me)
    .fetch_all(&mut *tx)
    .await?;
    let posts=sqlx::query_as::<_,(u64,u64,String,String,String,String,String,String,Option<bool>)>("SELECT i.project_id,i.id,i.kind,i.title,i.body,i.source,i.target,u.display_name,d.done FROM team_posts i JOIN team_projects p ON p.id=i.project_id JOIN team_members m ON m.team_id=p.team_id JOIN users u ON u.id=i.author_id LEFT JOIN team_todos d ON d.post_id=i.id AND d.user_id=m.user_id WHERE m.user_id=? AND m.approved ORDER BY i.id DESC").bind(me).fetch_all(&mut *tx).await?;
    let links = sqlx::query_as::<_,(u64,u64)>(
        "SELECT l.issue_id,l.pr_id FROM team_issue_prs l JOIN team_posts i ON i.id=l.issue_id
         JOIN team_projects p ON p.id=i.project_id JOIN team_members m ON m.team_id=p.team_id
         WHERE m.user_id=? AND m.approved"
    ).bind(me).fetch_all(&mut *tx).await?;
    let subscriptions = sqlx::query_scalar::<_,u64>(
        "SELECT s.issue_id FROM team_issue_subscriptions s JOIN team_posts i ON i.id=s.issue_id
         JOIN team_projects p ON p.id=i.project_id JOIN team_members m ON m.team_id=p.team_id
         WHERE s.user_id=? AND m.user_id=s.user_id AND m.approved"
    ).bind(me).fetch_all(&mut *tx).await?;
    let authors = sqlx::query_as::<_,(u64,u64)>(
        "SELECT i.id,i.author_id FROM team_posts i JOIN team_projects p ON p.id=i.project_id
         JOIN team_members m ON m.team_id=p.team_id WHERE m.user_id=? AND m.approved"
    ).bind(me).fetch_all(&mut *tx).await?;
    let comments = sqlx::query_as::<_,(u64,u64,String,String,String)>(
        "SELECT c.post_id,c.author_id,u.display_name,c.body,DATE_FORMAT(c.created_at,'%Y-%m-%d %H:%i')
         FROM team_comments c JOIN users u ON u.id=c.author_id JOIN team_posts i ON i.id=c.post_id
         JOIN team_projects p ON p.id=i.project_id JOIN team_members m ON m.team_id=p.team_id
         WHERE m.user_id=? AND m.approved ORDER BY c.id"
    ).bind(me).fetch_all(&mut *tx).await?;
    // for the creator of a team: which of the projects of the team is which of the creator's own (by the key sent when
    // it was added), to see what is shared when it is changed
    let project_keys: std::collections::BTreeMap<u64, String> = sqlx::query_as::<_, (u64, String)>(
        "SELECT p.id,p.project_key FROM team_projects p JOIN teams t ON t.id=p.team_id WHERE t.owner_id=?",
    ).bind(me).fetch_all(&mut *tx).await?.into_iter().collect();
    tx.commit().await?;
    Ok(Json(json!({ "project_keys":project_keys,"links":links,"subscriptions":subscriptions,"comments":comments,"authors":authors,"project_members":project_members,"pictures":pictures,"assignments":assignments,"me":me,"teams":teams,"members":members,"projects":projects,"posts":posts })))
}
#[test]
fn distinct_mentions() {
    assert_eq!(mentions("张三@[12] @[12] @[9] @[] @[oops]").into_iter().collect::<Vec<_>>(), vec![9, 12]);
}

#[tokio::test]
async fn duplicate_invite_retries() {
    let Ok(url) = std::env::var("V9P_TEST_DATABASE_URL") else { return };
    let pool = sqlx::MySqlPool::connect(&url).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("CREATE TEMPORARY TABLE teams (id BIGINT AUTO_INCREMENT PRIMARY KEY, owner_id BIGINT, name VARCHAR(80), invite CHAR(15) UNIQUE)")
        .execute(&mut *tx).await.unwrap();
    let first = || "a".repeat(15);
    insert_team(&mut tx, 1, "one", first).await.unwrap();
    let mut codes = [first(), "b".repeat(15)].into_iter();
    insert_team(&mut tx, 1, "two", || codes.next().unwrap()).await.unwrap();
    assert_eq!(codes.len(), 0);
    let err = insert_team(&mut tx, 1, "three", first).await.unwrap_err();
    assert!(crate::db::is_duplicate(&err));
}
