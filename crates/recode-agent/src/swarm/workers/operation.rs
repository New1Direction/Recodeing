//! What a worker can be asked to do, and the arguments it takes.

use super::Capability;
use recode_core::ToolCall;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use std::path::{Component, Path};

fn current_dir() -> String {
    ".".into()
}
fn default_matches() -> u32 {
    20
}

// An omitted query is valid, but an explicit null must not disappear in older batch formats.
fn non_null_query<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

/// The complete allowlist of operations in this first worker implementation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    ListFiles {
        #[serde(default = "current_dir")]
        path: String,
    },
    ReadFile {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line_byte_offset: Option<u32>,
    },
    SearchCode {
        #[serde(default = "current_dir")]
        path: String,
        pattern: String,
        #[serde(default)]
        literal: bool,
        #[serde(default = "default_matches")]
        max_results: u32,
    },
    FindFiles {
        #[serde(default = "current_dir")]
        path: String,
        glob: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(
            default,
            deserialize_with = "non_null_query",
            skip_serializing_if = "Option::is_none"
        )]
        query: Option<String>,
    },
}

impl Operation {
    pub(super) fn capability(&self) -> Capability {
        match self {
            Self::ListFiles { .. } => Capability::ListFiles,
            Self::ReadFile { .. } => Capability::ReadFile,
            Self::SearchCode { .. } => Capability::SearchCode,
            Self::FindFiles { query: Some(_), .. } => Capability::FindFilesFuzzy,
            Self::FindFiles { query: None, .. } => Capability::FindFiles,
        }
    }

    pub(super) fn path(&self) -> &str {
        match self {
            Self::ListFiles { path }
            | Self::ReadFile { path, .. }
            | Self::SearchCode { path, .. }
            | Self::FindFiles { path, .. } => path,
        }
    }

    pub(crate) fn uses_fuzzy_find(&self) -> bool {
        matches!(self, Self::FindFiles { query: Some(_), .. })
    }

    pub(super) fn valid(&self) -> bool {
        let value = self.path();
        let path = Path::new(value);
        if value.is_empty()
            || value.len() > 1024
            || value.chars().any(char::is_control)
            || path.is_absolute()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return false;
        }
        if let Self::SearchCode {
            pattern,
            max_results,
            ..
        } = self
            && (pattern.is_empty()
                || pattern.len() > 4096
                || pattern.contains('\0')
                || !(1..=100).contains(max_results))
        {
            return false;
        }
        if let Self::ReadFile {
            offset,
            limit,
            line_byte_offset,
            ..
        } = self
            && (offset.is_some_and(|value| !(1..=262_145).contains(&value))
                || limit.is_some_and(|value| !(1..=2_000).contains(&value))
                || line_byte_offset.is_some_and(|value| value > 8 * 1024 * 1024)
                || (line_byte_offset.is_some() && (offset.is_none() || *limit != Some(1))))
        {
            return false;
        }
        if let Self::FindFiles {
            glob, limit, query, ..
        } = self
            && (glob.is_empty()
                || glob.len() > 1024
                || glob.chars().any(char::is_control)
                || glob.starts_with('/')
                || glob.split('/').any(|part| part == "..")
                || limit.is_some_and(|value| !(1..=1000).contains(&value))
                || query.as_ref().is_some_and(|value| {
                    value.trim().is_empty()
                        || value.len() > recode_ffi::FUZZY_MAX_QUERY_BYTES
                        || value.chars().any(char::is_control)
                }))
        {
            return false;
        }
        true
    }

    pub(super) fn tool_call(&self, id: &str) -> ToolCall {
        let (name, input) = match self {
            Self::ListFiles { path } => ("list_files", json!({"path":path})),
            Self::ReadFile {
                path,
                offset,
                limit,
                line_byte_offset,
            } => {
                let mut input = json!({"path":path});
                if let Some(offset) = offset {
                    input["offset"] = json!(offset);
                }
                if let Some(limit) = limit {
                    input["limit"] = json!(limit);
                }
                if let Some(position) = line_byte_offset {
                    input["line_byte_offset"] = json!(position);
                }
                ("read_file", input)
            }
            Self::SearchCode {
                path,
                pattern,
                literal,
                max_results,
            } => (
                "search_code",
                json!({"path":path,"pattern":pattern,"literal":literal,"max_results":max_results}),
            ),
            Self::FindFiles {
                path,
                glob,
                limit,
                query,
            } => {
                let mut input = json!({"path":path,"glob":glob});
                if let Some(limit) = limit {
                    input["limit"] = json!(limit);
                }
                if let Some(query) = query {
                    input["query"] = json!(query);
                }
                ("find_files", input)
            }
        };
        ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        }
    }
}
