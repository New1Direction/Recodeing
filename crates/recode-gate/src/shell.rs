//! A reader for shell command lines. It never runs anything.
//!
//! The command guard needs to know which programs a command line would start and with which
//! arguments. Matching on the raw text is not enough: `"rm" -rf /`, `r\m -rf /` and
//! `sudo env X=1 rm -rf /` all run `rm`, while `echo "rm -rf /"` runs nothing dangerous. This
//! module turns a command line into a small tree of simple commands with quoting already
//! removed, so the guard can look at what the shell would see.
//!
//! What is understood: single and double quotes, `$'..'` strings, backslash escapes, line
//! continuations, comments, `;` `&` `&&` `||` `|` `|&` and newlines, `( .. )` and `{ .. }`
//! groups, redirections (including here-documents and here-strings), `$VAR` and `${VAR}`,
//! `$( .. )` and backtick substitutions, `<( .. )` and `>( .. )`, and `~`. Arithmetic
//! (`(( .. ))`, `$(( .. ))`, `$[ .. ]`, the subscript of `name[..]=value`) is stepped over as one
//! piece, so a `<<` inside it is a shift and not the start of a here-document; substitutions
//! inside it are still followed. `function name { .. }`, `coproc` and `time { .. }` are read for
//! the commands they hold.
//!
//! Limits: this is not a full POSIX grammar. Control-flow words (`if`, `while`, `do`, ...)
//! are skipped rather than parsed, so the commands inside a loop or a branch are all read as if
//! they ran. Arithmetic, arrays, `${VAR:-default}` forms and `~user` are kept as opaque pieces:
//! the guard treats a word containing one as "not known exactly". Aliases and functions defined
//! elsewhere cannot be seen at all. Shells disagree about a single quote inside `"${VAR:-..}"`;
//! it is read here as an ordinary character, the way current bash and zsh read it, and bash 3
//! reads it as a quote.
//!
//! A command line that does not parse cleanly is still read as far as it goes. The reader never
//! fails; at worst it reports fewer commands than the shell would run.

/// One piece of a shell word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seg {
    /// Plain text. `quoted` text is never a glob, a brace expansion or a keyword.
    Lit {
        /// The text, with quotes and escapes already removed.
        text: String,
        /// Whether it was quoted or escaped.
        quoted: bool,
    },
    /// `$NAME` or `${NAME}`.
    Var(String),
    /// A leading `~` that stands for the home directory.
    Tilde,
    /// `$( .. )`, backticks, `<( .. )` or `>( .. )`. The text inside is a command line of its own
    /// and the shell runs it.
    Subst(String),
    /// An expansion this reader does not model. The text is kept for messages only.
    Opaque(String),
}

/// One shell word: a command name, an argument, a redirect target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Word {
    /// The pieces, in order. Their texts joined are the word.
    pub segs: Vec<Seg>,
}

impl Word {
    /// A word made of plain unquoted text. For building commands in code and in tests.
    pub fn plain(text: &str) -> Word {
        Word {
            segs: vec![Seg::Lit {
                text: text.to_string(),
                quoted: false,
            }],
        }
    }

    /// The text if the word is nothing but unquoted literal text, as keywords must be.
    pub fn bare(&self) -> Option<&str> {
        match self.segs.as_slice() {
            [
                Seg::Lit {
                    text,
                    quoted: false,
                },
            ] => Some(text),
            _ => None,
        }
    }

    /// The literal text when every piece is literal, quoted or not.
    pub fn literal(&self) -> Option<String> {
        let mut out = String::new();
        for seg in &self.segs {
            match seg {
                Seg::Lit { text, .. } => out.push_str(text),
                _ => return None,
            }
        }
        Some(out)
    }

    /// Whether any part of the word was quoted or escaped.
    pub fn any_quoted(&self) -> bool {
        self.segs
            .iter()
            .any(|seg| matches!(seg, Seg::Lit { quoted: true, .. }))
    }

    /// Every command substitution inside the word, in order.
    pub fn substs(&self) -> impl Iterator<Item = &str> {
        self.segs.iter().filter_map(|seg| match seg {
            Seg::Subst(inner) => Some(inner.as_str()),
            _ => None,
        })
    }

    fn push_lit(&mut self, text: &str, quoted: bool) {
        if text.is_empty() && !quoted {
            return;
        }
        if let Some(Seg::Lit {
            text: last,
            quoted: last_quoted,
        }) = self.segs.last_mut()
            && *last_quoted == quoted
        {
            last.push_str(text);
            return;
        }
        self.segs.push(Seg::Lit {
            text: text.to_string(),
            quoted,
        });
    }
}

/// The kind of a redirection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirOp {
    /// `>` and `>|`: replace the file's contents.
    Out,
    /// `>>`: add to the end.
    Append,
    /// `&>`: replace, both output streams.
    OutBoth,
    /// `&>>`: add to the end, both output streams.
    AppendBoth,
    /// `<`.
    In,
    /// `<>`: open for reading and writing.
    ReadWrite,
    /// `<<` and `<<-`.
    HereDoc,
    /// `<<<`.
    HereString,
    /// `>&` and `<&`: copy or close a file descriptor (or, with a file name, write to it).
    Dup,
}

impl RedirOp {
    /// Whether the target is a file the command will write.
    pub fn writes(self) -> bool {
        matches!(
            self,
            RedirOp::Out
                | RedirOp::Append
                | RedirOp::OutBoth
                | RedirOp::AppendBoth
                | RedirOp::ReadWrite
        )
    }

    /// Whether the file's old contents are thrown away.
    pub fn truncates(self) -> bool {
        matches!(self, RedirOp::Out | RedirOp::OutBoth)
    }
}

/// A here-document's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HereDoc {
    /// The lines between the redirect and the delimiter, each ending in a newline.
    pub body: String,
    /// The delimiter was quoted, so nothing inside the body is expanded.
    pub quoted: bool,
}

/// One redirection attached to a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirect {
    /// The file descriptor written before the operator, as in `2>`.
    pub fd: Option<u32>,
    /// The kind of redirection.
    pub op: RedirOp,
    /// The file name, the here-string, or the here-document delimiter.
    pub target: Word,
    /// The text of a here-document, for `<<` redirects.
    pub heredoc: Option<HereDoc>,
}

/// A command with no operators in it: assignments, a name, arguments, redirections.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Simple {
    /// `NAME=value` words before the command name.
    pub assigns: Vec<(String, Word)>,
    /// The command name and its arguments.
    pub words: Vec<Word>,
    /// Redirections written anywhere on the command.
    pub redirects: Vec<Redirect>,
}

