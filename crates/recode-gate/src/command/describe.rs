//! A command as it is shown in a finding.

use super::Arg;
use crate::shell::{Node, Pipeline};

pub(super) fn describe(name: &str, args: &[Arg]) -> String {
    let mut out = name.to_string();
    for arg in args {
        out.push(' ');
        if arg.exact {
            out.push_str(&arg.text);
        } else {
            out.push_str(&arg.text);
            out.push('…');
        }
    }
    clip(&out, 240)
}

pub(super) fn describe_pipeline(pipeline: &Pipeline) -> String {
    let stage = |node: &Node| -> String {
        match node {
            Node::Simple(simple) => simple
                .words
                .iter()
                .map(|word| word.literal().unwrap_or_else(|| "…".to_string()))
                .collect::<Vec<_>>()
                .join(" "),
            Node::Group { .. } => "( … )".to_string(),
        }
    };
    let text = pipeline
        .stages
        .iter()
        .map(stage)
        .collect::<Vec<_>>()
        .join(" | ");
    clip(&text, 240)
}

pub(super) fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
