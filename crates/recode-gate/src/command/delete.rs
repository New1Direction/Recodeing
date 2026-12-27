//! `rm` and `find`: what they would delete.

use super::{Arg, CommandClass, Env, Inspector, StageInfo, Target};
use crate::shell::Word;

impl Inspector<'_> {
    pub(super) fn rm(
        &mut self,
        name: &str,
        words: &[Word],
        args: &[Arg],
        env: &Env,
        label: &str,
        fed_by_xargs: bool,
    ) {
        let mut recursive = false;
        let mut options_done = false;
        let mut targets: Vec<Target> = Vec::new();
        for (word, arg) in words.iter().zip(args) {
            let text = arg.text.as_str();
            if !options_done && text == "--" {
                options_done = true;
            } else if !options_done && text.starts_with("--") {
                recursive |= text == "--recursive";
            } else if !options_done && text.starts_with('-') && text.len() > 1 {
                recursive |= text.contains('r') || text.contains('R');
            } else {
                targets.extend(self.targets(word, env));
            }
        }
        self.note_writes(&targets);
        if !recursive || name != "rm" {
            return;
        }
        if let Some(what) = targets.iter().find_map(|target| self.grave(target)) {
            self.find(
                CommandClass::Catastrophic,
                "filesystem",
                format!("it would delete {what} and everything in it"),
                label,
            );
            return;
        }
        if fed_by_xargs {
            self.find(
                CommandClass::Destructive,
                "filesystem",
                "it deletes whatever names are piped to it, with everything underneath them",
                label,
            );
            return;
        }
        if targets.is_empty() || targets.iter().all(|target| self.scratch(target)) {
            return;
        }
        self.find(
            CommandClass::Destructive,
            "filesystem",
            "it deletes directories and everything in them",
            label,
        );
    }

    pub(super) fn find_command(
        &mut self,
        words: &[Word],
        args: &[Arg],
        env: &mut Env,
        depth: usize,
        label: &str,
    ) {
        // Starting points come before the first expression word.
        let expression = args
            .iter()
            .position(|arg| {
                let text = arg.text.as_str();
                (text.starts_with('-') && !matches!(text, "-H" | "-L" | "-P"))
                    || text == "("
                    || text == "!"
            })
            .unwrap_or(args.len());
        let mut starts: Vec<Target> = words[..expression]
            .iter()
            .zip(&args[..expression])
            .filter(|(_, arg)| !arg.text.starts_with('-'))
            .flat_map(|(word, _)| self.targets(word, env))
            .collect();
        if starts.is_empty() {
            starts = self.targets(&Word::plain("."), env);
        }

        let mut deletes = false;
        // A test such as `-name` narrows what is deleted. Without one, everything goes.
        let mut selective = false;
        let mut index = expression;
        while index < args.len() {
            let text = args[index].text.as_str();
            match text {
                "-delete" => deletes = true,
                "-exec" | "-execdir" | "-ok" | "-okdir" => {
                    let end = args[index + 1..]
                        .iter()
                        .position(|arg| arg.text == ";" || arg.text == "+")
                        .map(|offset| index + 1 + offset)
                        .unwrap_or(args.len());
                    let inner = &words[index + 1..end];
                    if let Some(first) = inner.first() {
                        let runs = self.command_name(&self.resolve(first, env).text);
                        if matches!(runs.as_str(), "rm" | "shred" | "unlink" | "rmdir") {
                            deletes = true;
                        }
                        // The command is also read for what it names itself: in
                        // `-exec rm -rf / \;` the `/` does not come from find.
                        let mut info = StageInfo::default();
                        self.run(inner, &mut self.fork(env), depth + 1, None, &mut info, true);
                    }
                    index = end;
                }
                "-depth" | "-d" | "-print" | "-print0" | "-xdev" | "-mount" | "-follow"
                | "-noleaf" | "-ls" | "-a" | "-and" | "-o" | "-or" | "-not" => {}
                _ if text.starts_with('-') => selective = true,
                _ => {}
            }
            index += 1;
        }
        if !deletes {
            return;
        }
        let grave = starts.iter().find_map(|target| self.grave(target));
        match grave {
            Some(what) if !selective => self.find(
                CommandClass::Catastrophic,
                "filesystem",
                format!("it would delete every file in {what}"),
                label,
            ),
            None if starts.iter().all(|target| self.scratch(target)) => {}
            _ => self.find(
                CommandClass::Destructive,
                "filesystem",
                "it deletes the files it finds",
                label,
            ),
        }
    }
}
