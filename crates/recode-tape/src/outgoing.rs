//! What is about to leave this computer, looked at for credentials before it does.
//!
//! Every place in Recodeing that pushes calls [`check`], or [`check_default`] for a push that names
//! nothing. Both ask Git for the commits, files, folders and tags that the remote does not have, and read
//! them as Git stores them. So a key that one commit added and the next one removed is found, since it is
//! sent, and a file that Git ignores is not, since it stays. In a file that the remote has another version
//! of, only what no version of it there has counts ([`Found`]).
//!
//! What was looked at is given back as [`Checked`]: commits by their ID, each with its name at the remote.
//! It makes the `git push` itself, so what is pushed is what was looked at, whatever was committed since.
//! Nobody is asked anything in a terminal for it.
//!
//! What goes out in another way has a check of its own: [`check_texts`] for the title and text of a pull
//! request, and [`check_folder`] for a folder that a program uploads.
//!
//! # Limits
//!
//! - It knows the shapes of common credentials ([`crate::redact`]), not every secret. What is inside an
//!   archive is not recognized. A few values that say themselves that they are still to be filled in are
//!   let through ([`credentials`]).
//! - What the remote has is what the place that the push goes to says, each time: it is asked for its branches
//!   and tags, and if it has newer ones, for what it has of ours. When it does not answer in 20 seconds
//!   without asking for a password, or has no commit that is here, every commit is looked at. Its answer is
//!   believed, as the push itself does. A commit that nobody can reach there any more can still be one that
//!   it has.
//! - A place whose Git is older than 2.32, or that has only the first version of the protocol, cannot say
//!   what it has of ours. Then what it had before its newer commits counts as new until the next `git fetch`.
//! - An old text in a file that was renamed and changed counts as new. So does one that only another remote
//!   has, such as a fork's upstream: whether everyone can read that remote is not known here.
//! - In a partial clone the earlier versions of a file are often only at the remote. They are not fetched,
//!   so a text that only they have counts as new, and the refusal says so.
//! - Files that Git LFS uploads are not looked at. Neither are submodules, so their commits stay: where the
//!   settings say to push them along, the push stops until they were pushed. Tags that `push.followTags`
//!   would add stay too, unless Git itself is asked what to push ([`check_default`]); then they are looked at.
//! - A `pre-push` hook reads the ID of the commit where it had the name of the local branch.
//! - When the time ([`TIME_LIMIT`]) is up within one text, the refusal does not wait for that text, but the
//!   work on it goes on until it is read.
//! - The push itself is stopped after half an hour, with the hooks and programs that it started. What the
//!   remote did with it by then is not known here.
//! - Content that is in several files is named once.

mod content;
mod folder;
mod found;
mod git;
mod push;
mod sent;
pub(crate) mod shapes;

pub use content::{credentials, text_of};
pub use folder::{check_folder, check_folder_checkout};
pub use found::Found;
pub use push::{
    Checked, check, check_as, check_as_checkout, check_checkout, check_default, check_new,
};
pub use sent::newest_at;

use crate::redact::{is_clean_str, redact_string};
use git::{Git, Object};
use recode_core::Coded;
use regex::Regex;
use sent::Sent;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::time::Duration;

/// A larger file counts as not checked. GitHub refuses files of this size.
pub const MAX_SCANNED_BYTES: u64 = 100 * 1024 * 1024;
/// How long one check may take. The first push of a repository looks at its whole history. For the one of
/// Recodeing (907 commits, 370 MB) Git took 0.4 seconds to give it out, and `rg` 1.1 seconds to search it
/// for the same patterns, so this is enough for one many times as large on a slow computer.
pub const TIME_LIMIT: Duration = Duration::from_secs(2 * 60);
const MAX_FINDINGS: usize = 15;
const MAX_NAME_CHARS: usize = 160;
const MAX_ERROR_CHARS: usize = 400;
const SHORT_ID_CHARS: usize = 12;

/// Why nothing may be sent. No message has the credential.
#[derive(Debug, thiserror::Error)]
pub enum OutgoingError {
    /// One line for each place, and if old texts can be among them, a sentence that says why.
    #[error(
        "nothing was pushed, because {}. What an earlier commit had is sent too, even if a later one removed it. If you looked at it and it is no secret, you can still push with git yourself",
        found_in(.places, .whole)
    )]
    Credential {
        places: Vec<String>,
        whole: Option<String>,
    },
    /// The same, for what goes out in another way than a push.
    #[error("nothing was sent, because {}. Take it out and try again", found_in(.places, .whole))]
    Unsent {
        places: Vec<String>,
        whole: Option<String>,
    },
    /// Git itself would not know what to push here.
    #[error("nothing was pushed, because {0}")]
    NoBranch(String),
    /// What was looked at was clean, and Git could not push it. This is what it said.
    #[error("git push failed: {0}")]
    Failed(String),
    /// What was looked at was clean, and the push did not come to its end.
    #[error("git push did not come to its end: {}", unknown(.0))]
    Unknown(String),
    #[error(
        "nothing was pushed, because {}. After looking at it, you can still push with git yourself",
        unchecked(.0)
    )]
    NotChecked(String),
    /// After this many seconds.
    #[error(
        "nothing was pushed, because {}. Try again, or push with git yourself after looking at it",
        too_long(.0)
    )]
    TooLong(u64),
}

