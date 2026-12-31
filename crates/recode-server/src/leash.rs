//! Ends an agent program that works on its own, and what it started, together with whoever started it.
//!
//! It is for the runs of Walk Away and for the branches of a chat.
//!
//! A small shell waits beside the program until the dashboard tells it to act, or is gone: its input closes
//! then, also when the dashboard is killed and can do nothing more itself. The shell asks the program and
//! all it started to stop, gives them [`GRACE_SECONDS`], and kills what is left.
//!
//! What it started is found by parent and by process group. `recode` starts every command in a session
//! of its own, so killing the program's group alone would leave its commands running.
//!
//! The shell holds the run's lock ([`recode_ext::watch_lock`]) as well, so that nobody takes the run for
//! one that is over while its agent may still write.
//!
//! If the computer has no room for another process, the shell cannot look. It halts the program then, so
//! that it spends nothing, and another shell does the work as soon as there is room. When the dashboard is
//! gone too, it kills the program instead.
//!
//! # Limits
//!
//! - A process that left its group and whose parent has ended is not found, such as a server that a
//!   command started in the background in a session of its own. The branches of the debugger find it by
//!   its sandbox.
//! - If the program ends in the moment in which it is to be stopped, a command that it had started in a
//!   session of its own is not found either. Nor is it when the dashboard is gone and there is no room for
//!   another process.
//! - If the dashboard is killed while the program is halted for want of room, it may stay halted.
//! - A program that ended by itself may leave processes behind, as in a terminal.
//! - Where `ps` is missing, only the program's own group is ended.
//! - On macOS, a program that another part of the dashboard starts in the same moment can get a copy of the
//!   shell's input. The dashboard's word reaches the shell all the same, but if the dashboard is killed, the
//!   shell acts only when that program has ended too.

use std::fs::File;
use std::io;
use std::process::{ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};

/// How long a program may take to stop when it is asked.
const GRACE_SECONDS: &str = "3";
/// Ending a program takes no longer in most cases, also on a busy computer.
const USUAL_LIMIT: Duration = Duration::from_secs(20);
/// How soon another shell is tried when one could not do its work.
const TRY_AGAIN: Duration = Duration::from_secs(1);
/// One shell and its program start at a time. macOS makes a pipe and only then keeps it from other
/// programs, so one that starts in between has a copy, and the pipe does not close while that one works.
static STARTING: Mutex<()> = Mutex::new(());

/// `$1` is the grace. The first line of its input is the program's process id. The second says `stop`, or
/// never comes.
const WATCH: &str = r#"
PATH="/usr/bin:/bin:$PATH"
read -r agent && [ "$agent" -gt 1 ] || exit 0
word=
read -r word
ours=$agent
# Every way out but the last line. A shell that cannot start a program ends at once.
trap '[ "$word" = stop ] && last=STOP || last=KILL; kill "-$last" "-$agent" $ours; exit 1' EXIT
if ! command -v ps >&2 || ! command -v awk >&2 || ! ps -A -o pid= | awk 'END { exit NR == 0 }'; then
  kill -TERM "-$agent"
  sleep "$1"
  kill -KILL "-$agent"
  trap - EXIT
  exit 0
fi
# Adds to `ours` what descends from it or is in a group that one of it leads, and takes out what has ended.
look() {
  found=$(ps -A -o pid= -o ppid= -o pgid= -o stat= | awk -v ours="$ours" '
    BEGIN { n = split(ours, id, " "); for (i = 1; i <= n; i++) is_ours[id[i]] = 1 }
    { n_lines++ }
    $4 !~ /^Z/ { n_seen++; pid[n_seen] = $1; parent[n_seen] = $2; group[n_seen] = $3 }
    END {
      do {
        more = 0
        for (i = 1; i <= n_seen; i++)
          if (!(pid[i] in is_ours) && (parent[i] in is_ours || group[i] in is_ours)) {
            is_ours[pid[i]] = 1
            more = 1
          }
      } while (more)
      for (i = 1; i <= n_seen; i++)
        if (pid[i] in is_ours) {
          if (!(pid[i] in said)) printf "%s ", pid[i]
          said[pid[i]] = 1
          if (group[i] in is_ours && !(group[i] in said)) printf "%s ", group[i]
          said[group[i]] = 1
        }
      if (n_lines) printf "done"
    }')
  # Without the word it did not look, and nothing found does not mean that nothing is there.
  case $found in
    *done) ours=${found%done} ;;
    *) exit 1 ;;
  esac
}
look
kill -TERM $ours
# One that an earlier shell halted can only now act on that.
kill -CONT $ours
left=$(($1 * 5))
while look; [ -n "$ours" ] && [ "$left" -gt 0 ]; do
  sleep 0.2
  left=$((left - 1))