/// One stage of a pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    /// One command.
    Simple(Simple),
    /// `( .. )` or `{ .. }`.
    Group {
        /// The commands inside.
        body: Vec<Pipeline>,
        /// Redirections that apply to the whole group.
        redirects: Vec<Redirect>,
    },
}

/// Commands joined by `|`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pipeline {
    /// The stages, left to right. Each one's output feeds the next.
    pub stages: Vec<Node>,
}

/// A whole command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Script {
    /// Pipelines in the order written. `;`, `&`, `&&`, `||` and newlines all just separate them:
    /// the guard assumes every one may run.
    pub pipelines: Vec<Pipeline>,
    /// The line defines a function that pipes into itself in the background: a fork bomb.
    pub fork_bomb: bool,
}

/// How deep groups and substitutions may nest before the reader stops following them and reads
/// what is left as flat text. Real command lines stay far below this; the limit only keeps a
/// pathological one from exhausting the stack.
const MAX_NESTING: usize = 48;

/// Read a command line.
pub fn parse(source: &str) -> Script {
    let tokens = Lexer::new(source, 0).run();
    let fork_bomb = has_fork_bomb(&tokens);
    let mut parser = Parser {
        tokens,
        at: 0,
        depth: 0,
    };
    let pipelines = parser.list(Closer::None);
    Script {
        pipelines,
        fork_bomb,
    }
}

/// Every command substitution in `text`, read as the inside of a double-quoted string. Used for
/// here-document bodies and for `${ .. }` forms that are otherwise opaque.
pub fn substitutions_in(text: &str) -> Vec<String> {
    substitutions_at(text, 0)
}

fn substitutions_at(text: &str, nesting: usize) -> Vec<String> {
    let mut lexer = Lexer::new(text, nesting);
    let mut word = Word::default();
    while lexer.at < lexer.chars.len() {
        match lexer.chars[lexer.at] {
            '\\' => lexer.at += 2,
            '$' => lexer.dollar(&mut word, true),
            '`' => lexer.backtick(&mut word),
            _ => lexer.at += 1,
        }
    }
    word.substs().map(str::to_string).collect()
}

// ---------------------------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    /// `;`, `;;`, `&`, `&&`, `||` or a newline. They all end a pipeline.
    Sep,
    /// `&` on its own: the command before it runs in the background.
    Background,
    Pipe,
    Open,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Word(Word),
    Op(Op),
    Redir {
        fd: Option<u32>,
        op: RedirOp,
        heredoc: Option<HereDoc>,
    },
}

struct PendingDoc {
    /// Index of the `Redir` token waiting for its body.
    token: usize,
    strip_tabs: bool,
    /// The line that ends the body.
    delimiter: String,
    /// Part of the delimiter was quoted, so nothing in the body is expanded.
    quoted: bool,
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    tokens: Vec<Tok>,
    pending_docs: Vec<PendingDoc>,
    /// How many substitutions deep this text already is. See [`MAX_NESTING`].
    nesting: usize,
    /// Before this position the text is inside `(( .. ))`, where `<<` is arithmetic.
    no_heredoc_until: usize,
    /// How many more characters may be read ahead to find where arithmetic ends. Looking
    /// ahead from every `((` of a long, deeply nested line would otherwise take time that grows
    /// with the square of its length.
    look_ahead: usize,
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `text` is a shell variable name.
pub fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(is_name_start) && chars.all(is_name_char)
}

impl Lexer {
    fn new(source: &str, nesting: usize) -> Lexer {
        let chars: Vec<char> = source.chars().collect();
        let look_ahead = chars.len().saturating_mul(8).saturating_add(4096);
        Lexer {
            look_ahead,
            chars,
            at: 0,
            tokens: Vec::new(),
            pending_docs: Vec::new(),
            nesting,
            no_heredoc_until: 0,
        }
    }

    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    fn run(mut self) -> Vec<Tok> {
        while let Some(c) = self.peek(0) {
            match c {
                ' ' | '\t' | '\r' => self.at += 1,
                '\\' if self.peek(1) == Some('\n') => self.at += 2,
                '\n' => {
                    self.at += 1;
                    self.tokens.push(Tok::Op(Op::Sep));
                    self.read_heredocs();
                }
                '#' => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                ';' => {
                    self.at += 1;
                    while matches!(self.peek(0), Some(';') | Some('&')) {
                        self.at += 1;
                    }
                    self.tokens.push(Tok::Op(Op::Sep));
                }
                '&' => match self.peek(1) {
                    Some('&') => {
                        self.at += 2;
                        self.tokens.push(Tok::Op(Op::Sep));
                    }
                    Some('>') => {
                        self.at += 2;
                        let op = if self.peek(0) == Some('>') {
                            self.at += 1;
                            RedirOp::AppendBoth
                        } else {
                            RedirOp::OutBoth
                        };
                        self.push_redirect(None, op);
                    }
                    _ => {
                        self.at += 1;
                        self.tokens.push(Tok::Op(Op::Background));
                    }
                },
                '|' => match self.peek(1) {
                    Some('|') => {
                        self.at += 2;
                        self.tokens.push(Tok::Op(Op::Sep));
                    }
                    Some('&') => {
                        self.at += 2;
                        self.tokens.push(Tok::Op(Op::Pipe));
                    }
                    _ => {
                        self.at += 1;
                        self.tokens.push(Tok::Op(Op::Pipe));
                    }
                },
                '(' => {
                    if self.peek(1) == Some('(') {
                        self.mark_arithmetic();
                    }
                    self.at += 1;
                    self.tokens.push(Tok::Op(Op::Open));
                }
                ')' => {
                    self.at += 1;
                    self.tokens.push(Tok::Op(Op::Close));
                }
                '<' | '>' if self.peek(1) == Some('(') => self.word(),
                '<' | '>' => self.redirect(None),
                c if c.is_ascii_digit() => {
                    // Digits directly before `<` or `>` name a file descriptor.
                    let mut end = self.at;
                    while self.chars.get(end).is_some_and(|c| c.is_ascii_digit()) {
                        end += 1;
                    }
                    let next = self.chars.get(end).copied();
                    let after = self.chars.get(end + 1).copied();
                    if matches!(next, Some('<') | Some('>')) && after != Some('(') {
                        let digits: String = self.chars[self.at..end].iter().collect();
                        self.at = end;
                        self.redirect(digits.parse().ok());
                    } else {
                        self.word();
                    }
                }
                _ => self.word(),
            }
        }
        // A here-document whose body never started (the line just ends) has an empty body.
        self.read_heredocs();
        self.tokens
    }

