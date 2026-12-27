//! A key that everyone who opens a published app can read, and the person's word that they want that.
//!
//! Two kinds are asked about instead of refused: the token of the app's database, which the bundle needs
//! in its [`SDK_FILE`], and a key in the app's own files that says itself that it is public
//! ([`is_public_key`]). The answer is kept for the project and the key, as a hash and never as the key, so
//! another key is asked about again.
//!
//! # Limits
//!
//! - Only GitHub Pages asks about the token of the database. The other ways of publishing do not.
//! - What a token allows is known only from what the app does with it, not from its database.
//! - The answer belongs to the project's folder. A project that is moved is asked about again.

use super::{now_unix, published_base_dir};
use crate::Shared;
use crate::chat_visuals_assets::app_db_api::{CloudDbConfig, is_public_key};
use crate::json_response;
use crate::state_reply::Refusal;
use axum::http::StatusCode;
use axum::response::Response;
use recode_core::Coded;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use recode_tape::outgoing::{credentials, shown_path};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The file of a bundle that has the address and the key of the app's database.
pub(super) const SDK_FILE: &str = "recode-app-sdk.js";
const ANSWERS_FILE: &str = "confirmed-keys.json";

/// Each public key that is in some files, with those files.
pub(super) type KeysInFiles = BTreeMap<String, BTreeSet<PathBuf>>;

/// A key that is asked about, and what everyone could do with it.
pub(super) struct OpenKey {
    key: String,
    consequence: String,
}

impl OpenKey {
    /// The token of the app's database, if it does not say itself that it is public.
    pub(super) fn of_database(database: &CloudDbConfig) -> Option<Self> {
        let key = database.token.clone().filter(|key| !is_public_key(key))?;
        let address = redact_string(&database.url).0;
        let mut consequence = format!(
            "`{SDK_FILE}` would have the token of the app's database in it, on a page that everyone can open. Whoever opens it can copy the token and do at {address} what the app does with it: read, add, change and delete all of the app's data. What else the token opens there, Recodeing cannot see."
        );
        if database.kind == "recode_rest" {
            consequence.push_str(" The Worker that Recodeing sets up does not look at the token at all: whoever knows its address can do this to every app that keeps its data there.");
        }
        Some(Self { key, consequence })
    }

    pub(super) fn in_files(keys: &KeysInFiles) -> impl Iterator<Item = Self> {
        keys.iter().map(|(key, files)| {
            let files = files.iter().map(|file| shown_path(&file.to_string_lossy()));
            let files: Vec<_> = files.map(|file| format!("`{file}`")).collect();
            let files = files.join(", ");
            let consequence = format!(
                "A database key that is meant for everyone (`anon` or publishable) is in {files}. Whoever opens the app can copy it and do with it whatever the database allows without signing in. In Supabase the row-level security rules of each table decide that, and everyone can read, change and empty a table that has none."
            );
            Self {
                key: key.clone(),
                consequence,
            }
        })
    }

    /// What stands for this key in this project. The key cannot be read from it.
    fn id(&self, project: &Path) -> String {
        let folder = fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
        let mut hash = Sha256::new();
        hash.update(b"recode-confirmed-key@v1\0");
        hash.update(folder.as_os_str().as_encoded_bytes());
        hash.update(b"\0");
        hash.update(self.key.as_bytes());
        hex::encode(hash.finalize())
    }
}

/// An answer that was given.
#[derive(Debug, Serialize, Deserialize)]
struct Confirmed {
    /// [`OpenKey::id`].
    key: String,
    project: PathBuf,
    confirmed_unix: u64,
}

#[derive(Debug, thiserror::Error)]
enum Unpublished {
    #[error(
        "Nothing was published. {told} If that is what you want, confirm it once for this app. You are asked again when the key changes."
    )]
    Unconfirmed { told: String, ids: Vec<String> },
    #[error(transparent)]
    File(#[from] StateFileError),
}

impl Coded for Unpublished {
    fn code(&self) -> &'static str {
        match self {
            Self::Unconfirmed { .. } => "public_token_unconfirmed",
            Self::File(error) => error.code(),
        }
    }
}

/// The answer to a request to publish `project`, unless the person agreed to each of `keys`, now or
/// before. `agreed` is what came with the request.
pub(super) fn refusal(
    state: &Shared,
    project: &Path,
    keys: &[OpenKey],
    agreed: &[String],
) -> Option<Response> {
    if keys.is_empty() {
        return None;
    }
    let Some(base) = published_base_dir(state) else {
        return Some(Refusal::NoFolder.answer(state));
    };
    let answers = answers_in(&base);
    let error = check(&answers, project, keys, agreed).err()?;
    let (code, message) = (error.code(), error.to_string());
    Some(match error {
        Unpublished::File(error) => Refusal::from(error).answer(state),
        Unpublished::Unconfirmed { ids, .. } => {
            let answer = json!({ "error": code, "message": message, "confirm": ids });
            json_response(state, StatusCode::CONFLICT, answer)
        }
    })
}

fn answers_in(base: &Path) -> StateFile {
    StateFile::private(base.join(ANSWERS_FILE))
}

/// Whoever sets the file aside is asked about each key again.
pub(crate) fn store(state: &Shared) -> Option<Store> {
    let answers = answers_in(&published_base_dir(state)?);
    Some(Store::of::<Vec<Confirmed>>(
        "the keys you agreed to publish",
        answers,
    ))
}

