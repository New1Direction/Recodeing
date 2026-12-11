//! Turning an ACP prompt into the text Recodeing's agent reads.

use agent_client_protocol::v1::schema::{ContentBlock, ResourceLink};
use std::path::{Component, Path, PathBuf};

/// Why a prompt could not be used. Each is the client's mistake, answered as invalid params.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum PromptError {
    #[error("the prompt has no text")]
    Empty,
    #[error(
        "this agent accepts text and resource links only; {0} content was not advertised and is not supported"
    )]
    Unsupported(&'static str),
}

impl recode_core::Coded for PromptError {
    fn code(&self) -> &'static str {
        match self {
            Self::Empty => "prompt_empty",
            Self::Unsupported(_) => "prompt_content_unsupported",
        }
    }
}

/// The prompt as one text. Text blocks are kept as they are. A `file://` link to a file inside
/// `root` becomes an `@path` mention, which the agent reads the same way as one typed in a
/// terminal; any other link becomes a line naming it, and nothing is fetched.
pub(crate) fn prompt_text(blocks: &[ContentBlock], root: &Path) -> Result<String, PromptError> {
    let mut parts = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            ContentBlock::Text(text) => parts.push(text.text.clone()),
            ContentBlock::ResourceLink(link) => parts.push(link_text(link, root)),
            ContentBlock::Image(_) => return Err(PromptError::Unsupported("image")),
            ContentBlock::Audio(_) => return Err(PromptError::Unsupported("audio")),
            ContentBlock::Resource(_) => return Err(PromptError::Unsupported("embedded resource")),
            _ => return Err(PromptError::Unsupported("unknown")),
        }
    }
    let text = parts.join("\n");
    if text.trim().is_empty() {
        return Err(PromptError::Empty);
    }
    Ok(text)
}

fn link_text(link: &ResourceLink, root: &Path) -> String {
    if let Some(relative) = project_file(&link.uri, root) {
        let mention = format!("@{relative}");
        // Only a path the mention reader takes whole becomes a mention; one with spaces or
        // brackets would be read as a shorter, different path.
        if recode_ext::charts::extract_mentions(&mention) == [relative.clone()] {
            return mention;
        }
    }
    let name = link.name.trim();
    if name.is_empty() || name == link.uri {
        format!("[Linked resource: {}]", link.uri)
    } else {
        format!("[Linked resource: {name} <{}>]", link.uri)
    }
}

/// The path of a `file://` URI relative to `root`, when it names something inside it by a plain
/// path (no `..`, no other root).
fn project_file(uri: &str, root: &Path) -> Option<String> {
    let url = url::Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    let path: PathBuf = url.to_file_path().ok()?;
    let relative = path.strip_prefix(root).ok()?;
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let text = relative.to_str()?;
    Some(text.replace(std::path::MAIN_SEPARATOR, "/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{ImageContent, TextContent};

    fn link(name: &str, uri: &str) -> ContentBlock {
        ContentBlock::ResourceLink(ResourceLink::new(name, uri))
    }

    #[test]
    fn text_blocks_are_joined_by_lines() {
        let blocks = [
            ContentBlock::from("Fix the bug"),
            ContentBlock::Text(TextContent::new("in the parser")),
        ];
        assert_eq!(
            prompt_text(&blocks, Path::new("/project")).unwrap(),
            "Fix the bug\nin the parser"
        );
    }

    #[test]
    fn a_link_to_a_project_file_becomes_a_mention() {
        let blocks = [
            ContentBlock::from("Explain"),
            link("lib.rs", "file:///project/src/lib.rs"),
        ];
        assert_eq!(
            prompt_text(&blocks, Path::new("/project")).unwrap(),
            "Explain\n@src/lib.rs"
        );
    }

    #[test]
    fn other_links_become_a_line_naming_them() {
        let root = Path::new("/project");
        let outside = prompt_text(&[link("passwd", "file:///etc/passwd")], root).unwrap();
        assert_eq!(outside, "[Linked resource: passwd <file:///etc/passwd>]");
        let escape = prompt_text(&[link("x", "file:///project/../etc/passwd")], root).unwrap();
        assert!(!escape.starts_with('@'));
        let web = prompt_text(&[link("docs", "https://example.com/docs")], root).unwrap();
        assert_eq!(web, "[Linked resource: docs <https://example.com/docs>]");
        let spaced = prompt_text(&[link("a b", "file:///project/a%20b.txt")], root).unwrap();
        assert!(!spaced.starts_with('@'));
        let root_itself = prompt_text(&[link("", "file:///project")], root).unwrap();
        assert_eq!(root_itself, "[Linked resource: file:///project]");
    }

    #[test]
    fn unadvertised_content_and_empty_prompts_are_refused() {
        let root = Path::new("/project");
        let image = ContentBlock::Image(ImageContent::new("AAAA", "image/png"));
        assert_eq!(
            prompt_text(&[image], root),
            Err(PromptError::Unsupported("image"))
        );
        assert_eq!(prompt_text(&[], root), Err(PromptError::Empty));
        assert_eq!(
            prompt_text(&[ContentBlock::from("  \n")], root),
            Err(PromptError::Empty)
        );
    }
}
