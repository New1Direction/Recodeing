//! The `bots` table.

use super::{clean, from_json, to_json};
use crate::cloud_model::CloudConfig;
use crate::db::now_ms;
use crate::error::{BotsError, Result};
use crate::model::{Bot, BotLimits, BotModel, BotPolicy, BotState, NewBot, new_id};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::path::Path;

const COLUMNS: &str = "id, name, description, owner, responsibility, project_path, repos_json, \
    instructions, success_criteria, verify_command, base_branch, model_json, policy_json, \
    limits_json, cloud_json, state, lead_cursor, created_at_ms, updated_at_ms";

/// A row before its JSON columns and state are parsed.
struct RawBot {
    bot: Bot,
    state: String,
    repos: String,
    model: String,
    policy: String,
    limits: String,
    cloud: String,
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<RawBot> {
    Ok(RawBot {
        bot: Bot {
            id: row.get(0)?,
            name: row.get(1)?,
            description: row.get(2)?,
            owner: row.get(3)?,
            responsibility: row.get(4)?,
            project_path: row.get(5)?,
            repos: Vec::new(),
            instructions: row.get(7)?,
            success_criteria: row.get(8)?,
            verify_command: row.get(9)?,
            base_branch: row.get(10)?,
            model: BotModel::default(),
            policy: BotPolicy::default(),
            limits: BotLimits::default(),
            cloud: CloudConfig::default(),
            state: BotState::Active,
            lead_cursor: row.get(16)?,
            created_at_ms: row.get(17)?,
            updated_at_ms: row.get(18)?,
        },
        state: row.get(15)?,
        repos: row.get(6)?,
        model: row.get(11)?,
        policy: row.get(12)?,
        limits: row.get(13)?,
        cloud: row.get(14)?,
    })
}

fn finish(raw: RawBot) -> Result<Bot> {
    Ok(Bot {
        state: BotState::parse(&raw.state)?,
        repos: from_json(&raw.repos)?,
        model: from_json(&raw.model)?,
        policy: from_json(&raw.policy)?,
        limits: from_json(&raw.limits)?,
        cloud: from_json(&raw.cloud)?,
        ..raw.bot
    })
}

/// A repository named as `owner/name`.
pub fn validate_repo(repo: &str) -> Result<()> {
    let ok = repo.split_once('/').is_some_and(|(owner, name)| {
        let part = |s: &str| {
            !s.is_empty()
                && s.len() <= 100
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        part(owner) && part(name) && !name.contains('/')
    });
    if ok {
        Ok(())
    } else {
        Err(BotsError::invalid(format!(
            "repository `{repo}` must look like owner/name"
        )))
    }
}

/// Create a bot. The project must be an existing folder.
pub fn create(conn: &Connection, new: &NewBot) -> Result<Bot> {
    let name = new.name.trim();
    if name.is_empty() || name.len() > 80 {
        return Err(BotsError::invalid(
            "a bot needs a name of 1 to 80 characters",
        ));
    }
    if new.responsibility.trim().is_empty() {
        return Err(BotsError::invalid("a bot needs a responsibility"));
    }
    if !Path::new(&new.project_path).is_dir() {
        return Err(BotsError::invalid(format!(
            "project folder `{}` does not exist",
            new.project_path
        )));
    }
    for repo in &new.repos {
        validate_repo(repo)?;
    }
    let limits = new.limits.clone().unwrap_or_default();
    limits.validate()?;
    let policy = new.policy.clone().unwrap_or_default();
    let cloud = new.cloud.clone().unwrap_or_default();
    cloud.validate()?;
    let base_branch = new
        .base_branch
        .clone()
        .filter(|b| !b.trim().is_empty())
        .unwrap_or_else(|| "main".to_owned());
    let now = now_ms();
    let id = new_id("bot");
    conn.execute(
        &format!("INSERT INTO bots ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,'active',0,?16,?16)"),
        params![
            id,
            clean(name),
            clean(&new.description),
            if new.owner.trim().is_empty() { "local" } else { new.owner.trim() },
            clean(&new.responsibility),
            new.project_path,
            to_json(&new.repos)?,
            clean(&new.instructions),
            clean(&new.success_criteria),
            new.verify_command.trim(),
            base_branch,
            to_json(&new.model)?,
            to_json(&policy)?,
            to_json(&limits)?,
            to_json(&cloud)?,
            now,
        ],
    )?;
    get(conn, &id)
}

pub fn get(conn: &Connection, id: &str) -> Result<Bot> {
    let found = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM bots WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    finish(found.ok_or_else(|| BotsError::not_found("bot", id))?)
}

/// Every bot, newest first.
pub fn list(conn: &Connection) -> Result<Vec<Bot>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bots ORDER BY created_at_ms DESC"
    ))?;
    let rows = stmt.query_map([], from_row)?;
    rows.map(|row| finish(row?)).collect()
}

