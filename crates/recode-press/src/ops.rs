//! The JSON operations behind the tools: one entry point every host (the agent, the MCP server,
//! the CLI) calls with a tool name and its input. Errors are written for the model that reads
//! them, and no result or error ever carries the gallery token.

use crate::edit::{Edit, EditRequest};
use crate::files::{self, MAX_FILES, MAX_PUBLISH_BYTES};
use crate::read::ListFilter;
use crate::{Kind, NewFile, Press, PressError, PressingId, PublishRequest, Published, csp};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const DEFAULT_READ_LINES: usize = 2000;
const DEFAULT_LIST: usize = 50;

/// A tool error, as the model reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpError(pub String);

impl From<PressError> for OpError {
    fn from(error: PressError) -> Self {
        OpError(error.to_string())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileInput {
    #[serde(rename = "as")]
    served_as: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishInput {
    id: Option<String>,
    base_version: Option<u32>,
    title: Option<String>,
    icon: Option<String>,
    kind: Option<String>,
    label: Option<String>,
    content: Option<String>,
    files: Option<Vec<FileInput>>,
    remove: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditInput {
    id: String,
    base_version: u32,
    edits: Vec<EditItem>,
    path: Option<String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditItem {
    old_text: String,
    new_text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadInput {
    id: String,
    version: Option<u32>,
    path: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListInput {
    query: Option<String>,
    kind: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdInput {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoInput {}

/// Run tool `name` with `input` on behalf of `author` (shown on the versions it makes).
pub fn call(press: &Press, name: &str, input: Value, author: &str) -> Result<Value, OpError> {
    match name {
        "publish_pressing" => publish(press, parse(name, input)?, author),
        "edit_pressing" => edit(press, parse(name, input)?, author),
        "read_pressing" => read(press, parse(name, input)?),
        "list_pressings" => list(press, parse(name, input)?),
        "get_pressing" => get(press, parse(name, input)?),
        "delete_pressing" => {
            let input: IdInput = parse(name, input)?;
            press.request_delete(&PressingId::parse(&input.id)?, author)?;
            Ok(json!({
                "requested": true,
                "note": "The person confirms or keeps it in the Pressings gallery.",
            }))
        }
        "pressing_guide" => {
            let _: NoInput = parse(name, input)?;
            Ok(json!({ "text": csp::guide_text() }))
        }
        other => Err(OpError(format!(
            "there is no Pressings tool named {other:?}"
        ))),
    }
}

fn parse<T: DeserializeOwned>(name: &str, input: Value) -> Result<T, OpError> {
    let input = if input.is_null() { json!({}) } else { input };
    serde_json::from_value(input).map_err(|e| OpError(format!("{name}: {e}")))
}

fn publish(press: &Press, input: PublishInput, author: &str) -> Result<Value, OpError> {
    let files = match (input.content, input.files) {
        (Some(_), Some(_)) => {
            return Err(OpError("give content or files, not both".into()));
        }
        (Some(content), None) => vec![NewFile {
            path: files::INDEX.into(),
            bytes: content.into_bytes(),
        }],
        (None, Some(list)) => read_files(press.dir(), &list)?,
        (None, None) => Vec::new(),
    };
    let id = input.id.as_deref().map(PressingId::parse).transpose()?;
    let published = press.publish(PublishRequest {
        id,
        base_version: input.base_version,
        title: input.title,
        icon: input.icon,
        kind: input
            .kind
            .as_deref()
            .map(Kind::parse)
            .transpose()?
            .unwrap_or_default(),
        label: input.label.unwrap_or_default(),
        author: author.to_owned(),
        files,
        remove: input.remove.unwrap_or_default(),
    })?;
    Ok(result(press, &published))
}

/// Read each file an agent named. Every path, size and limit is checked from the file system's
/// metadata before any file is read, so a publish over the limits costs no memory. Paths must be
/// absolute, and none may lie in Recodeing's data folder (its keys, history and the gallery
/// token) or look like it holds secrets.
fn read_files(dir: &Path, list: &[FileInput]) -> Result<Vec<NewFile>, OpError> {
    if list.len() > MAX_FILES {
        return Err(OpError(format!(
            "{} files; the limit is {MAX_FILES} per publish",
            list.len()
        )));
    }
    let own = dir.canonicalize().map_err(PressError::from)?;
    let mut found = Vec::with_capacity(list.len());
    let mut total = 0_u64;
    for (n, file) in list.iter().enumerate() {
        let (real, size) = check_file(n, file, &own)?;
        total += size;
        found.push(real);
    }
    if total > MAX_PUBLISH_BYTES as u64 {
        return Err(OpError(format!(
            "{total} bytes in one publish; the limit is {MAX_PUBLISH_BYTES}"
        )));
    }
    // A copy of the token elsewhere passes the folder check, so the bytes are checked too.
    let token = gallery_token_to_check(dir)?;
    list.iter()
        .zip(found)
        .enumerate()
        .map(|(n, (file, real))| {
            let bytes = std::fs::read(&real)
                .map_err(|e| OpError(format!("files[{n}].path: cannot read {}: {e}", file.path)))?;
            if token
                .as_deref()
                .is_some_and(|token| holds(&bytes, token.as_bytes()))
            {
                return Err(OpError(format!(
                    "files[{n}] holds the Pressings gallery token, which is never published"
                )));
            }
            Ok(NewFile {
                path: file.served_as.clone(),
                bytes,
            })
        })
        .collect()
}

/// The gallery token the files are checked against: none when no server has made one yet. A
/// token file that exists but cannot be read refuses the publish, since the check would be off.
fn gallery_token_to_check(dir: &Path) -> Result<Option<String>, OpError> {
    match std::fs::read_to_string(dir.join("gallery.token")) {
        Ok(text) => Ok(Some(text.trim().to_owned()).filter(|text| !text.is_empty())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(OpError(format!(
            "cannot read the Pressings gallery token to check the files against it ({e}); \
             nothing was published"
        ))),
    }
}

/// Where `files[n]` really is and how big it is, or why it may not be published. `own` is the
/// Pressings folder; its parent is Recodeing's data folder.
fn check_file(n: usize, file: &FileInput, own: &Path) -> Result<(PathBuf, u64), OpError> {
    let path = Path::new(&file.path);
    if !path.is_absolute() {
        return Err(OpError(format!(
            "files[{n}].path must be an absolute path on this machine, not {:?}",
            file.path
        )));
    }
    let cannot =
        |e: std::io::Error| OpError(format!("files[{n}].path: cannot read {}: {e}", file.path));
    let real = path.canonicalize().map_err(cannot)?;
    if real.starts_with(own) {
        return Err(OpError(format!(
            "files[{n}].path is inside the Pressings folder, which pages cannot read from"
        )));
    }
    if own.parent().is_some_and(|data| real.starts_with(data)) {
        return Err(OpError(format!(
            "files[{n}].path is inside Recodeing's data folder, which holds its keys and history; \
             pages cannot read from it"
        )));
    }
    if let Some(name) = real
        .components()
        .map(|part| part.as_os_str())
        .find(|name| recode_core::paths::sensitive_project_component(name))
    {
        return Err(OpError(format!(
            "files[{n}].path looks like it holds secrets ({}); such files are never published",
            name.to_string_lossy()
        )));
    }
    let meta = std::fs::metadata(&real).map_err(cannot)?;
    if !meta.is_file() {
        return Err(OpError(format!(
            "files[{n}].path is not a file: {}",
            file.path
        )));
    }
    let limit = files::size_limit(&file.served_as);
    if meta.len() > limit as u64 {
        return Err(OpError(format!(
            "{} is {} bytes; the limit is {limit}",
            file.served_as,
            meta.len()
        )));
    }
    Ok((real, meta.len()))
}

fn holds(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

fn edit(press: &Press, input: EditInput, author: &str) -> Result<Value, OpError> {
    let published = press.edit(EditRequest {
        id: PressingId::parse(&input.id)?,
        base_version: input.base_version,
        path: input.path.unwrap_or_else(|| files::INDEX.into()),
        edits: input
            .edits
            .into_iter()
            .map(|e| Edit {
                old_text: e.old_text,
                new_text: e.new_text,
            })
            .collect(),
        label: input.label.unwrap_or_default(),
        author: author.to_owned(),
    })?;
    Ok(result(press, &published))
}

fn read(press: &Press, input: ReadInput) -> Result<Value, OpError> {
    let part = press.read_text(
        &PressingId::parse(&input.id)?,
        input.version,
        input.path.as_deref().unwrap_or(files::INDEX),
        input.offset.unwrap_or(1),
        input.limit.unwrap_or(DEFAULT_READ_LINES),
    )?;
    Ok(json!(part))
}

fn list(press: &Press, input: ListInput) -> Result<Value, OpError> {
    let filter = ListFilter {
        query: input.query,
        kind: input.kind.as_deref().map(Kind::parse).transpose()?,
        deleted: false,
        limit: input.limit.unwrap_or(DEFAULT_LIST),
    };
    let pressings: Vec<Value> = press
        .list(&filter)?
        .into_iter()
        .map(|summary| {
            let url = urls(press.dir(), &summary.id, summary.version);
            let mut value = json!(summary);
            value["url"] = url;
            value
        })
        .collect();
    Ok(json!({ "pressings": pressings }))
}

fn get(press: &Press, input: IdInput) -> Result<Value, OpError> {
    let id = PressingId::parse(&input.id)?;
    let detail = press.get(&id)?;
    let url = urls(press.dir(), &id, detail.summary.version);
    let mut value = json!(detail);
    value["url"] = url;
    Ok(value)
}

fn result(press: &Press, published: &Published) -> Value {
    let url = urls(press.dir(), &published.id, published.version);
    let note = if url["local"].is_null() {
        "Published, private to this Mac. The person sees it in the Pressings gallery."
    } else {
        "Published, private to this Mac. The person sees it in the Pressings gallery; url.local opens this version in a browser on this Mac."
    };
    json!({
        "id": published.id,
        "version": published.version,
        "title": published.title,
        "files": published.files,
        "url": url,
        "note": note,
    })
}

/// The links to one version. The tailnet link comes in a later slice.
fn urls(dir: &Path, id: &PressingId, version: u32) -> Value {
    let local = crate::instance::saved_port(dir)
        .map(|port| format!("http://127.0.0.1:{port}/p/{id}/v/{version}/"));
    json!({ "local": local, "tailnet": null })
}