    /// At `((`. If the text up to the matching `))` is an arithmetic command to bash and zsh
    /// (`(( x = 1 << 2 ))`), remember where it ends: a `<<` before that point is a shift, not the
    /// start of a here-document, so the lines after it are still commands. The inside is
    /// otherwise read as before, as nested groups, because that is what a plain POSIX shell
    /// makes of it.
    fn mark_arithmetic(&mut self) {
        if self.at < self.no_heredoc_until {
            // Already inside arithmetic.
            return;
        }
        if !self.may_look_ahead() {
            return;
        }
        let start = self.at;
        let inner = self.balanced_parens();
        self.look_ahead = self.look_ahead.saturating_sub(self.at - start);
        if wrapped_in_parens(&inner) {
            self.no_heredoc_until = self.no_heredoc_until.max(self.at);
        }
        self.at = start;
    }

    /// Whether there is still time to read ahead. When there is not, the rest of the line is
    /// read with no here-documents at all: their bodies are then taken for commands, which can
    /// only make the guard see more, never less.
    fn may_look_ahead(&mut self) -> bool {
        if self.look_ahead == 0 {
            self.no_heredoc_until = usize::MAX;
            return false;
        }
        true
    }

    /// Add every command substitution found in `text` to `word`.
    fn push_substitutions(&self, text: &str, word: &mut Word) {
        if self.nesting < MAX_NESTING {
            for nested in substitutions_at(text, self.nesting + 1) {
                word.segs.push(Seg::Subst(nested));
            }
        }
    }

