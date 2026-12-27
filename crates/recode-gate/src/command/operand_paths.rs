//! The paths a command line names, for the rule that keeps commands from reading secrets.

use crate::shell::{self, Node, Pipeline, Seg, Word};
use std::path::Path;

/// Extract candidate file/path operands and input-redirect targets from `command` so Stage 2
/// can deny secret reads performed via shell commands when `gate.deny_secret_reads` is set.
pub fn command_operand_paths(command: &str, home: &Path) -> Vec<String> {
    let script = shell::parse(command);
    let mut out = Vec::new();
    collect_operand_paths(&script.pipelines, home, &mut out, 0);
    out
}

fn collect_operand_paths(pipelines: &[Pipeline], home: &Path, out: &mut Vec<String>, depth: usize) {
    if depth > 16 {
        return;
    }
    let push_word = |word: &Word, out: &mut Vec<String>| {
        for sub in word.substs() {
            let sub_script = shell::parse(sub);
            collect_operand_paths(&sub_script.pipelines, home, out, depth + 1);
        }
        let mut text = String::new();
        for seg in &word.segs {
            match seg {
                Seg::Lit { text: lit, .. } => text.push_str(lit),
                Seg::Tilde => text.push_str(&home.to_string_lossy()),
                Seg::Var(name) if name == "HOME" => text.push_str(&home.to_string_lossy()),
                Seg::Var(_) | Seg::Subst(_) | Seg::Opaque(_) => return,
            }
        }
        if text.is_empty() {
            return;
        }
        if let Some((_, rhs)) = text.split_once('=')
            && !rhs.is_empty()
        {
            out.push(rhs.to_string());
        }
        if !text.starts_with('-') {
            out.push(text);
        }
    };

    for pipeline in pipelines {
        for node in &pipeline.stages {
            match node {
                Node::Simple(simple) => {
                    for redirect in &simple.redirects {
                        if let Some(doc) = &redirect.heredoc {
                            for sub in shell::substitutions_in(&doc.body) {
                                let sub_script = shell::parse(&sub);
                                collect_operand_paths(&sub_script.pipelines, home, out, depth + 1);
                            }
                        } else {
                            push_word(&redirect.target, out);
                        }
                    }
                    for word in &simple.words {
                        push_word(word, out);
                    }
                }
                Node::Group { body, redirects } => {
                    for redirect in redirects {
                        push_word(&redirect.target, out);
                    }
                    collect_operand_paths(body, home, out, depth + 1);
                }
            }
        }
    }
}