impl OutgoingError {
    /// The same refusal, without the advice for a push.
    fn in_another_way(self) -> Self {
        match self {
            Self::Credential { places, whole } => Self::Unsent { places, whole },
            other => other,
        }
    }

    /// What the message says before its advice, for a push that a person cannot make themselves.
    pub fn reason(&self) -> String {
        match self {
            Self::Credential { places, whole } | Self::Unsent { places, whole } => {
                found_in(places, whole)
            }
            Self::NoBranch(problem) | Self::Failed(problem) => problem.clone(),
            Self::Unknown(why) => unknown(why),
            Self::NotChecked(problem) => unchecked(problem),
            Self::TooLong(seconds) => too_long(seconds),
        }
    }
}

fn found_in(places: &[String], whole: &Option<String>) -> String {
    let places = with_reason(&places.join("; "), whole);
    format!("what would be sent may have a credential in it: {places}")
}

fn with_reason(text: &str, whole: &Option<String>) -> String {
    let whole = whole.iter().map(|whole| format!(". {whole}"));
    text.to_owned() + &whole.collect::<String>()
}

fn unchecked(problem: &str) -> String {
    format!("what would be sent could not be checked for credentials: {problem}")
}

fn unknown(why: &str) -> String {
    format!(
        "{why}, so it is not known whether the commits arrived. Look at the remote (`git ls-remote`) before you push again"
    )
}

fn too_long(seconds: &u64) -> String {
    unchecked(&format!("it took longer than {seconds} seconds"))
}

impl Coded for OutgoingError {
    fn code(&self) -> &'static str {
        match self {
            Self::Credential { .. } | Self::Unsent { .. } => "outgoing_credential",
            Self::NoBranch(_) => "outgoing_no_branch",
            Self::Failed(_) => "git_push_failed",
            Self::Unknown(_) => "git_push_unknown",
            Self::NotChecked(_) | Self::TooLong(_) => "outgoing_not_checked",
        }
    }

    fn retryable(&self) -> bool {
        matches!(self, Self::TooLong(_))
    }
}

/// A text that looks like a credential and is meant to be public, and the one file that may have it.
#[derive(Debug, Clone, Copy)]
pub struct Public<'a> {
    pub file: &'a str,
    pub text: &'a str,
}

/// Refuse if one of `texts` has a credential. Each comes with what it is, such as `the title of the pull
/// request`. This is for what goes to GitHub beside the commits.
pub fn check_texts(texts: &[(&str, &str)]) -> Result<(), OutgoingError> {
    let mut places = Places::default();
    for (what, text) in texts {
        places.other(what, text);
    }
    places.result().map_err(OutgoingError::in_another_way)
}

/// `findings`, with a count in place of those that are too many to list.
pub fn shortened(mut findings: Vec<String>) -> Vec<String> {
    let more = findings.len().saturating_sub(MAX_FINDINGS);
    if more > 0 {
        findings.truncate(MAX_FINDINGS);
        findings.push(format!("Other files: {more} more"));
    }
    findings
}

/// What was found in what would be sent.
#[derive(Clone, Default)]
struct Places {
    files: Found,
    /// The paths of files and folders whose own name has the shape of a credential.
    named: BTreeSet<String>,
    /// What is no file, with the number of patterns in it.
    others: BTreeMap<String, usize>,
    unchecked: BTreeSet<String>,
    /// Why every commit was looked at, if that is news.
    whole: Option<String>,
}

/// Where a push goes.
enum Goal<'a> {
    /// The name of a remote, or an address.
    Remote(&'a str),
    /// A place that has nothing of it, with what may be public there.
    New(&'a [Public<'a>]),
}

/// Look at the objects `ids` and all that belongs to them. `names` is what they are called there.
fn look(git: &Git, ids: &[String], names: &[&str], goal: &Goal) -> Result<(), OutgoingError> {
    let (name, sent, public) = match goal {
        Goal::Remote(remote) => (*remote, git.sent(remote, ids)?, &[][..]),
        Goal::New(public) => ("", vec![Sent::Nothing(None)], *public),
    };
    let mut places = Places::default();
    for name in names {
        places.other("the name of the branch", name);
    }
    for sent in &sent {
        let public = public.iter();
        let public = public.map(|public| (public.file.to_owned(), public.text.to_owned()));
        let public: Vec<_> = public.collect();
        let new = Places::default();
        let new = git.new_objects(ids, sent, new, move |new, object| {
            new.read(&object, &public);
        })?;
        places.add(new.beyond(git, sent)?);
        if let Some(why) = sent.doubt(name, "Every commit was looked at") {
            places.whole = Some(why);
        }
    }
    places.result()
}

