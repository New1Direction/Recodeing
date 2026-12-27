//! Brace lists: `{rm,-rf,/}` is three words.

use crate::shell::{Seg, Word};

/// Expand brace lists in the words of a command before it is named, as the shell does:
/// `{rm,-rf,/}` is three words. Only words made of plain text are expanded; file operands
/// with variables in them have their lists expanded where they are read.
pub(super) fn brace_words(words: &[Word]) -> Vec<Word> {
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        let mut chars: Vec<(char, bool)> = Vec::new();
        let mut plain = true;
        for seg in &word.segs {
            match seg {
                Seg::Lit { text, quoted } => chars.extend(text.chars().map(|c| (c, !quoted))),
                _ => plain = false,
            }
        }
        let listed = plain && chars.iter().any(|(c, live)| *live && *c == ',');
        let variants = if listed {
            expand_braces(&chars)
        } else {
            Vec::new()
        };
        if variants.len() < 2 {
            out.push(word.clone());
            continue;
        }
        for variant in variants {
            if variant.is_empty() {
                // An empty choice (`{a,}`) leaves no word behind.
                continue;
            }
            let mut expanded = Word::default();
            // The shell expands `~` after braces, so a choice may still start with one.
            let home = variant[0] == ('~', true) && variant.get(1).is_none_or(|(c, _)| *c == '/');
            if home {
                expanded.segs.push(Seg::Tilde);
            }
            for (c, live) in &variant[usize::from(home)..] {
                match expanded.segs.last_mut() {
                    Some(Seg::Lit { text, quoted }) if *quoted != *live => text.push(*c),
                    _ => expanded.segs.push(Seg::Lit {
                        text: c.to_string(),
                        quoted: !live,
                    }),
                }
            }
            out.push(expanded);
        }
    }
    out
}

/// Expand unquoted `{a,b}` lists. At most 64 results; past that, or when the word is too
/// tangled to expand within a fixed amount of work, the word is returned as it is.
pub(super) fn expand_braces(chars: &[(char, bool)]) -> Vec<Vec<(char, bool)>> {
    let mut budget = 256usize;
    expand_braces_within(chars, &mut budget)
}

fn expand_braces_within(chars: &[(char, bool)], budget: &mut usize) -> Vec<Vec<(char, bool)>> {
    const LIMIT: usize = 64;
    let literal = || vec![chars.to_vec()];
    if *budget == 0 {
        return literal();
    }
    *budget -= 1;
    let Some(open) = chars.iter().position(|(c, live)| *live && *c == '{') else {
        return literal();
    };
    // Find the matching close and the top-level commas.
    let mut depth = 0usize;
    let mut commas = Vec::new();
    let mut close = None;
    for (index, (c, live)) in chars.iter().enumerate().skip(open) {
        if !*live {
            continue;
        }
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(index);
                    break;
                }
            }
            ',' if depth == 1 => commas.push(index),
            _ => {}
        }
    }
    let (Some(close), false) = (close, commas.is_empty()) else {
        // Not a list (`{}` as used by find and xargs, or an unclosed brace): keep it literally,
        // but still expand anything after it.
        let mut head = chars[..=open].to_vec();
        head[open].1 = false;
        return expand_braces_within(&chars[open + 1..], budget)
            .into_iter()
            .map(|tail| [head.clone(), tail].concat())
            .collect();
    };
    let mut bounds = vec![open];
    bounds.extend(commas);
    bounds.push(close);
    let mut out = Vec::new();
    for pair in bounds.windows(2) {
        let choice = &chars[pair[0] + 1..pair[1]];
        let variant: Vec<(char, bool)> = [&chars[..open], choice, &chars[close + 1..]].concat();
        for expanded in expand_braces_within(&variant, budget) {
            if out.len() >= LIMIT {
                return literal();
            }
            out.push(expanded);
        }
    }
    out
}
