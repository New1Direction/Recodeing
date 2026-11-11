//! Names the model sees for MCP tools: `mcp__<server>__<tool>`.
//!
//! Server and tool names come from settings and from servers, and may hold anything. A tool name
//! the model sees must match `^[a-zA-Z0-9_-]{1,64}$` ([`recode_core::tool::valid_tool_name`]). So
//! each name is sanitized, and where that makes two tools collide, or makes a name too long, a
//! short hash of the original names is appended. The mapping back is kept by the caller.
//!
//! The result depends only on the set of `(server, tool)` pairs, never on the order they arrive
//! in, so a name is stable from one run to the next for as long as the set of tools is.
//!
//! ## Limits
//!
//! A suffix appears only when it is needed, so a name can change when the set of tools does: if
//! a server adds `a_b` next to an existing `a.b`, the tool that was `mcp__s__a_b` becomes
//! `mcp__s__a_b_<hash>`. A take that recorded the old name will find it gone. Two tools with the
//! same server name and the same tool name cannot be told apart at all and are both left out.

use recode_core::tool::valid_tool_name;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Longest tool name every provider accepts.
pub const MAX_TOOL_NAME: usize = 64;
/// Prefix of every MCP tool name.
pub const PREFIX: &str = "mcp__";
/// Separator between the server part and the tool part.
pub const SEPARATOR: &str = "__";

const HASH_CHARS: usize = 8;
const LONG_HASH_CHARS: usize = 16;
/// Characters of a too-long server name kept before the tool part is given the rest.
const SERVER_FLOOR: usize = 20;

