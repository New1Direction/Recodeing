//! Walking through a command line that was read: lists, pipelines, substitutions and redirections.

use super::arguments::destructive_sql;
use super::braces::brace_words;
use super::describe::describe_pipeline;
use super::targets::{device_name, is_disk};
use super::{CommandClass, Env, Inspector, MAX_DEPTH, StageInfo, Target};
use crate::shell::{self, Node, Pipeline, Redirect, Seg, Simple, Word};

impl Inspector<'_> {
    pub(super) fn script(&mut self, source: &str, env: &mut Env, depth: usize) -> StageInfo {
        if depth > MAX_DEPTH {
            self.uncertain = true;
            return StageInfo::default();
        }
        let script = shell::parse(source);
        if script.fork_bomb {
            self.find(
                CommandClass::Catastrophic,
                "forkbomb",
                "it defines a function that starts copies of itself without end (a fork bomb)",
                source.trim(),
            );
        }
        self.list(&script.pipelines, env, depth)
    }

    fn list(&mut self, pipelines: &[Pipeline], env: &mut Env, depth: usize) -> StageInfo {
        if let [only] = pipelines {
            // One pipeline: what it prints is still one known text.
            return self.pipeline(only, env, depth);
        }
        let mut all = StageInfo::default();
        for pipeline in pipelines {
            let info = self.pipeline(pipeline, env, depth);
            all.merge(&info);
        }
        all
    }

    fn pipeline(&mut self, pipeline: &Pipeline, env: &mut Env, depth: usize) -> StageInfo {
        let alone = pipeline.stages.len() == 1;
        let mut infos: Vec<StageInfo> = Vec::with_capacity(pipeline.stages.len());
        for node in &pipeline.stages {
            let info = match node {
                // Only a command that is not part of a pipeline or group runs in the shell itself,
                // so only then do its `cd` and assignments carry on to the next command.
                Node::Simple(simple) if alone => self.simple(simple, env, depth),
                Node::Simple(simple) => self.simple(simple, &mut self.fork(env), depth),
                Node::Group { body, redirects } => {
                    let mut inner = self.fork(env);
                    self.redirects(redirects, &inner, depth);
                    self.list(body, &mut inner, depth)
                }
            };
            infos.push(info);
        }

        for index in 1..infos.len() {
            if infos[index].passes_stdin && infos[index].printed.is_none() {
                infos[index].printed = infos[index - 1].printed.clone();
            }
            if infos[index].reads_script {
                if infos[..index].iter().any(|earlier| earlier.network) {
                    self.find(
                        CommandClass::Outward,
                        "pipe_to_shell",
                        "it downloads a program and runs it straight away, before anyone can read it",
                        &describe_pipeline(pipeline),
                    );
                } else if let Some(readings) = infos[index - 1].printed.clone() {
                    for printed in &readings {
                        self.script(printed, &mut self.fork(env), depth + 1);
                    }
                } else {
                    self.uncertain = true;
                }
            }
            if infos[index].db_client
                && infos[..index]
                    .iter()
                    .any(|earlier| destructive_sql(&earlier.text))
            {
                self.find(
                    CommandClass::Destructive,
                    "database",
                    "it sends a statement that deletes a table, schema or database",
                    &describe_pipeline(pipeline),
                );
            }
        }

        let mut all = StageInfo::default();
        if infos.len() == 1 {
            return infos.remove(0);
        }
        for info in &infos {
            all.merge(info);
        }
        // What a pipeline prints is what its last stage prints.
        all.printed = infos.last().and_then(|last| last.printed.clone());
        all
    }

    fn simple(&mut self, simple: &Simple, env: &mut Env, depth: usize) -> StageInfo {
        let mut info = StageInfo::default();

        // Substitutions run before the command they are part of.
        let assigned = simple.assigns.iter().map(|(_, value)| value);
        let targets = simple.redirects.iter().map(|redirect| &redirect.target);
        for word in assigned.chain(simple.words.iter()).chain(targets) {
            for inner in word.substs() {
                let sub = self.script(inner, &mut self.fork(env), depth + 1);
                info.network |= sub.network;
                info.substituted.extend(sub.printed.into_iter().flatten());
            }
        }

        let stdin_text = self.redirects(&simple.redirects, env, depth);

        if simple.words.is_empty() {
            for (name, value) in &simple.assigns {
                let arg = self.resolve(value, env);
                env.vars.insert(name.clone(), arg.exact.then_some(arg.text));
            }
            return info;
        }
        let words = self.split_variables(brace_words(&simple.words), env);
        self.run(&words, env, depth, stdin_text.as_deref(), &mut info, false);
        info
    }

    /// A word that is nothing but an unquoted `$NAME` is split on blanks by the shell, so
    /// `cmd='rm -rf /'; $cmd` runs `rm` with two arguments. Only variables whose value this
    /// reader knows are split.
    fn split_variables(&self, words: Vec<Word>, env: &Env) -> Vec<Word> {
        let mut out = Vec::with_capacity(words.len());
        for word in words {
            if let [Seg::Var(name)] = word.segs.as_slice()
                && let Some(value) = self.variable(name, env)
                && value.split_whitespace().count() != 1
            {
                out.extend(value.split_whitespace().map(Word::plain));
                continue;
            }
            out.push(word);
        }
        out
    }

    /// Read, as command lines, the text that this command's substitutions printed. For the
    /// commands that run such text: `eval "$(..)"`, `sh -c "$(..)"`, `bash <(..)`, `. <(..)`.
    pub(super) fn substituted(&mut self, info: &StageInfo, env: &Env, depth: usize) {
        for text in &info.substituted {
            self.script(text, &mut self.fork(env), depth + 1);
        }
    }

    /// Record what the redirections write, and return any here-document or here-string text.
    fn redirects(&mut self, redirects: &[Redirect], env: &Env, depth: usize) -> Option<String> {
        let mut stdin_text = None;
        for redirect in redirects {
            if let Some(doc) = &redirect.heredoc {
                if !doc.quoted {
                    for inner in shell::substitutions_in(&doc.body) {
                        self.script(&inner, &mut self.fork(env), depth + 1);
                    }
                }
                stdin_text = Some(doc.body.clone());
                continue;
            }
            if redirect.op == shell::RedirOp::HereString {
                let arg = self.resolve(&redirect.target, env);
                if arg.exact {
                    stdin_text = Some(arg.text);
                }
                continue;
            }
            // `>&2` copies a descriptor; `>&file` writes a file.
            let dup_to_file = redirect.op == shell::RedirOp::Dup
                && redirect
                    .target
                    .literal()
                    .is_some_and(|t| t != "-" && !t.chars().all(|c| c.is_ascii_digit()));
            if !(redirect.op.writes() || dup_to_file) {
                continue;
            }
            for target in self.targets(&redirect.target, env) {
                let path = match target {
                    Target::Exact(path) => path,
                    other => {
                        // `> dir/pat*`: the file is somewhere in that directory.
                        self.note_writes(&[other]);
                        continue;
                    }
                };
                let shown = path.display().to_string();
                if let Some(device) = device_name(&path) {
                    if is_disk(device) {
                        self.find(
                            CommandClass::Catastrophic,
                            "disk",
                            format!("it writes straight onto the disk `{shown}`, destroying what is on it"),
                            &format!("> {shown}"),
                        );
                    }
                    // Other devices (`/dev/null`, a terminal) are not files being changed.
                    continue;
                }
                self.write(path.clone());
                let truncates = redirect.op.truncates() || dup_to_file;
                if truncates && self.important(&path) && (self.cx.exists)(&path) {
                    self.find(
                        CommandClass::Destructive,
                        "filesystem",
                        format!("it replaces the contents of `{shown}`"),
                        &format!("> {shown}"),
                    );
                }
            }
        }
        stdin_text
    }
}