impl Places {
    /// Leave out what a repository with `sent` has already.
    fn beyond(mut self, git: &Git, sent: &Sent) -> Result<Self, OutgoingError> {
        if matches!(sent, Sent::Nothing(_)) {
            return Ok(self);
        }
        self.files.compare(git, sent)?;
        for path in std::mem::take(&mut self.named) {
            if !git.is_sent(sent, &path)? {
                self.named.insert(path);
            }
        }
        Ok(self)
    }

    fn add(&mut self, other: Self) {
        self.files.add(other.files);
        self.named.extend(other.named);
        self.others.extend(other.others);
        self.unchecked.extend(other.unchecked);
    }

    fn read(&mut self, object: &Object, public: &[(String, String)]) {
        let Object { id, kind, path, .. } = object;
        let id = id.get(..SHORT_ID_CHARS).unwrap_or(id);
        let other = match kind.as_str() {
            "commit" => Some(format!("the message of commit {id}")),
            "tag" => Some(format!("the message of tag {}", shown_path(path))),
            _ if path.is_empty() => Some(format!("the object {id}")),
            _ => None,
        };
        let Some(content) = &object.content else {
            let place = other.unwrap_or_else(|| shown_path(path));
            let problem = "not checked, it is larger than 100 MB";
            self.unchecked.insert(format!("{place}: {problem}"));
            return;
        };
        if kind == "tree" {
            let names = content::names(&object.id, content);
            let named = names.lines().filter(|name| credentials(name) > 0);
            let folder = if path.is_empty() { "" } else { "/" };
            self.named
                .extend(named.map(|name| format!("{path}{folder}{name}")));
            return;
        }
        let mut text = text_of(content);
        for (_, public) in public.iter().filter(|(file, _)| file == path) {
            text = text.replace(public, "").into();
        }
        match other {
            Some(other) => self.other(&other, &text),
            None => self.files.look_at(path, &text),
        }
    }

    fn other(&mut self, place: &str, text: &str) {
        let found = credentials(text);
        if found > 0 {
            self.others.insert(place.to_owned(), found);
        }
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = self.files.lines();
        let named = self.named.iter().map(|path| shown_path(path));
        // Two such names in one folder read the same.
        let named: BTreeSet<_> = named.collect();
        lines.extend(
            named
                .iter()
                .map(|path| format!("{path}: the name may be a credential")),
        );
        let others = self.others.iter();
        lines.extend(others.map(|(place, found)| in_place(place, *found)));
        shortened(lines)
    }

    fn result(self) -> Result<(), OutgoingError> {
        let places = self.lines();
        if !places.is_empty() {
            let whole = self.whole.into_iter();
            let whole = whole.chain(self.files.not_compared().map(str::to_owned));
            let whole: Vec<_> = whole.collect();
            let whole = (!whole.is_empty()).then(|| whole.join(". "));
            return Err(OutgoingError::Credential { places, whole });
        }
        if self.unchecked.is_empty() {
            return Ok(());
        }
        let lines = shortened(self.unchecked.into_iter().collect());
        let lines = with_reason(&lines.join("; "), &self.whole);
        Err(OutgoingError::NotChecked(lines))
    }
}

/// The line for a place that has `found` kinds of credential.
fn in_place(place: &str, found: usize) -> String {
    format!("{place}: {found} credential pattern(s) detected")
}

/// `text` from the repository, fit for a message: short, on one line and without a credential.
fn shown(text: &str, most: usize) -> String {
    let text = redact_string(&without_logins(&shapes::without_logins(text))).0;
    let mut chars = text
        .chars()
        .map(|char| if char.is_control() { ' ' } else { char });
    let mut shown: String = chars.by_ref().take(most).collect();
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

/// The address of a remote, fit for a message: without a login, whatever shape it has.
pub fn shown_address(address: &str) -> String {
    shown(address, MAX_NAME_CHARS)
}

/// `text` without what comes before the `@` of an address in it. That can be a token of any shape.
#[expect(clippy::expect_used, reason = "a fixed literal; the tests compile it")]
fn without_logins(text: &str) -> std::borrow::Cow<'_, str> {
    static LOGIN: OnceLock<Regex> = OnceLock::new();
    let login = LOGIN.get_or_init(|| {
        Regex::new(r#"([A-Za-z][A-Za-z0-9+.-]*://)[^/\s'"`]*@"#).expect("the pattern compiles")
    });
    login.replace_all(text, "$1")
}

/// [`shown`], for a path. A name that has the shape of a credential is left out as a whole.
pub fn shown_path(path: &str) -> String {
    let names = path.split('/').map(|name| {
        if is_clean_str(name) {
            name
        } else {
            "(name not shown)"
        }
    });
    let names: Vec<_> = names.collect();
    shown(&names.join("/"), MAX_NAME_CHARS)
}