/// Replace every character a tool name may not hold with `_`. An empty name becomes `_`.
pub fn sanitize(name: &str) -> String {
    if name.is_empty() {
        return "_".to_string();
    }
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The name a tool gets when nothing collides and it fits: `mcp__<server>__<tool>` with both
/// parts sanitized. May be longer than [`MAX_TOOL_NAME`]; [`assign`] deals with that.
pub fn plain_name(server: &str, tool: &str) -> String {
    format!("{PREFIX}{}{SEPARATOR}{}", sanitize(server), sanitize(tool))
}

fn hash_hex(server: &str, tool: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update((server.len() as u64).to_be_bytes());
    hasher.update(server.as_bytes());
    hasher.update(tool.as_bytes());
    hex::encode(hasher.finalize())
}

/// `mcp__<server>__<tool>_<hash>`, cut to fit in [`MAX_TOOL_NAME`].
fn suffixed_name(server: &str, tool: &str, hash_chars: usize) -> String {
    let hash = &hash_hex(server, tool)[..hash_chars];
    let server_part = sanitize(server);
    let tool_part = sanitize(tool);
    // Everything here is ASCII after `sanitize`, so byte lengths are character counts and any
    // index is a character boundary.
    let budget = MAX_TOOL_NAME - PREFIX.len() - SEPARATOR.len() - 1 - hash_chars;
    let (server_keep, tool_keep) = if server_part.len() + tool_part.len() <= budget {
        (server_part.len(), tool_part.len())
    } else {
        let floor = SERVER_FLOOR.min(budget / 2);
        let server_keep = server_part
            .len()
            .min(budget.saturating_sub(tool_part.len()).max(floor));
        (server_keep, tool_part.len().min(budget - server_keep))
    };
    format!(
        "{PREFIX}{}{SEPARATOR}{}_{hash}",
        &server_part[..server_keep],
        &tool_part[..tool_keep]
    )
}

/// Give every `(server, tool)` pair its public name.
///
/// Returns one name per input pair, in the same order. `None` means no usable name could be
/// made, which takes two tools whose names collide even with a 16-character hash; the caller
/// leaves such a tool out and says so.
///
/// Rules, in order:
/// 1. `mcp__<server>__<tool>`, sanitized, when it fits and no other pair produces the same text.
/// 2. Otherwise the same with `_<8 hex>` appended, shortened to fit. Every pair in a colliding
///    group gets the suffix, so which one "came first" never matters.
/// 3. If that still collides, 16 hex characters instead of 8.
pub fn assign(pairs: &[(String, String)]) -> Vec<Option<String>> {
    let mut names: Vec<Option<String>> = Vec::with_capacity(pairs.len());
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (server, tool) in pairs {
        *counts.entry(plain_name(server, tool)).or_default() += 1;
    }
    for (server, tool) in pairs {
        let plain = plain_name(server, tool);
        let alone = counts.get(&plain).copied().unwrap_or(0) == 1;
        names.push(Some(if alone && valid_tool_name(&plain) {
            plain
        } else {
            suffixed_name(server, tool, HASH_CHARS)
        }));
    }

    // A suffixed name can still equal another name: two cut-down names with the same 32-bit
    // hash, or a suffixed name that is exactly some other tool's plain name. Lengthen the hash
    // for every pair involved, then give up on whatever is still not unique.
    for hash_chars in [LONG_HASH_CHARS, 0] {
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for name in names.iter().flatten() {
            *seen.entry(name.as_str()).or_default() += 1;
        }
        let clashing: Vec<usize> = names
            .iter()
            .enumerate()
            .filter(|(_, name)| {
                name.as_deref()
                    .is_some_and(|name| seen.get(name).copied().unwrap_or(0) > 1)
            })
            .map(|(index, _)| index)
            .collect();
        if clashing.is_empty() {
            break;
        }
        for index in clashing {
            let (server, tool) = &pairs[index];
            names[index] = (hash_chars > 0).then(|| suffixed_name(server, tool, hash_chars));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(s, t)| (s.to_string(), t.to_string()))
            .collect()
    }

    fn assigned(items: &[(&str, &str)]) -> Vec<String> {
        assign(&pairs(items))
            .into_iter()
            .map(|name| name.expect("a name"))
            .collect()
    }

    #[test]
    fn ordinary_names_pass_through() {
        assert_eq!(
            assigned(&[("github", "issue-read"), ("files", "read_file")]),
            ["mcp__github__issue-read", "mcp__files__read_file"]
        );
    }

    #[test]
    fn other_characters_become_underscores() {
        assert_eq!(sanitize("my server.v2"), "my_server_v2");
        assert_eq!(sanitize("naïve/tool"), "na_ve_tool");
        assert_eq!(sanitize(""), "_");
        assert_eq!(
            assigned(&[("my server", "files.read")]),
            ["mcp__my_server__files_read"]
        );
    }

    #[test]
    fn every_assigned_name_is_a_valid_tool_name() {
        let long_tool = "t".repeat(200);
        let long_server = "s".repeat(200);
        let items = [
            ("a", "b"),
            ("weird server!", "tool with spaces"),
            ("a", long_tool.as_str()),
            (long_server.as_str(), "x"),
            (long_server.as_str(), long_tool.as_str()),
            ("", ""),
            ("日本語", "ツール"),
        ];
        for name in assigned(&items) {
            assert!(valid_tool_name(&name), "{name}");
            assert!(name.starts_with(PREFIX), "{name}");
        }
    }

    #[test]
    fn tools_that_sanitize_to_the_same_text_all_get_a_suffix() {
        let names = assigned(&[("srv", "a.b"), ("srv", "a_b"), ("srv", "other")]);
        assert_ne!(names[0], names[1]);
        assert!(names[0].starts_with("mcp__srv__a_b_"), "{}", names[0]);
        assert!(names[1].starts_with("mcp__srv__a_b_"), "{}", names[1]);
        assert_eq!(names[0].len(), "mcp__srv__a_b_".len() + 8);
        assert_eq!(
            names[2], "mcp__srv__other",
            "bystanders keep their plain name"
        );
    }

    #[test]
    fn the_double_underscore_ambiguity_is_a_collision_too() {
        // ("a", "b__c") and ("a__b", "c") both read `mcp__a__b__c`.
        let names = assigned(&[("a", "b__c"), ("a__b", "c")]);
        assert_ne!(names[0], names[1]);
        assert!(names.iter().all(|n| n.starts_with("mcp__a__b__c_")));
    }

    #[test]
    fn long_names_are_cut_and_suffixed_and_stay_distinct() {
        let first = format!("{}1", "x".repeat(90));
        let second = format!("{}2", "x".repeat(90));
        let names = assigned(&[("server", &first), ("server", &second)]);
        assert_eq!(names[0].len(), MAX_TOOL_NAME);
        assert_eq!(names[1].len(), MAX_TOOL_NAME);
        assert_ne!(
            names[0], names[1],
            "the hash tells apart names that share a prefix"
        );
        assert!(names[0].starts_with("mcp__server__xxxx"));
    }

    #[test]
    fn a_long_server_name_still_leaves_room_for_the_tool() {
        let server = "s".repeat(100);
        let names = assigned(&[(server.as_str(), "read_file")]);
        assert!(names[0].len() <= MAX_TOOL_NAME);
        assert!(names[0].contains("__read_file_"), "{}", names[0]);
    }

    #[test]
    fn names_do_not_depend_on_order() {
        let forward = [("srv", "a.b"), ("srv", "a_b"), ("srv", "plain"), ("z", "q")];
        let mut backward = forward;
        backward.reverse();
        let mut one: Vec<(String, String)> = pairs(&forward)
            .into_iter()
            .zip(assigned(&forward))
            .map(|((s, t), name)| (format!("{s}/{t}"), name))
            .collect();
        let mut two: Vec<(String, String)> = pairs(&backward)
            .into_iter()
            .zip(assigned(&backward))
            .map(|((s, t), name)| (format!("{s}/{t}"), name))
            .collect();
        one.sort();
        two.sort();
        assert_eq!(one, two);
    }

    #[test]
    fn names_are_the_same_on_every_run() {
        // Frozen values: a change here renames tools in every existing take.
        assert_eq!(
            assigned(&[("srv", "a.b"), ("srv", "a_b")]),
            ["mcp__srv__a_b_11e28d89", "mcp__srv__a_b_a60f87bf"]
        );
    }

    #[test]
    fn a_suffixed_name_that_hits_a_plain_name_is_lengthened() {
        // Make a plain name that equals what another tool's suffixed name will be.
        let suffixed = suffixed_name("srv", "a.b", HASH_CHARS);
        let squatter = suffixed.strip_prefix("mcp__srv__").unwrap().to_string();
        let names = assigned(&[("srv", "a.b"), ("srv", "a_b"), ("srv", &squatter)]);
        let unique: std::collections::BTreeSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), 3, "{names:?}");
        assert!(names.iter().all(|n| valid_tool_name(n)));
    }

    #[test]
    fn identical_pairs_cannot_be_told_apart_and_are_dropped() {
        let names = assign(&pairs(&[("srv", "dup"), ("srv", "dup"), ("srv", "fine")]));
        assert_eq!(names[0], None);
        assert_eq!(names[1], None);
        assert_eq!(names[2].as_deref(), Some("mcp__srv__fine"));
    }
}