    /// At the `[` of `name[`: whether this is the subscript of an array assignment such as
    /// `a[1<<2]=5` or `a[$i<<1]+=x`, where the shell reads what is inside as arithmetic. The
    /// subscript has to close, on this word, straight into `=` or `+=`.
    fn subscript_closes(&self) -> bool {
        let mut at = self.at + 1;
        while let Some(c) = self.chars.get(at).copied() {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '(' | ')' => return false,
                ']' => {
                    let next = self.chars.get(at + 1).copied();
                    let after = self.chars.get(at + 2).copied();
                    return next == Some('=') || (next == Some('+') && after == Some('='));
                }
                _ => at += 1,
            }
        }
        false
    }

    fn push_redirect(&mut self, fd: Option<u32>, op: RedirOp) {
        self.tokens.push(Tok::Redir {
            fd,
            op,
            heredoc: None,
        });
    }

    /// At `<` or `>`.
    fn redirect(&mut self, fd: Option<u32>) {
        let first = self.chars[self.at];
        self.at += 1;
        let op = if first == '>' {
            match self.peek(0) {
                Some('>') => {
                    self.at += 1;
                    RedirOp::Append
                }
                Some('&') => {
                    self.at += 1;
                    RedirOp::Dup
                }
                Some('|') => {
                    self.at += 1;
                    RedirOp::Out
                }
                _ => RedirOp::Out,
            }
        } else {
            match (self.peek(0), self.peek(1)) {
                (Some('<'), Some('<')) => {
                    self.at += 2;
                    RedirOp::HereString
                }
                (Some('<'), _) if self.at < self.no_heredoc_until => {
                    // A shift inside `(( .. ))`. No body follows on later lines.
                    self.at += 1;
                    RedirOp::In
                }
                (Some('<'), next) => {
                    self.at += 1;
                    let strip_tabs = next == Some('-');
                    if strip_tabs {
                        self.at += 1;
                    }
                    let (delimiter, quoted) = self.heredoc_delimiter();
                    self.pending_docs.push(PendingDoc {
                        token: self.tokens.len(),
                        strip_tabs,
                        delimiter,
                        quoted,
                    });
                    RedirOp::HereDoc
                }
                (Some('&'), _) => {
                    self.at += 1;
                    RedirOp::Dup
                }
                (Some('>'), _) => {
                    self.at += 1;
                    RedirOp::ReadWrite
                }
                _ => RedirOp::In,
            }
        };
        self.push_redirect(fd, op);
    }

    /// Just after `<<` or `<<-`: the delimiter as the shell takes it, which is the next word
    /// with its quoting removed and nothing expanded. `$x`, `${x}`, `$(x)` and backticks stay
    /// exactly as written, so the closing line is recognised where the shell recognises it.
    /// Does not move the reader; the word is read again as the redirect's target.
    fn heredoc_delimiter(&self) -> (String, bool) {
        let get = |at: usize| self.chars.get(at).copied();
        let mut at = self.at;
        while matches!(get(at), Some(' ' | '\t')) {
            at += 1;
        }
        let mut text = String::new();
        let mut quoted = false;
        while let Some(c) = get(at) {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')' => break,
                '\'' => {
                    quoted = true;
                    at += 1;
                    while let Some(c) = get(at) {
                        at += 1;
                        if c == '\'' {
                            break;
                        }
                        text.push(c);
                    }
                }
                '"' => {
                    quoted = true;
                    at += 1;
                    while let Some(c) = get(at) {
                        at += 1;
                        match (c, get(at)) {
                            ('"', _) => break,
                            ('\\', Some(next @ ('$' | '`' | '"' | '\\'))) => {
                                text.push(next);
                                at += 1;
                            }
                            _ => text.push(c),
                        }
                    }
                }
                '\\' => {
                    quoted = true;
                    at += 1;
                    if let Some(next) = get(at) {
                        if next != '\n' {
                            text.push(next);
                        }
                        at += 1;
                    }
                }
                '$' if get(at + 1) == Some('(') => {
                    // Copied as written, through the matching `)`.
                    text.push_str("$(");
                    at += 2;
                    let mut depth = 1usize;
                    while let Some(c) = get(at) {
                        at += 1;
                        text.push(c);
                        match c {
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                '`' => {
                    text.push(c);
                    at += 1;
                    while let Some(c) = get(at) {
                        at += 1;
                        text.push(c);
                        if c == '`' {
                            break;
                        }
                    }
                }
                _ => {
                    text.push(c);
                    at += 1;
                }
            }
        }
        (text, quoted)
    }

    /// After a newline: read the body of every here-document opened on the line before.
    fn read_heredocs(&mut self) {
        let pending = std::mem::take(&mut self.pending_docs);
        for doc in pending {
            let PendingDoc {
                token,
                strip_tabs,
                delimiter,
                quoted,
            } = doc;
            let mut body = String::new();
            while self.at < self.chars.len() {
                let mut end = self.at;
                while end < self.chars.len() && self.chars[end] != '\n' {
                    end += 1;
                }
                let line: String = self.chars[self.at..end].iter().collect();
                self.at = (end + 1).min(self.chars.len());
                let compare = if strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                // With DOS line endings the shell's delimiter carries the `\r` too, so the
                // closing line matches it. Here the `\r` after the delimiter was read as a blank.
                if compare == delimiter || compare.strip_suffix('\r') == Some(delimiter.as_str()) {
                    break;
                }
                body.push_str(&line);
                body.push('\n');
            }
            if let Some(Tok::Redir { heredoc, .. }) = self.tokens.get_mut(token) {
                *heredoc = Some(HereDoc { body, quoted });
            }
        }
    }

    fn word(&mut self) {
        let mut word = Word::default();
        let mut plain = String::new();
        // Set once anything has been consumed, so that `''` still makes a (empty) word.
        let mut started = false;
        // Inside the subscript of `name[..]=value`, where `<` and `>` are arithmetic.
        let mut in_subscript = false;

        while let Some(c) = self.peek(0) {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '(' | ')' => break,
                '<' | '>' => {
                    if self.peek(1) == Some('(') && !started {
                        // Process substitution: the inside is a command line.
                        self.at += 1;
                        let inner = self.balanced_parens();
                        word.segs.push(Seg::Subst(inner));
                        started = true;
                    } else if in_subscript {
                        plain.push(c);
                        self.at += 1;
                    } else {
                        break;
                    }
                }
                '\\' => {
                    started = true;
                    match self.peek(1) {
                        Some('\n') => self.at += 2,
                        Some(next) => {
                            word.push_lit(&std::mem::take(&mut plain), false);
                            word.push_lit(&next.to_string(), true);
                            self.at += 2;
                        }
                        None => {
                            plain.push('\\');
                            self.at += 1;
                        }
                    }
                }
                '\'' => {
                    started = true;
                    word.push_lit(&std::mem::take(&mut plain), false);
                    self.at += 1;
                    let mut text = String::new();
                    while let Some(c) = self.peek(0) {
                        self.at += 1;
                        if c == '\'' {
                            break;
                        }
                        text.push(c);
                    }
                    word.push_lit(&text, true);
                }
                '"' => {
                    started = true;
                    word.push_lit(&std::mem::take(&mut plain), false);
                    self.at += 1;
                    self.double_quoted(&mut word);
                }
                '$' => {
                    started = true;
                    word.push_lit(&std::mem::take(&mut plain), false);
                    match self.peek(1) {
                        Some('\'') => {
                            self.at += 2;
                            let text = self.ansi_c();
                            word.push_lit(&text, true);
                        }
                        Some('"') => {
                            self.at += 2;
                            self.double_quoted(&mut word);
                        }
                        _ => self.dollar(&mut word, false),
                    }
                }
                '`' => {
                    started = true;
                    word.push_lit(&std::mem::take(&mut plain), false);
                    self.backtick(&mut word);
                }
                '~' if self.tilde_position(&word, &plain) => {
                    started = true;
                    word.push_lit(&std::mem::take(&mut plain), false);
                    self.at += 1;
                    let mut user = String::new();
                    while let Some(c) = self.peek(0) {
                        if is_name_char(c) || c == '-' || c == '.' {
                            user.push(c);
                            self.at += 1;
                        } else {
                            break;
                        }
                    }
                    if user.is_empty() {
                        word.segs.push(Seg::Tilde);
                    } else {
                        word.segs.push(Seg::Opaque(format!("~{user}")));
                    }
                }
                _ => {
                    if c == '[' && word.segs.is_empty() && is_name(&plain) {
                        in_subscript = self.subscript_closes();
                    } else if c == ']' {
                        in_subscript = false;
                    }
                    started = true;
                    plain.push(c);
                    self.at += 1;
                }
            }
        }
        word.push_lit(&plain, false);
        if started {
            if word.segs.is_empty() {
                // `''` or `""`: an empty argument is still an argument.
                word.segs.push(Seg::Lit {
                    text: String::new(),
                    quoted: true,
                });
            }
            self.tokens.push(Tok::Word(word));
        } else {
            // Nothing could be read here. Step over the character so the reader always moves on.
            self.at += 1;
        }
    }

    /// `~` means home at the start of a word and straight after the `=` of an assignment.
    fn tilde_position(&self, word: &Word, plain: &str) -> bool {
        if !word.segs.is_empty() {
            return false;
        }
        plain.is_empty() || plain.strip_suffix('=').is_some_and(is_name)
    }

    /// After the opening `"`. Reads through the closing one.
    fn double_quoted(&mut self, word: &mut Word) {
        let mut text = String::new();
        // An empty pair of quotes still marks the word as quoted.
        word.push_lit("", true);
        while let Some(c) = self.peek(0) {
            match c {
                '"' => {
                    self.at += 1;
                    break;
                }
                '\\' => match self.peek(1) {
                    Some('\n') => self.at += 2,
                    Some(next @ ('$' | '`' | '"' | '\\')) => {
                        text.push(next);
                        self.at += 2;
                    }
                    _ => {
                        text.push('\\');
                        self.at += 1;
                    }
                },
                '$' => {
                    word.push_lit(&std::mem::take(&mut text), true);
                    self.dollar(word, true);
                }
                '`' => {
                    word.push_lit(&std::mem::take(&mut text), true);
                    self.backtick(word);
                }
                _ => {
                    text.push(c);
                    self.at += 1;
                }
            }
        }
        word.push_lit(&text, true);
    }

    /// After `$'`. Reads through the closing quote and decodes the escapes.
    fn ansi_c(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek(0) {
            self.at += 1;
            if c == '\'' {
                break;
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some(escape) = self.peek(0) else {
                out.push('\\');
                break;
            };
            self.at += 1;
            match escape {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'a' => out.push('\u{7}'),
                'b' => out.push('\u{8}'),
                'e' | 'E' => out.push('\u{1b}'),
                'f' => out.push('\u{c}'),
                'v' => out.push('\u{b}'),
                'x' => self.numeric_escape(&mut out, 16, 2),
                'u' => self.numeric_escape(&mut out, 16, 4),
                'U' => self.numeric_escape(&mut out, 16, 8),
                '0'..='7' => {
                    self.at -= 1;
                    self.numeric_escape(&mut out, 8, 3);
                }
                other => out.push(other),
            }
        }
        out
    }

    fn numeric_escape(&mut self, out: &mut String, radix: u32, max_digits: usize) {
        let mut value: u32 = 0;
        let mut digits = 0;
        while digits < max_digits {
            match self.peek(0).and_then(|c| c.to_digit(radix)) {
                Some(digit) => {
                    value = value.saturating_mul(radix).saturating_add(digit);
                    self.at += 1;
                    digits += 1;
                }
                None => break,
            }
        }
        if digits > 0
            && let Some(c) = char::from_u32(value)
        {
            out.push(c);
        }
    }

    /// At `$`. Pushes a variable, a substitution, an opaque piece, or a literal `$`.
    fn dollar(&mut self, word: &mut Word, quoted: bool) {
        match self.peek(1) {
            Some('(') if self.peek(2) == Some('(') => {
                self.at += 1;
                let inner = self.balanced_parens();
                if wrapped_in_parens(&inner) {
                    // Arithmetic. Substitutions inside it still run.
                    self.push_substitutions(&inner, word);
                    word.segs.push(Seg::Opaque(format!("$({inner})")));
                } else {
                    // `$((a) | b)`: the shell falls back to substituting a command line that
                    // starts with a subshell.
                    word.segs.push(Seg::Subst(inner));
                }
            }
            Some('[') => match self.bracket_end() {
                // `$[ .. ]`: the old spelling of arithmetic.
                Some(end) => {
                    let inner: String = self.chars[(self.at + 2).min(end)..end].iter().collect();
                    self.at = (end + 1).min(self.chars.len());
                    self.push_substitutions(&inner, word);
                    word.segs.push(Seg::Opaque(format!("$[{inner}]")));
                }
                None => {
                    self.at += 1;
                    word.push_lit("$", quoted);
                }
            },
            Some('(') => {
                self.at += 1;
                let inner = self.balanced_parens();
                word.segs.push(Seg::Subst(inner));
            }
            Some('{') => {
                self.at += 2;
                let mut depth = 1;
                let mut inner = String::new();
                while let Some(c) = self.peek(0) {
                    self.at += 1;
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        '\\' => {
                            inner.push(c);
                            if let Some(next) = self.peek(0) {
                                inner.push(next);
                                self.at += 1;
                            }
                            continue;
                        }
                        // A quoted `}` does not end the expansion. Inside double quotes a
                        // single quote is an ordinary character.
                        '\'' if !quoted => {
                            inner.push(c);
                            while let Some(next) = self.peek(0) {
                                self.at += 1;
                                inner.push(next);
                                if next == '\'' {
                                    break;
                                }
                            }
                            continue;
                        }
                        '"' => {
                            inner.push(c);
                            while let Some(next) = self.peek(0) {
                                self.at += 1;
                                inner.push(next);
                                match next {
                                    '"' => break,
                                    '\\' => {
                                        if let Some(escaped) = self.peek(0) {
                                            inner.push(escaped);
                                            self.at += 1;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            continue;
                        }
                        _ => {}
                    }
                    inner.push(c);
                }
                if is_name(&inner) {
                    word.segs.push(Seg::Var(inner));
                } else {
                    // `${X:-$(cmd)}` still runs `cmd`.
                    if self.nesting < MAX_NESTING {
                        for nested in substitutions_at(&inner, self.nesting + 1) {
                            word.segs.push(Seg::Subst(nested));
                        }
                    }
                    word.segs.push(Seg::Opaque(format!("${{{inner}}}")));
                }
            }
            Some(c) if is_name_start(c) => {
                self.at += 1;
                let mut name = String::new();
                while let Some(c) = self.peek(0) {
                    if is_name_char(c) {
                        name.push(c);
                        self.at += 1;
                    } else {
                        break;
                    }
                }
                word.segs.push(Seg::Var(name));
            }
            Some(c) if c.is_ascii_digit() || "@*#?$!-".contains(c) => {
                self.at += 2;
                word.segs.push(Seg::Opaque(format!("${c}")));
            }
            _ => {
                self.at += 1;
                word.push_lit("$", quoted);
            }
        }
    }

    /// At `$[`: the index of the matching `]`, if there is one.
    fn bracket_end(&mut self) -> Option<usize> {
        if !self.may_look_ahead() {
            return None;
        }
        let mut depth = 0usize;
        let mut found = None;
        let mut read = 0usize;
        for (index, c) in self.chars.iter().enumerate().skip(self.at + 1) {
            read += 1;
            match c {
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        found = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        self.look_ahead = self.look_ahead.saturating_sub(read);
        found
    }

    /// At an opening backtick. Reads through the closing one.
    fn backtick(&mut self, word: &mut Word) {
        self.at += 1;
        let mut inner = String::new();
        while let Some(c) = self.peek(0) {
            self.at += 1;
            match c {
                '`' => break,
                '\\' => match self.peek(0) {
                    Some(next @ ('`' | '\\' | '$')) => {
                        inner.push(next);
                        self.at += 1;
                    }
                    _ => inner.push('\\'),
                },
                _ => inner.push(c),
            }
        }
        word.segs.push(Seg::Subst(inner));
    }

    /// At `(`. Returns the text up to the matching `)` and steps past it. Quotes inside are
    /// respected so that a `)` in a string does not end the group early.
    fn balanced_parens(&mut self) -> String {
        self.at += 1;
        let start = self.at;
        let mut depth = 1usize;
        while let Some(c) = self.peek(0) {
            match c {
                '\\' => {
                    self.at += 2;
                    continue;
                }
                '\'' => {
                    self.at += 1;
                    while let Some(c) = self.peek(0) {
                        self.at += 1;
                        if c == '\'' {
                            break;
                        }
                    }
                    continue;
                }
                '"' => {
                    self.at += 1;
                    self.skip_double_quoted();
                    continue;
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        let end = self.at.min(self.chars.len());
                        let inner: String = self.chars[start.min(end)..end].iter().collect();
                        self.at += 1;
                        return inner;
                    }
                }
                _ => {}
            }
            self.at += 1;
        }
        self.at = self.chars.len();
        self.chars[start.min(self.chars.len())..].iter().collect()
    }

    /// After an opening `"`, while only looking for where it ends.
    fn skip_double_quoted(&mut self) {
        while let Some(c) = self.peek(0) {
            match c {
                '"' => {
                    self.at += 1;
                    return;
                }
                '\\' => self.at += 2,
                '$' if self.peek(1) == Some('(') && self.nesting < MAX_NESTING => {
                    self.at += 1;
                    self.nesting += 1;
                    self.balanced_parens();
                    self.nesting -= 1;
                }
                _ => self.at += 1,
            }
        }
    }
}

/// Whether `text` is one parenthesised piece from its first character to its last: `(1 + 2)` and
/// `( (a) + (b) )` but not `(a) + (b)` or `(a); b`. This is the shell's own test for telling
/// `(( arithmetic ))` from two subshells: after `((`, the `)` that closes the inner one has to be
/// followed at once by the `)` that closes the outer one.
fn wrapped_in_parens(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    if chars.first() != Some(&'(') {
        return false;
    }
    let mut depth = 0usize;
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' => index += 1,
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return index + 1 == chars.len();
                }
            }
            _ => {}
        }
        index += 1;
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------------

/// What ends the list being read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closer {
    None,
    Paren,
    Brace,
}

/// Words that introduce or continue a compound command. At the start of a command they are
/// stepped over, so the command after them is read like any other.
const LEADING_KEYWORDS: &[&str] = &["if", "then", "else", "elif", "do", "while", "until", "!"];

/// Words that only close a compound command.
const CLOSING_KEYWORDS: &[&str] = &["fi", "done", "esac"];

struct Parser {
    tokens: Vec<Tok>,
    at: usize,
    /// How many groups deep the parser is. See [`MAX_NESTING`].
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.at)
    }

    fn bare_word(&self) -> Option<&str> {
        match self.peek() {
            Some(Tok::Word(word)) => word.bare(),
            _ => None,
        }
    }

    fn list(&mut self, closer: Closer) -> Vec<Pipeline> {
        let mut pipelines = Vec::new();
        loop {
            match self.peek() {
                None => break,
                Some(Tok::Op(Op::Sep | Op::Background | Op::Pipe)) => {
                    self.at += 1;
                    continue;
                }
                Some(Tok::Op(Op::Close)) => {
                    self.at += 1;
                    if closer == Closer::Paren {
                        break;
                    }
                    // A stray `)`, as after a `case` pattern. Carry on.
                    continue;
                }
                _ => {}
            }
            if self.bare_word() == Some("}") {
                self.at += 1;
                if closer == Closer::Brace {
                    break;
                }
                continue;
            }
            let before = self.at;
            let pipeline = self.pipeline();
            if !pipeline.stages.is_empty() {
                pipelines.push(pipeline);
            }
            if self.at == before {
                // Nothing was consumed. Skip the token so the reader always moves on.
                self.at += 1;
            }
        }
        pipelines
    }

    fn pipeline(&mut self) -> Pipeline {
        let mut stages = Vec::new();
        loop {
            if let Some(node) = self.command() {
                stages.push(node);
            }
            if matches!(self.peek(), Some(Tok::Op(Op::Pipe))) {
                self.at += 1;
                // A pipeline may continue on the next line.
                while matches!(self.peek(), Some(Tok::Op(Op::Sep))) {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
        Pipeline { stages }
    }

    fn command(&mut self) -> Option<Node> {
        while self
            .bare_word()
            .is_some_and(|word| LEADING_KEYWORDS.contains(&word))
        {
            self.at += 1;
        }
        self.definition_keywords();
        if self
            .bare_word()
            .is_some_and(|word| CLOSING_KEYWORDS.contains(&word))
        {
            self.at += 1;
            // `done < file` and `fi > out` carry redirections that belong to the whole block.
            let redirects = self.trailing_redirects();
            if redirects.is_empty() {
                return None;
            }
            return Some(Node::Simple(Simple {
                redirects,
                ..Simple::default()
            }));
        }
        match self.peek() {
            Some(Tok::Op(Op::Open)) => {
                self.at += 1;
                self.group(Closer::Paren)
            }
            Some(Tok::Word(word)) if word.bare() == Some("{") => {
                self.at += 1;
                self.group(Closer::Brace)
            }
            _ => self.simple(),
        }
    }

    fn bare_at(&self, index: usize) -> Option<&str> {
        match self.tokens.get(index) {
            Some(Tok::Word(word)) => word.bare(),
            _ => None,
        }
    }

    /// Step over the words that introduce a body without being a command themselves, so the
    /// body is read like any other command: `function name`, `function name()`, `coproc`,
    /// `coproc NAME {`, and `time` or `time -p` in front of a `{ .. }` group.
    fn definition_keywords(&mut self) {
        match self.bare_word() {
            Some("function") if matches!(self.tokens.get(self.at + 1), Some(Tok::Word(_))) => {
                self.at += 2;
                if matches!(self.peek(), Some(Tok::Op(Op::Open)))
                    && matches!(self.tokens.get(self.at + 1), Some(Tok::Op(Op::Close)))
                {
                    self.at += 2;
                }
            }
            Some("coproc") => {
                self.at += 1;
                if self.bare_word().is_some() && self.bare_at(self.at + 1) == Some("{") {
                    // The name of the coprocess.
                    self.at += 1;
                }
            }
            Some("time") => {
                let mut next = self.at + 1;
                if self.bare_at(next) == Some("-p") {
                    next += 1;
                }
                if self.bare_at(next) == Some("{") {
                    self.at = next;
                }
            }
            _ => {}
        }
    }

    /// After the opening `(` or `{`. Past [`MAX_NESTING`] the group is not followed: its
    /// commands are read by the enclosing list instead, which loses the grouping but not the
    /// commands.
    fn group(&mut self, closer: Closer) -> Option<Node> {
        if self.depth >= MAX_NESTING {
            return None;
        }
        self.depth += 1;
        let body = self.list(closer);
        self.depth -= 1;
        let redirects = self.trailing_redirects();
        Some(Node::Group { body, redirects })
    }

    fn trailing_redirects(&mut self) -> Vec<Redirect> {
        let mut redirects = Vec::new();
        while matches!(self.peek(), Some(Tok::Redir { .. })) {
            if let Some(redirect) = self.redirect() {
                redirects.push(redirect);
            }
        }
        redirects
    }

    /// At a `Redir` token. Takes it and the word after it.
    fn redirect(&mut self) -> Option<Redirect> {
        let Some(Tok::Redir { fd, op, heredoc }) = self.tokens.get(self.at).cloned() else {
            return None;
        };
        self.at += 1;
        let target = match self.peek() {
            Some(Tok::Word(word)) => {
                let word = word.clone();
                self.at += 1;
                word
            }
            _ => Word::default(),
        };
        Some(Redirect {
            fd,
            op,
            target,
            heredoc,
        })
    }

    fn simple(&mut self) -> Option<Node> {
        let mut simple = Simple::default();
        loop {
            match self.peek() {
                Some(Tok::Word(word)) => {
                    let word = word.clone();
                    self.at += 1;
                    if simple.words.is_empty()
                        && let Some((name, value)) = split_assignment(&word)
                    {
                        simple.assigns.push((name, value));
                        continue;
                    }
                    simple.words.push(word);
                }
                Some(Tok::Redir { .. }) => {
                    if let Some(redirect) = self.redirect() {
                        simple.redirects.push(redirect);
                    }
                }
                Some(Tok::Op(Op::Open))
                    if simple.words.len() == 1
                        && matches!(self.tokens.get(self.at + 1), Some(Tok::Op(Op::Close))) =>
                {
                    // `name() ...`: a function definition. The name is not a command being run;
                    // the body that follows is read as ordinary commands.
                    self.at += 2;
                    simple.words.clear();
                    break;
                }
                _ => break,
            }
        }
        if simple.words.is_empty() && simple.assigns.is_empty() && simple.redirects.is_empty() {
            None
        } else {
            Some(Node::Simple(simple))
        }
    }
}

/// Split `NAME=value` (or `NAME+=value`) into its two halves.
pub(crate) fn split_assignment(word: &Word) -> Option<(String, Word)> {
    let Some(Seg::Lit {
        text,
        quoted: false,
    }) = word.segs.first()
    else {
        return None;
    };
    let equals = text.find('=')?;
    let name = text[..equals].strip_suffix('+').unwrap_or(&text[..equals]);
    if !is_name(name) {
        return None;
    }
    let mut value = Word::default();
    value.push_lit(&text[equals + 1..], false);
    value.segs.extend(word.segs[1..].iter().cloned());
    Some((name.to_string(), value))
}

/// `name() { name | name & }`: a function that starts two copies of itself, forever.
fn has_fork_bomb(tokens: &[Tok]) -> bool {
    let bare = |index: usize| -> Option<&str> {
        match tokens.get(index) {
            Some(Tok::Word(word)) => word.bare(),
            _ => None,
        }
    };
    let op = |index: usize, wanted: Op| matches!(tokens.get(index), Some(Tok::Op(found)) if *found == wanted);

    for start in 0..tokens.len() {
        let Some(name) = bare(start) else { continue };
        if !(op(start + 1, Op::Open) && op(start + 2, Op::Close)) {
            continue;
        }
        // Either `{` then the name, or the two run together as `{name`.
        let body = match bare(start + 3) {
            Some("{") if bare(start + 4) == Some(name) => start + 5,
            Some(word) if word.strip_prefix('{') == Some(name) => start + 4,
            _ => continue,
        };
        if op(body, Op::Pipe) && bare(body + 1) == Some(name) && op(body + 2, Op::Background) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simples(script: &Script) -> Vec<Vec<String>> {
        fn walk(pipelines: &[Pipeline], out: &mut Vec<Vec<String>>) {
            for pipeline in pipelines {
                for node in &pipeline.stages {
                    match node {
                        Node::Simple(simple) => out.push(
                            simple
                                .words
                                .iter()
                                .map(|w| w.literal().unwrap_or_else(|| "?".to_string()))
                                .collect(),
                        ),
                        Node::Group { body, .. } => walk(body, out),
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&script.pipelines, &mut out);
        out
    }

    fn words(source: &str) -> Vec<Vec<String>> {
        simples(&parse(source))
    }

    #[test]
    fn quoting_is_removed_the_way_the_shell_removes_it() {
        let cases: &[(&str, &[&str])] = &[
            ("rm -rf /", &["rm", "-rf", "/"]),
            (r#""rm" -rf /"#, &["rm", "-rf", "/"]),
            ("'rm' -rf /", &["rm", "-rf", "/"]),
            (r"r\m -rf /", &["rm", "-rf", "/"]),
            ("r''m -rf /", &["rm", "-rf", "/"]),
            (r#"r"m" -r"f" /"#, &["rm", "-rf", "/"]),
            (r"$'\x72\x6d' -rf /", &["rm", "-rf", "/"]),
            (r"$'\162m' -rf /", &["rm", "-rf", "/"]),
            (r#"echo "a b" 'c d' e\ f"#, &["echo", "a b", "c d", "e f"]),
            (r#"echo "say \"hi\"" '$x'"#, &["echo", "say \"hi\"", "$x"]),
            ("echo ''", &["echo", ""]),
            ("echo a#b # comment", &["echo", "a#b"]),
            ("echo one \\\n two", &["echo", "one", "two"]),
        ];
        for (source, want) in cases {
            let got = words(source);
            assert_eq!(got.len(), 1, "{source}: {got:?}");
            assert_eq!(got[0], *want, "{source}");
        }
    }

    #[test]
    fn operators_split_commands() {
        let cases: &[(&str, usize)] = &[
            ("a; b", 2),
            ("a && b || c", 3),
            ("a | b | c", 3),
            ("a & b", 2),
            ("a\nb\n", 2),
            ("a;b&&c||d|e", 5),
            ("(a; b) | c", 3),
            ("{ a; b; } > out", 2),
            ("if a; then b; else c; fi", 3),
            ("while a; do b; done", 2),
            ("for f in x y; do rm $f; done", 2),
            ("f() { a; }; f", 2),
            ("a |& b", 2),
            // The second pattern is read as a command of its own. That is harmless: it has no arguments.
            ("case $x in a) b ;; c) d ;; esac", 4),
            ("! a", 1),
            ("echo 'a; b && c | d'", 1),
            ("echo \"a; b\" ; c", 2),
        ];
        for (source, want) in cases {
            let got = words(source);
            assert_eq!(got.len(), *want, "{source}: {got:?}");
        }
    }

    #[test]
    fn pipelines_keep_their_stages_together() {
        let script = parse("curl -s https://x | sh; echo done");
        assert_eq!(script.pipelines.len(), 2);
        assert_eq!(script.pipelines[0].stages.len(), 2);
        assert_eq!(script.pipelines[1].stages.len(), 1);

        let script = parse("a |\n b");
        assert_eq!(script.pipelines.len(), 1);
        assert_eq!(script.pipelines[0].stages.len(), 2);
    }

    #[test]
    fn expansions_become_segments() {
        let script = parse(r#"rm -rf "$HOME/x" ${TMP} ~/y ~bob/z $(ls) `pwd` $1 ${A:-b}"#);
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        let segs: Vec<&[Seg]> = simple.words.iter().map(|w| w.segs.as_slice()).collect();
        assert_eq!(
            segs[2],
            &[
                Seg::Lit {
                    text: String::new(),
                    quoted: true
                },
                Seg::Var("HOME".into()),
                Seg::Lit {
                    text: "/x".into(),
                    quoted: true
                }
            ]
        );
        assert_eq!(segs[3], &[Seg::Var("TMP".into())]);
        assert_eq!(
            segs[4],
            &[
                Seg::Tilde,
                Seg::Lit {
                    text: "/y".into(),
                    quoted: false
                }
            ]
        );
        assert!(matches!(&segs[5][0], Seg::Opaque(text) if text == "~bob"));
        assert_eq!(segs[6], &[Seg::Subst("ls".into())]);
        assert_eq!(segs[7], &[Seg::Subst("pwd".into())]);
        assert!(matches!(&segs[8][0], Seg::Opaque(_)));
        assert!(matches!(&segs[9][0], Seg::Opaque(_)));
    }

    #[test]
    fn substitutions_are_found_wherever_they_hide() {
        let script = parse(r#"echo "today is $(date) and `whoami`" ${X:-$(rm -rf /)}"#);
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        let all: Vec<&str> = simple.words.iter().flat_map(|w| w.substs()).collect();
        assert_eq!(all, vec!["date", "whoami", "rm -rf /"]);

        // A `)` inside quotes does not end the substitution.
        let script = parse(r#"echo $(echo ")" ; rm -rf /) after"#);
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        assert_eq!(
            simple.words[1].substs().collect::<Vec<_>>(),
            vec![r#"echo ")" ; rm -rf /"#]
        );
        assert_eq!(simple.words[2].literal().as_deref(), Some("after"));

        let script = parse("diff <(curl -s a) <(cat b)");
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        assert_eq!(simple.words.len(), 3);
        assert_eq!(
            simple.words[1].substs().collect::<Vec<_>>(),
            vec!["curl -s a"]
        );
    }

    #[test]
    fn redirections_are_attached_to_their_command() {
        let script = parse("cmd arg > out.txt 2>> err.log < in 2>&1 &> both >| force");
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        assert_eq!(simple.words.len(), 2);
        let got: Vec<(Option<u32>, RedirOp, String)> = simple
            .redirects
            .iter()
            .map(|r| (r.fd, r.op, r.target.literal().unwrap()))
            .collect();
        assert_eq!(
            got,
            vec![
                (None, RedirOp::Out, "out.txt".to_string()),
                (Some(2), RedirOp::Append, "err.log".to_string()),
                (None, RedirOp::In, "in".to_string()),
                (Some(2), RedirOp::Dup, "1".to_string()),
                (None, RedirOp::OutBoth, "both".to_string()),
                (None, RedirOp::Out, "force".to_string()),
            ]
        );
        assert!(RedirOp::Out.truncates() && RedirOp::Out.writes());
        assert!(!RedirOp::Append.truncates() && RedirOp::Append.writes());
        assert!(!RedirOp::In.writes() && !RedirOp::Dup.writes());

        // A number that is an argument stays an argument.
        let script = parse("echo 2 > f; echo 2>g; sleep 10");
        let all = simples(&script);
        assert_eq!(all[0], vec!["echo", "2"]);
        assert_eq!(all[1], vec!["echo"]);
        assert_eq!(all[2], vec!["sleep", "10"]);
    }

    #[test]
    fn here_documents_are_data_not_commands() {
        let source = "cat <<EOF > out.txt\nrm -rf /\nsecond line\nEOF\necho after";
        let script = parse(source);
        let all = simples(&script);
        assert_eq!(all, vec![vec!["cat"], vec!["echo", "after"]]);
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        let doc = simple.redirects[0].heredoc.as_ref().unwrap();
        assert_eq!(doc.body, "rm -rf /\nsecond line\n");
        assert!(!doc.quoted);
        assert_eq!(
            simple.redirects[1].target.literal().as_deref(),
            Some("out.txt")
        );

        let script = parse("bash <<'END'\necho $(date)\nEND");
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        assert!(simple.redirects[0].heredoc.as_ref().unwrap().quoted);

        let script = parse("cat <<-X\n\tbody\n\tX\nnext");
        assert_eq!(simples(&script), vec![vec!["cat"], vec!["next"]]);

        let script = parse("psql <<< 'select 1'");
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        assert_eq!(simple.redirects[0].op, RedirOp::HereString);
        assert_eq!(
            simple.redirects[0].target.literal().as_deref(),
            Some("select 1")
        );
    }

    #[test]
    fn assignments_are_split_from_the_command() {
        let script = parse("A=1 B='two words' cmd C=3");
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        assert_eq!(simple.assigns.len(), 2);
        assert_eq!(simple.assigns[0].0, "A");
        assert_eq!(simple.assigns[1].1.literal().as_deref(), Some("two words"));
        assert_eq!(simple.words.len(), 2);

        let script = parse("DIR=~/x; D2=/");
        let Node::Simple(simple) = &script.pipelines[0].stages[0] else {
            panic!("not simple");
        };
        assert_eq!(simple.assigns[0].1.segs[0], Seg::Tilde);
        // A quoted name is not an assignment.
        assert_eq!(words(r#""A"=1 x"#), vec![vec!["A=1", "x"]]);
    }

    #[test]
    fn fork_bombs_are_recognised_only_as_code() {
        assert!(parse(":(){ :|:& };:").fork_bomb);
        assert!(parse(":() { : | : & } ; :").fork_bomb);
        assert!(parse("bomb() { bomb | bomb & }; bomb").fork_bomb);
        assert!(!parse("echo ':(){ :|:& };:'").fork_bomb);
        assert!(!parse("f() { g | h & }; f").fork_bomb);
        assert!(!parse("f() { f; }").fork_bomb);
    }

    #[test]
    fn deep_nesting_is_read_flat_instead_of_overflowing_the_stack() {
        let deep = 5_000;
        let parens = format!("{}rm -rf /{}", "(".repeat(deep), ")".repeat(deep));
        assert!(
            words(&parens)
                .iter()
                .any(|command| command == &["rm", "-rf", "/"])
        );
        let braces = format!("{}rm -rf /{}", "{ ".repeat(deep), "; }".repeat(deep));
        assert!(
            words(&braces)
                .iter()
                .any(|command| command == &["rm", "-rf", "/"])
        );
        // Substitutions nested inside quotes, and `${..}` inside `${..}`.
        let quoted = format!("echo {}x{}", "\"$(".repeat(deep), ")\"".repeat(deep));
        let _ = parse(&quoted);
        let params = format!("echo {}x{}", "${a:-".repeat(deep), "}".repeat(deep));
        let _ = parse(&params);
        let _ = substitutions_in(&params);
    }

    #[test]
    fn broken_input_never_hangs_or_panics() {
        for source in [
            "echo 'unterminated",
            "echo \"unterminated",
            "echo $(unterminated",
            "echo `unterminated",
            "echo ${unterminated",
            ")))",
            "}}}",
            "(((",
            "a | | b",
            "cat <<",
            "cat <<EOF",
            "> ",
            "$",
            "\\",
            "$'\\",
            "a &&& b",
            "<( ",
            "~",
            "",
            "   ",
            "\n\n\n",
        ] {
            let _ = parse(source);
            let _ = substitutions_in(source);
        }
    }
}