done
# Halted first, so that none starts another between the look and the kill.
before=
left=50
while [ -n "$ours" ] && [ "$ours" != "$before" ] && [ "$left" -gt 0 ]; do
  before=$ours
  left=$((left - 1))
  kill -STOP $ours
  look
done
left=50
while [ -n "$ours" ] && [ "$left" -gt 0 ]; do
  kill -KILL $ours
  sleep 0.1
  left=$((left - 1))
  look
done
[ -z "$ours" ] || exit 1
trap - EXIT
"#;

/// Why a program is not at work.
pub(crate) struct NotStarted {
    pub(crate) error: String,
    /// `None` when it was at work for a moment.
    pub(crate) cost_micro_usd: Option<u64>,
}

impl NotStarted {
    pub(crate) fn at_no_cost(why: &str, error: &io::Error) -> Self {
        Self {
            error: format!("{why}: {error}"),
            cost_micro_usd: Some(0),
        }
    }
}

pub(crate) struct Leash {
    /// It holds the lock for as long as it is there, and does its work when it is told to, or when its
    /// input is closed.
    watch: Child,
    agent: Option<u32>,
    lock: Option<File>,
}

impl Leash {
    /// Start `command` with a shell that looks after it, which holds `lock` too. The program gets a group of
    /// its own, and no input: outside the terminal's group, reading from the terminal would halt it.
    pub(crate) async fn start(
        command: &mut Command,
        lock: Option<File>,
    ) -> Result<(Self, Child), NotStarted> {
        command.stdin(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        let (watch, child) = {
            let _alone = STARTING.lock().unwrap_or_else(|p| p.into_inner());
            // First what can stop the program, also when this dashboard is killed.
            let watch = watch(lock.as_ref())
                .map_err(|error| NotStarted::at_no_cost("nothing could look after it", &error))?;
            (watch, command.spawn())
        };
        let mut leash = Self {
            watch,
            agent: None,
            lock,
        };
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                leash.release().await;
                return Err(NotStarted::at_no_cost(
                    "it is not there or cannot run",
                    &error,
                ));
            }
        };
        leash.agent = child.id();
        if let Err(error) = leash.name_agent().await {
            leash.pull(&mut child, |_| {}).await;
            return Err(NotStarted {
                error: format!("nothing could look after it, so it was stopped: {error}"),
                cost_micro_usd: None,
            });
        }
        Ok((leash, child))
    }

    async fn name_agent(&mut self) -> io::Result<()> {
        let (Some(id), Some(input)) = (self.agent, self.watch.stdin.as_mut()) else {
            return Ok(());
        };
        input.write_all(format!("{id}\n").as_bytes()).await?;
        input.flush().await
    }

    /// Ask the program and what it started to stop, and kill what does not. This returns only when that is
    /// done, however long it takes. `report` hears once why it takes longer than usual.
    pub(crate) async fn pull(mut self, child: &mut Child, report: impl Fn(String)) {
        let mut is_told = false;
        let mut tell = |why: String| {
            if !std::mem::replace(&mut is_told, true) {
                report(why);
            }
        };
        self.say_stop().await;
        loop {
            let ended = match tokio::time::timeout(USUAL_LIMIT, self.watch.wait()).await {
                Ok(ended) => ended,
                Err(_) => {
                    tell("it takes longer than usual".to_string());
                    continue;
                }
            };
            if ended.as_ref().is_ok_and(ExitStatus::success) {
                break;
            }
            tell(ended.map_or_else(|error| error.to_string(), |status| status.to_string()));
            tokio::time::sleep(TRY_AGAIN).await;
            let another = {
                let _alone = STARTING.lock().unwrap_or_else(|p| p.into_inner());
                watch(self.lock.as_ref())
            };
            // Without another one, the first is found to have failed once more.
            if let Ok(another) = another {
                self.watch = another;
                // If it does not get that far, it fails too.
                let _ = self.name_agent().await;
                self.say_stop().await;
            }
        }
        // It is dead. This collects its exit.
        let _ = child.kill().await;
    }

    /// In a word, and not only by closing the input: another program may have a copy of that.
    async fn say_stop(&mut self) {
        if let Some(mut input) = self.watch.stdin.take() {
            // A shell that is gone cannot hear it, and its exit says so.
            let _ = input.write_all(b"stop\n").await;
            let _ = input.flush().await;
        }
    }

    /// The program has ended by itself, or was not started.
    pub(crate) async fn release(mut self) {
        // Waited for, so that it holds the lock no longer.
        let _ = self.watch.kill().await;
    }
}

