//! The text that `echo` and `printf` print, for the commands that run it.

/// `-n`, `-e`, `-E` and their combinations, as `echo` takes them.
pub(super) fn is_echo_flag(text: &str) -> bool {
    text.len() > 1 && text.starts_with('-') && text[1..].chars().all(|c| "neE".contains(c))
}

/// Decode backslash escapes the way `echo -e` and `printf` do. With `stop_at_c`, `\c` ends the
/// output, as in `%b`. An escape this does not know is kept as written.
pub(super) fn unescape(text: &str, stop_at_c: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        index += 1;
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(escape) = chars.get(index).copied() else {
            out.push('\\');
            break;
        };
        index += 1;
        let number = |radix: u32, max: usize, index: &mut usize| {
            let mut value = 0u32;
            let mut digits = 0;
            while digits < max
                && let Some(digit) = chars.get(*index).and_then(|c| c.to_digit(radix))
            {
                value = value.saturating_mul(radix).saturating_add(digit);
                *index += 1;
                digits += 1;
            }
            (digits > 0).then(|| char::from_u32(value)).flatten()
        };
        match escape {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'a' => out.push('\u{7}'),
            'b' => out.push('\u{8}'),
            'e' | 'E' => out.push('\u{1b}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            '\\' => out.push('\\'),
            'c' if stop_at_c => break,
            'x' => out.extend(number(16, 2, &mut index)),
            '0' => out.extend(number(8, 3, &mut index)),
            '1'..='7' => {
                index -= 1;
                out.extend(number(8, 3, &mut index));
            }
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// What `printf FORMAT OPERANDS..` prints, for formats made of text, escapes, `%s`, `%b` and
/// `%%`. The format is used again while operands remain, as `printf` does. `None` for anything
/// else (`%d`, widths, `%q`): the output is then not known.
pub(super) fn render_printf(format: &str, operands: &[&str]) -> Option<String> {
    #[derive(Clone, Copy)]
    enum Piece<'a> {
        Text(&'a str),
        Plain,
        Escaped,
    }
    let mut pieces: Vec<Piece<'_>> = Vec::new();
    let mut rest = format;
    while let Some(at) = rest.find('%') {
        if at > 0 {
            pieces.push(Piece::Text(&rest[..at]));
        }
        let directive = rest[at + 1..].chars().next()?;
        pieces.push(match directive {
            '%' => Piece::Text("%"),
            's' => Piece::Plain,
            'b' => Piece::Escaped,
            _ => return None,
        });
        rest = &rest[at + 2..];
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest));
    }
    let takes = pieces
        .iter()
        .filter(|piece| !matches!(piece, Piece::Text(_)))
        .count();
    let mut out = String::new();
    let mut operands = operands.iter();
    loop {
        for piece in &pieces {
            match piece {
                Piece::Text(text) => out.push_str(&unescape(text, false)),
                Piece::Plain => out.push_str(operands.next().copied().unwrap_or("")),
                Piece::Escaped => {
                    out.push_str(&unescape(operands.next().copied().unwrap_or(""), true))
                }
            }
        }
        if takes == 0 || operands.as_slice().is_empty() {
            break;
        }
    }
    Some(out)
}