/// Bots the controller should look at (not archived).
pub fn list_live(conn: &Connection) -> Result<Vec<Bot>> {
    Ok(list(conn)?
        .into_iter()
        .filter(|bot| bot.state != BotState::Archived)
        .collect())
}

/// Fields you can change after creation.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct BotUpdate {
    pub name: Option<String>,
    pub description: Option<String>,
    pub responsibility: Option<String>,
    pub instructions: Option<String>,
    pub success_criteria: Option<String>,
    pub verify_command: Option<String>,
    pub repos: Option<Vec<String>>,
    pub model: Option<BotModel>,
    pub policy: Option<BotPolicy>,
    pub limits: Option<BotLimits>,
    pub cloud: Option<CloudConfig>,
    pub state: Option<BotState>,
}

pub fn update(conn: &Connection, id: &str, change: &BotUpdate) -> Result<Bot> {
    let mut bot = get(conn, id)?;
    if bot.state == BotState::Archived && change.state != Some(BotState::Archived) {
        return Err(BotsError::Conflict(
            "an archived bot cannot be changed".into(),
        ));
    }
    if let Some(v) = &change.name {
        bot.name = clean(v.trim());
    }
    if let Some(v) = &change.description {
        bot.description = clean(v);
    }
    if let Some(v) = &change.responsibility {
        bot.responsibility = clean(v);
    }
    if let Some(v) = &change.instructions {
        bot.instructions = clean(v);
    }
    if let Some(v) = &change.success_criteria {
        bot.success_criteria = clean(v);
    }
    if let Some(v) = &change.verify_command {
        bot.verify_command = v.trim().to_owned();
    }
    if let Some(repos) = &change.repos {
        for repo in repos {
            validate_repo(repo)?;
        }
        bot.repos = repos.clone();
    }
    if let Some(model) = &change.model {
        bot.model = model.clone();
    }
    if let Some(policy) = &change.policy {
        bot.policy = policy.clone();
    }
    if let Some(limits) = &change.limits {
        limits.validate()?;
        bot.limits = limits.clone();
    }
    if let Some(cloud) = &change.cloud {
        cloud.validate()?;
        bot.cloud = cloud.clone();
    }
    if let Some(state) = change.state {
        bot.state = state;
    }
    conn.execute(
        "UPDATE bots SET name=?2, description=?3, responsibility=?4, instructions=?5, \
         success_criteria=?6, verify_command=?7, repos_json=?8, model_json=?9, policy_json=?10, \
         limits_json=?11, cloud_json=?12, state=?13, updated_at_ms=?14 WHERE id=?1",
        params![
            id,
            bot.name,
            bot.description,
            bot.responsibility,
            bot.instructions,
            bot.success_criteria,
            bot.verify_command,
            to_json(&bot.repos)?,
            to_json(&bot.model)?,
            to_json(&bot.policy)?,
            to_json(&bot.limits)?,
            to_json(&bot.cloud)?,
            bot.state.as_str(),
            now_ms(),
        ],
    )?;
    get(conn, id)
}

/// Record that the lead agent has seen events up to `seq`.
pub fn set_lead_cursor(conn: &Connection, id: &str, seq: i64) -> Result<()> {
    conn.execute(
        "UPDATE bots SET lead_cursor = MAX(lead_cursor, ?2), updated_at_ms = ?3 WHERE id = ?1",
        params![id, seq, now_ms()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;

    fn sample(dir: &Path) -> NewBot {
        crate::testutil::new_bot(dir)
    }

    #[test]
    fn create_get_update_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let bot = create(&conn, &sample(dir.path())).unwrap();
        assert_eq!(bot.state, BotState::Active);
        assert_eq!(bot.repos, vec!["acme/app".to_owned()]);
        let paused = update(
            &conn,
            &bot.id,
            &BotUpdate {
                state: Some(BotState::Paused),
                instructions: Some("Prefer small patches".into()),
                ..BotUpdate::default()
            },
        )
        .unwrap();
        assert_eq!(paused.state, BotState::Paused);
        assert_eq!(paused.instructions, "Prefer small patches");
        assert_eq!(list(&conn).unwrap().len(), 1);
    }

    #[test]
    fn rejects_bad_input() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_in_memory().unwrap();
        let mut bad = sample(dir.path());
        bad.repos = vec!["not a repo".into()];
        assert!(create(&conn, &bad).is_err());
        let mut missing = sample(dir.path());
        missing.project_path = "/definitely/not/here".into();
        assert!(create(&conn, &missing).is_err());
    }
}