/// What `agreed` answers is kept only if nothing is left to ask.
fn check(
    answers: &StateFile,
    project: &Path,
    keys: &[OpenKey],
    agreed: &[String],
) -> Result<(), Unpublished> {
    let held: Vec<Confirmed> = answers.read()?;
    let is_held = |held: &[Confirmed], id: &str| held.iter().any(|known| known.key == id);
    let asked = keys.iter().map(|key| (key.id(project), key));
    let asked: Vec<_> = asked.filter(|(id, _)| !is_held(&held, id)).collect();
    let open = asked.iter().filter(|(id, _)| !agreed.contains(id));
    let open: Vec<_> = open.collect();
    if !open.is_empty() {
        let told: Vec<_> = open
            .iter()
            .map(|(_, key)| key.consequence.as_str())
            .collect();
        return Err(Unpublished::Unconfirmed {
            told: told.join(" "),
            ids: asked.iter().map(|(id, _)| id.clone()).collect(),
        });
    }
    if asked.is_empty() {
        return Ok(());
    }
    answers.update(|held: &mut Vec<Confirmed>| {
        for (id, _) in &asked {
            if !is_held(held, id) {
                held.push(Confirmed {
                    key: id.clone(),
                    project: project.to_path_buf(),
                    confirmed_unix: now_unix(),
                });
            }
        }
        Ok(())
    })
}

/// `text` without the keys in it that say themselves that they are public, and those keys. A key that
/// nothing would stop anyway stays where it is.
pub(super) fn without_public_keys(text: &str) -> (Cow<'_, str>, BTreeSet<String>) {
    let is_in_key = |char: char| char.is_ascii_alphanumeric() || "-_.".contains(char);
    let words = text.split(|char| !is_in_key(char));
    let words = words.map(|word| word.trim_matches('.'));
    let keys: BTreeSet<_> = words.filter(|word| is_public_key(word)).collect();
    if keys.is_empty() {
        return (text.into(), BTreeSet::new());
    }
    let mut by_length: Vec<_> = keys.iter().copied().collect();
    // One can be the start of another.
    by_length.sort_unstable_by_key(|key| std::cmp::Reverse(key.len()));
    let without = by_length
        .into_iter()
        .fold(text.to_owned(), |text, key| text.replace(key, ""));
    if credentials(&without) == credentials(text) {
        return (text.into(), BTreeSet::new());
    }
    (
        without.into(),
        keys.into_iter().map(str::to_owned).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A token whose claims are `{"role":"anon"}`.
    fn anon() -> String {
        [
            "eyJhbGciOiJIUzI1NiJ9",
            "eyJyb2xlIjoiYW5vbiJ9",
            "c2lnbmF0dXJl",
        ]
        .join(".")
    }

    fn database(token: &str) -> CloudDbConfig {
        CloudDbConfig {
            kind: "recode_rest".into(),
            url: "https://db.example.invalid".into(),
            token: Some(token.into()),
        }
    }

    fn asked(answers: &StateFile, project: &Path, token: &str, agreed: &[String]) -> Vec<String> {
        let keys: Vec<_> = OpenKey::of_database(&database(token)).into_iter().collect();
        match check(answers, project, &keys, agreed) {
            Ok(()) => Vec::new(),
            Err(Unpublished::Unconfirmed { ids, .. }) => ids,
            Err(error) => panic!("{error}"),
        }
    }

    #[test]
    fn an_answer_is_kept_for_one_app_and_one_token_and_never_has_the_token() {
        let top = tempfile::tempdir().unwrap();
        let (app, other) = (top.path().join("app"), top.path().join("other"));
        for project in [&app, &other] {
            fs::create_dir(project).unwrap();
        }
        let path = top.path().join("answers.json");
        let answers = StateFile::private(&path);
        let token = "a-token-of-a-worker";

        let ids = asked(&answers, &app, token, &[]);
        assert_eq!(ids.len(), 1);
        assert!(!path.exists(), "a question is no answer");
        assert_eq!(asked(&answers, &app, token, &["yes".into()]), ids);
        assert!(asked(&answers, &app, token, &ids).is_empty());
        assert!(asked(&answers, &app, token, &[]).is_empty());

        let kept = fs::read_to_string(&path).unwrap();
        assert!(kept.contains(&ids[0]) && !kept.contains(token), "{kept}");
        assert_eq!(asked(&answers, &app, "another-token", &ids).len(), 1);
        assert_eq!(asked(&answers, &other, token, &ids).len(), 1);

        fs::write(&path, "{").unwrap();
        let keys: Vec<_> = OpenKey::of_database(&database(token)).into_iter().collect();
        let error = check(&answers, &app, &keys, &ids).unwrap_err();
        assert_eq!(error.code(), "state_file_damaged");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    }

    #[test]
    fn the_question_says_what_everyone_could_do_and_a_public_key_is_not_asked_about() {
        let asked = OpenKey::of_database(&database("a-token-of-a-worker")).unwrap();
        for part in [
            SDK_FILE,
            "https://db.example.invalid",
            "read, add, change and delete",
            "does not look at the token",
        ] {
            assert!(
                asked.consequence.contains(part),
                "{part}: {}",
                asked.consequence
            );
        }
        assert!(!asked.consequence.contains("a-token-of-a-worker"));
        assert!(OpenKey::of_database(&database(&anon())).is_none());
    }

    #[test]
    fn only_a_public_key_is_taken_out_of_a_text() {
        let key = anon();
        let text = format!("start('{key}'); const API_TOKEN = 'hunter2';");
        let (rest, keys) = without_public_keys(&text);
        assert_eq!(rest, "start(''); const API_TOKEN = 'hunter2';");
        assert_eq!(keys, BTreeSet::from([key]));

        // A publishable key has no shape that is looked for.
        let publishable = ["sb", "publishable", "0123456789abcdef"].join("_");
        for text in [format!("start('{publishable}')"), "start()".to_owned()] {
            let (rest, keys) = without_public_keys(&text);
            assert_eq!(rest, text);
            assert!(keys.is_empty());
        }
    }
}
