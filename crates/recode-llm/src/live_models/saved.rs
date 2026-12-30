//! The file that keeps the lists between two asks: one for all connections, in the cache folder.

use super::listed::{ListedModel, checked, clean_id, without_doubles};
use crate::connect::Choice;
use crate::owner_file;
use recode_core::paths::Dirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

/// The version of the file. One of another version is not read, and written again by the next ask.
pub const FORMAT: &str = "recode-model-lists@v1";
/// A file that is larger is not one of ours.
const MAX_FILE: u64 = 4 * 1024 * 1024;

/// What one provider said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ProviderList {
    /// Where it was asked, without a name or password in the address.
    pub(super) base_url: String,
    /// When, in seconds since 1970.
    pub(super) asked_at: u64,
    pub(super) models: Vec<ListedModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) retired: Vec<String>,
}

/// The lists of every connection, by its name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Lists {
    format: String,
    lists: BTreeMap<String, ProviderList>,
}

impl Lists {
    /// What is saved. Nothing when there is no file or it cannot be used: it only holds what a
    /// provider will say again.
    pub(super) fn load(dirs: &Dirs) -> Self {
        Self::read(dirs).unwrap_or_default()
    }

    fn read(dirs: &Dirs) -> Option<Self> {
        let file = dirs.model_lists_file();
        if std::fs::metadata(&file).ok()?.len() > MAX_FILE {
            return None;
        }
        let mut saved: Self = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
        if saved.format != FORMAT {
            return None;
        }
        for list in saved.lists.values_mut() {
            let models = std::mem::take(&mut list.models);
            list.models = without_doubles(models.into_iter().filter_map(checked).collect());
            list.retired.retain(|id| clean_id(id).is_some());
        }
        Some(saved)
    }

    /// The list of `connection`, when it came from `address`.
    pub(super) fn of(&self, connection: Choice, address: &str) -> Option<&ProviderList> {
        let list = self.lists.get(connection.as_str())?;
        (list.base_url == without_credentials(address)).then_some(list)
    }
}

/// Saves what `connection` said, beside the lists of the others. Whether its models are other ones
/// than before.
pub(super) fn save(dirs: &Dirs, connection: Choice, mut list: ProviderList) -> io::Result<bool> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    list.base_url = without_credentials(&list.base_url);
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut saved = Lists::load(dirs);
    saved.format = FORMAT.to_owned();
    let before = saved
        .lists
        .insert(connection.as_str().to_owned(), list.clone());
    let changed = before.is_none_or(|before| {
        (&before.base_url, &before.models, &before.retired)
            != (&list.base_url, &list.models, &list.retired)
    });
    let text = serde_json::to_vec(&saved).map_err(io::Error::other)?;
    owner_file::replace(&dirs.model_lists_file(), &text)?;
    Ok(changed)
}

/// Keeps the ChatGPT plan's own list, `(id, name)` in OpenAI's order, for the terminal's menu.
pub fn save_chatgpt_plan<'a>(
    dirs: &Dirs,
    address: &str,
    models: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> io::Result<bool> {
    let named = models.into_iter().map(|(id, name)| ListedModel {
        id: id.to_owned(),
        name: Some(name.to_owned()),
        ..ListedModel::default()
    });
    let list = ProviderList {
        base_url: address.to_owned(),
        asked_at: crate::caps::now_unix(),
        models: named.filter_map(checked).collect(),
        retired: Vec::new(),
    };
    save(dirs, Choice::Chatgpt, list)
}

/// What the provider of `connection` at `address` said about its models when it was last asked.
pub fn listed_models(dirs: &Dirs, connection: Choice, address: &str) -> Arc<[ListedModel]> {
    let lists = Lists::load(dirs);
    let list = lists.of(connection, address);
    list.map(|list| list.models.as_slice().into())
        .unwrap_or_default()
}

/// An address as it is saved and compared: a name and password in it are left out, and so is a
/// slash at its end.
fn without_credentials(address: &str) -> String {
    let address = match url::Url::parse(address) {
        Ok(mut url) if !url.username().is_empty() || url.password().is_some() => {
            match (url.set_username(""), url.set_password(None)) {
                (Ok(()), Ok(())) => url.to_string(),
                _ => String::new(),
            }
        }
        _ => address.to_owned(),
    };
    address.trim_end_matches('/').to_owned()
}