/// The shell that will look after a program.
fn watch(lock: Option<&File>) -> io::Result<Child> {
    let lock = lock.map(File::try_clone).transpose()?;
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", WATCH, "recode-walkaway-watch", GRACE_SECONDS])
        .stdin(Stdio::piped())
        // Nothing is written there. It is how a shell can hold a file that it did not open.
        .stdout(lock.map_or_else(Stdio::null, Stdio::from))
        .stderr(Stdio::null());
    // Closing the terminal must not end it before it has done its work.
    #[cfg(unix)]
    command.process_group(0);
    command.spawn()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    use std::path::Path;
    use std::time::Instant;

    /// Runs the shell that looks after a program without room for another process. The option is `-p` in dash.
    const FULL: &str = r#"
        if (ulimit -u 1) 2>/dev/null; then ulimit -u 1; else ulimit -p 1; fi
        exec /bin/sh -c "$0" watch 3"#;

    /// Works on until it is ended, also when it is asked to stop, and so does its command in a session of its
    /// own. Each leaves marks in a file.
    fn script(folder: &Path) -> String {
        let marks = |name: &str| format!("while echo x >> {name}; do sleep 0.05; done");
        format!(
            "cd '{}'; trap '' TERM; perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh -c '{}' & {}",
            folder.display(),
            marks("command"),
            marks("agent")
        )
    }

    fn marks(folder: &Path, name: &str) -> u64 {
        std::fs::metadata(folder.join(name)).map_or(0, |file| file.len())
    }

    async fn wait_until_at_work(folder: &Path) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while marks(folder, "agent") == 0 || marks(folder, "command") == 0 {
            assert!(Instant::now() < deadline, "it never started");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn is_at_work(folder: &Path, name: &str) -> bool {
        let before = marks(folder, name);
        tokio::time::sleep(Duration::from_millis(600)).await;
        marks(folder, name) > before
    }

    async fn at_work(folder: &Path) -> (Leash, Child) {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script(folder)]);
        let started = Leash::start(&mut command, None).await;
        let (leash, child) = started.map_err(|why| why.error).unwrap();
        wait_until_at_work(folder).await;
        (leash, child)
    }

    async fn assert_nothing_is_at_work(folder: &Path) {
        assert!(!is_at_work(folder, "agent").await, "the agent goes on");
        assert!(!is_at_work(folder, "command").await, "its command goes on");
    }

    /// What a program has that was started in the same moment.
    #[tokio::test]
    async fn a_copy_of_the_input_elsewhere_does_not_keep_the_program_at_work() {
        let folder = tempfile::tempdir().unwrap();
        let (leash, mut child) = at_work(folder.path()).await;
        let input = leash.watch.stdin.as_ref().unwrap();
        let _copy = input.as_fd().try_clone_to_owned().unwrap();
        let begun = Instant::now();
        leash.pull(&mut child, |_| {}).await;
        assert!(begun.elapsed() < USUAL_LIMIT / 2, "{:?}", begun.elapsed());
        assert_nothing_is_at_work(folder.path()).await;
    }

    #[tokio::test]
    async fn another_shell_does_the_work_of_one_that_was_killed() {
        let folder = tempfile::tempdir().unwrap();
        let (mut leash, mut child) = at_work(folder.path()).await;
        leash.watch.kill().await.unwrap();
        let reports = Mutex::new(Vec::new());
        let report = |why| reports.lock().unwrap().push(why);
        leash.pull(&mut child, report).await;
        assert_nothing_is_at_work(folder.path()).await;
        assert_eq!(reports.into_inner().unwrap().len(), 1);
    }

    /// The program is halted while the dashboard is there to try again, and killed when it is not.
    #[tokio::test]
    async fn without_room_for_another_process_the_program_does_not_go_on() {
        for word in ["stop\n", ""] {
            let folder = tempfile::tempdir().unwrap();
            let (leash, mut child) = at_work(folder.path()).await;
            let mut full = Command::new("/bin/sh")
                .args(["-c", FULL, WATCH])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut input = full.stdin.take().unwrap();
            let words = format!("{}\n{word}", child.id().unwrap());
            input.write_all(words.as_bytes()).await.unwrap();
            drop(input);
            let ended = tokio::time::timeout(USUAL_LIMIT * 2, full.wait()).await;
            // Root has no such limit, and then the shell has done its work.
            if !ended.expect("it ends").unwrap().success() {
                assert!(!is_at_work(folder.path(), "agent").await, "{word:?}");
                assert_eq!(child.try_wait().unwrap().is_none(), !word.is_empty());
                // For the agent that was killed, its command is out of reach.
                if word.is_empty() {
                    drop(folder);
                    continue;
                }
            }
            leash.pull(&mut child, |_| {}).await;
            assert_nothing_is_at_work(folder.path()).await;
        }
    }
}
