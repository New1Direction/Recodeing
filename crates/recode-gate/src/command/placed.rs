//! Where `cp`, `mv`, `install` and `ln` put files.
//!
//! # Limits
//!
//! What a pattern stands for and what is in a folder that is copied as a whole are not known here, so the
//! names that those files get are not either. The same goes for a name that only a loop, `$(pwd)` or
//! `find -exec` gives, and for a folder behind a link that the same line makes.

use super::arguments::option_values;
use super::targets::operand_targets;
use super::{Arg, Env, Inspector, Target};
use crate::shell::Word;

/// The option that names the folder for all of them. Any beginning of it that is clear means the same.
const FOLDER: &str = "--target-directory";
/// The other options that take a value.
const VALUED: [&str; 8] = [
    "-m", "--mode", "-o", "--owner", "-g", "--group", "-S", "--suffix",
];

impl Inspector<'_> {
    /// Record what the command `name` writes. A file that goes into a folder gets its own name there, and
    /// both count: `cp other/.env .` writes `.env`.
    pub(super) fn put_files(
        &mut self,
        name: &str,
        words: &[Word],
        args: &[Arg],
        env: &Env,
        label: &str,
    ) {
        let folder: Vec<&str> = ("--t".len()..=FOLDER.len())
            .map(|end| &FOLDER[..end])
            .collect();
        let mut into: Vec<Target> = Vec::new();
        let mut files: Vec<Target> = Vec::new();
        for word in option_values(words, args, 't', &folder, "gmoS") {
            // In `-t {DIR,FILE}` the shell makes two words of it.
            let mut targets = self.targets(&word, env).into_iter();
            into.extend(targets.next());
            files.extend(targets);
        }
        let valued = [&VALUED[..], &["-t"], &folder].concat();
        files.extend(operand_targets(self, words, args, env, &valued));
        if let [folder] = &into[..] {
            // `-rt DIR`: the folder stands where a file could.
            files.retain(|file| file != folder);
        }
        if name == "mv" {
            // Moving a file away deletes it from where it was.
            self.note_writes(&files);
        }

        if into.is_empty() {
            // The last one is where the others go.
            let Some(last) = files.pop() else { return };
            if name == "cp" {
                self.disk_write(std::slice::from_ref(&last), label);
            }
            self.note_writes(std::slice::from_ref(&last));
            let said = args.last().map_or("", |arg| arg.text.as_str());
            let is_spelled_so = matches!(said.rsplit('/').next(), Some("" | "." | ".."));
            if name == "ln" && files.is_empty() {
                // `ln -s other/.env` makes `.env` here.
                into.push(env.cwd.clone().map_or(Target::Unknown, Target::Exact));
                files.push(last);
            } else if files.len() > 1 || is_spelled_so || self.is_folder(&last) {
                into.push(last);
            }
        }
        self.note_writes(&into);
        // With more than one folder these programs do nothing.
        let [Target::Exact(folder)] = &into[..] else {
            return;
        };
        for file in &files {
            if let Target::Exact(file) = file
                && let Some(name) = file.file_name()
            {
                self.note_writes(&[Target::Exact(folder.join(name))]);
            }
        }
    }

    fn is_folder(&self, target: &Target) -> bool {
        matches!(target, Target::Exact(path) if (self.cx.exists)(&path.join(".")))
    }
}
