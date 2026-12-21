//! Whether a `sed` command line only prints.
//!
//! `sed` can write a file (the `w` command and the `w` flag of `s`) and run a program (the `e`
//! command and the `e` flag of `s`). A script is accepted here only when all of it reads as
//! commands that do neither: print, delete, quit, the hold-space commands, `s` and `y`. A
//! command this reader does not know is asked about, and so is a script where GNU, BSD and
//! BusyBox `sed` do not agree on where a pattern ends: a delimiter or a backslash inside
//! `[...]`, a line break, or a character outside ASCII. What one of them reads as text, another
//! could read as the `e` flag.

/// Commands that take no argument and change only what is printed.
const PRINT_COMMANDS: &str = "pdq=nNPDgGhHx";

/// Delimiters accepted for `s` and `y`. None of them means anything else to this reader.
const DELIMITERS: &str = "/|#,:@%";

/// Flags of `s` that change which matches are replaced or printed.
const SUBSTITUTE_FLAGS: &str = "gpiI0123456789";

/// Whether `sed` with these arguments only prints: the options `-n`, `-E`, `-r` and `-e`, and
/// scripts that pass [`script_only_prints`].
pub(super) fn only_prints(args: &[&str]) -> bool {
    let mut scripts: Vec<&str> = Vec::new();
    let mut operands: Vec<&str> = Vec::new();
    let mut index = 0;
    while let Some(&arg) = args.get(index) {
        index += 1;
        if arg == "--" {
            operands.extend(args[index..].iter().copied());
            break;
        }
        if let Some(script) = arg.strip_prefix("--expression=") {
            scripts.push(script);
        } else if matches!(arg, "--quiet" | "--silent" | "--regexp-extended") {
        } else if let Some(cluster) = arg
            .strip_prefix('-')
            .filter(|c| !c.is_empty() && !c.starts_with('-'))
        {
            let (flags, takes_script) = match cluster.strip_suffix('e') {
                Some(flags) => (flags, true),
                None => (cluster, false),
            };
            if !flags.chars().all(|c| matches!(c, 'n' | 'E' | 'r')) {
                return false;
            }
            if takes_script {
                let Some(&script) = args.get(index) else {
                    return false;
                };
                scripts.push(script);
                index += 1;
            }
        } else if arg.starts_with("--") {
            return false;
        } else {
            operands.push(arg);
        }
    }
    if scripts.is_empty() {
        let Some(&script) = operands.first() else {
            return false;
        };
        scripts.push(script);
    }
    scripts.iter().all(|script| script_only_prints(script))
}

/// Whether every command in the script is one this reader knows and that only prints.
fn script_only_prints(script: &str) -> bool {
    // A line break ends a command for some `sed`s and not others. In a multi-byte locale a
    // byte of a non-ASCII character can pair with the byte after it, such as a delimiter.
    if !script.is_ascii() || script.chars().any(char::is_control) {
        return false;
    }
    let mut rest = script;
    loop {
        rest = rest.trim_start_matches([' ', ';', '}']);
        if rest.is_empty() {
            return true;
        }
        match after_command(rest) {
            Some(after) => rest = after,
            None => return false,
        }
    }
}

/// What follows one command and the addresses in front of it. `None` for a command this reader
/// does not know.
fn after_command(rest: &str) -> Option<&str> {
    let rest = after_addresses(rest)?.trim_start_matches(' ');
    let rest = rest.strip_prefix('!').unwrap_or(rest);
    let mut chars = rest.trim_start_matches(' ').chars();
    let command = chars.next()?;
    let rest = chars.as_str();
    match command {
        '{' => Some(rest),
        's' => {
            let (delim, rest) = delimiter(rest)?;
            let rest = after_replacement(after_pattern(rest, delim)?, delim)?;
            at_command_end(rest.trim_start_matches(|c| SUBSTITUTE_FLAGS.contains(c)))
        }
        'y' => {
            let (delim, rest) = delimiter(rest)?;
            at_command_end(after_pattern(after_pattern(rest, delim)?, delim)?)
        }
        c if PRINT_COMMANDS.contains(c) => at_command_end(rest),
        _ => None,
    }
}

/// `rest` when a command may end here: at the end of the script, a `;` or a `}`.
fn at_command_end(rest: &str) -> Option<&str> {
    let rest = rest.trim_start_matches(' ');
    (rest.is_empty() || rest.starts_with([';', '}'])).then_some(rest)
}

fn delimiter(rest: &str) -> Option<(char, &str)> {
    let mut chars = rest.chars();
    let delim = chars.next().filter(|c| DELIMITERS.contains(*c))?;
    Some((delim, chars.as_str()))
}

/// What follows the addresses in front of a command: none, one, `first,last`, `first,+count`,
/// `first,~multiple` or `first~step`.
fn after_addresses(rest: &str) -> Option<&str> {
    let Some(rest) = after_address(rest) else {
        return Some(rest);
    };
    if let Some(step) = rest.strip_prefix('~') {
        return after_number(step);
    }
    let Some(last) = rest.strip_prefix(',') else {
        return Some(rest);
    };
    match last.strip_prefix(['+', '~']) {
        Some(count) => after_number(count),
        None => after_address(last),
    }
}

/// What follows one address: a line number, `$` or `/pattern/`.
fn after_address(rest: &str) -> Option<&str> {
    if let Some(rest) = rest.strip_prefix('$') {
        return Some(rest);
    }
    if let Some(pattern) = rest.strip_prefix('/') {
        // `I` (ignore case) and GNU's `M` may follow the pattern. Neither is a command in any
        // `sed`, so one that does not know the letter stops there with an error.
        return after_pattern(pattern, '/').map(|rest| rest.trim_start_matches(['I', 'M']));
    }
    after_number(rest)
}

fn after_number(rest: &str) -> Option<&str> {
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    (after.len() < rest.len()).then_some(after)
}

/// What follows a pattern that ends at `delim`. `None` when it has no end, or when the end is
/// not certain: see [`after_bracket`].
fn after_pattern(mut rest: &str, delim: char) -> Option<&str> {
    loop {
        let mut chars = rest.chars();
        let c = chars.next()?;
        if c == '\\' {
            chars.next()?;
        }
        rest = chars.as_str();
        if c == delim {
            return Some(rest);
        }
        if c == '[' {
            rest = after_bracket(rest, delim)?;
        }
    }
}

/// What follows the replacement of `s`, which ends at `delim`. Brackets mean nothing in it.
fn after_replacement(mut rest: &str, delim: char) -> Option<&str> {
    loop {
        let mut chars = rest.chars();
        let c = chars.next()?;
        if c == '\\' {
            chars.next()?;
        }
        rest = chars.as_str();
        if c == delim {
            return Some(rest);
        }
    }
}

/// What follows the `]` that closes the bracket expression `inside` begins in. `None` when it
/// does not close, or when it holds the delimiter or a backslash: GNU `sed` ends a pattern at a
/// delimiter inside brackets and BSD `sed` does not, and they treat a backslash there
/// differently too.
fn after_bracket(inside: &str, delim: char) -> Option<&str> {
    let rest = after_bracket_members(inside)?;
    let members = &inside[..inside.len() - rest.len()];
    (!members.contains([delim, '\\'])).then_some(rest)
}

fn after_bracket_members(inside: &str) -> Option<&str> {
    let rest = inside.strip_prefix('^').unwrap_or(inside);
    // A `]` that comes first is a member, not the end.
    let mut rest = rest.strip_prefix(']').unwrap_or(rest);
    loop {
        let mut chars = rest.chars();
        let c = chars.next()?;
        rest = chars.as_str();
        match c {
            ']' => return Some(rest),
            // Only a class such as `[:alpha:]` may open a second bracket.
            '[' => {
                let name = rest.strip_prefix(':')?;
                let name = name.trim_start_matches(|c: char| c.is_ascii_lowercase());
                rest = name.strip_prefix(":]")?;
            }
            _ => {}
        }
    }
}
