//! The process groups of the programs that were started and have not ended, so that none is left at the end.
//!
//! Every crate that starts a program which can outlive this one does so with [`start`]. Whoever ends this program then
//! reaches all of them, whichever part of it started them.
//!
//! # Limits
//!
//! - A process that left its group, such as one that was started with `setsid`, is not reached.
//! - The number of a group is free for another program once its leader was waited for and nothing of it is there. Who
//!   holds a [`Group`] lets go of it then. A command of a model whose output is still held open by a process that left
//!   the group keeps it until that ends or its time is up.
//! - Outside Unix there are no process groups: a [`Group`] is never there, and a signal reaches nothing.

use std::io;
use std::sync::{Mutex, PoisonError};

static GROUPS: Mutex<Groups> = Mutex::new(Groups {
    known: Vec::new(),
    starting: 0,
    is_the_end: false,
});

struct Groups {
    known: Vec<GroupId>,
    /// How many programs are being started now, which nobody can signal yet.
    starting: usize,
    /// This program is ending. Nothing starts any more, and a group is known until nothing of it is there.
    is_the_end: bool,
}

/// Looks at the groups, or changes them, while nobody else does.
fn with<T>(look: impl FnOnce(&mut Groups) -> T) -> T {
    look(&mut GROUPS.lock().unwrap_or_else(PoisonError::into_inner))
}

fn known() -> Vec<GroupId> {
    with(|groups| groups.known.clone())
}

/// Whether something is still there, or is being started. After [`end`], groups whose leader has ended count too.
pub fn is_any_there() -> bool {
    with(|groups| {
        groups.known.retain(|group| group.is_there());
        groups.starting > 0 || !groups.known.is_empty()
    })
}

/// This program is ending. From now on nothing starts here.
pub fn end() {
    with(|groups| groups.is_the_end = true);
}

/// Whether this program is ending.
pub(crate) fn is_the_end() -> bool {
    with(|groups| groups.is_the_end)
}

/// Sends `signal` to every group that is known.
pub fn signal_all(signal: Signal) {
    for group in known() {
        group.signal(signal);
    }
}

/// What a group is told.
#[derive(Debug, Clone, Copy)]
pub enum Signal {
    /// `SIGTERM`: to put its things in order and end.
    Ask,
    /// `SIGKILL`.
    Kill,
}

/// A program is being started. Whoever ends this one waits until this is dropped, so that is done once the program's
/// group is known.
#[derive(Debug)]
pub(crate) struct Starting(());

impl Starting {
    /// `None` when this program is ending.
    pub(crate) fn begin() -> Option<Starting> {
        with(|groups| {
            (!groups.is_the_end).then(|| {
                groups.starting += 1;
                Starting(())
            })
        })
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        with(|groups| groups.starting -= 1);
    }
}

/// Starts a program with `start`, which has to make it the leader of a process group of its own. `id` gives its number.
/// Once this program is ending, that is an error.
pub fn start<C>(
    start: impl FnOnce() -> io::Result<C>,
    id: impl FnOnce(&C) -> Option<u32>,
) -> io::Result<(C, Group)> {
    let _starting = Starting::begin().ok_or_else(ending)?;
    let child = start()?;
    let group = Group::led_by(id(&child));
    // Who stops all of them may have looked before this one was known.
    if is_the_end() {
        group.signal(Signal::Kill);
        return Err(ending());
    }
    Ok((child, group))
}

fn ending() -> io::Error {
    io::Error::other("Recodeing is ending, and starts nothing more")
}

/// The process group that a program leads. It is known for as long as this is there.
#[derive(Debug)]
pub struct Group(Option<GroupId>);

impl Group {
    /// The group of `leader`, which leads one of its own.
    pub(crate) fn led_by(leader: Option<u32>) -> Group {
        let group = leader.and_then(GroupId::led_by);
        if let Some(group) = group {
            with(|groups| groups.known.push(group));
        }
        Group(group)
    }

    /// Sends `signal` to everything in the group. If it has just ended, nobody is there to hear it.
    pub fn signal(&self, signal: Signal) {
        if let Some(group) = self.0 {
            group.signal(signal);
        }
    }

    /// Whether something in the group still runs.
    pub fn is_there(&self) -> bool {
        self.0.is_some_and(GroupId::is_there)
    }

    /// Whether [`signal_all`] reaches it.
    pub fn is_known(&self) -> bool {
        self.0.is_some_and(|own| known().contains(&own))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let Some(own) = self.0 else { return };
        with(|groups| {
            // At the end, a program ends because it was asked to, and what it had started may not have listened.
            let stays = groups.is_the_end && own.is_there();
            groups.known.retain(|group| *group != own || stays);
        });
    }
}

/// The number of a process group, which is that of the program that leads it.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GroupId(libc::pid_t);

#[cfg(unix)]
impl GroupId {
    /// Never 0 or 1: a signal to these would go to this program's own group, or to every process there is.
    fn led_by(leader: u32) -> Option<GroupId> {
        let id = libc::pid_t::try_from(leader).ok();
        id.filter(|id| *id > 1).map(GroupId)
    }

    fn signal(self, signal: Signal) {
        let signal = match signal {
            Signal::Ask => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        };
        self.send(signal);
    }

    fn is_there(self) -> bool {
        self.send(0) && !self.has_only_ended()
    }

    /// Whether all that is left of the group are programs that have ended and whose parent has not looked yet. In a
    /// container that can be the first program there, which never does. Linux counts them, and macOS does not.
    #[cfg(target_os = "linux")]
    fn has_only_ended(self) -> bool {
        let Ok(all) = std::fs::read_dir("/proc") else {
            return false;
        };
        let states: Vec<char> = all
            .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path().join("stat")).ok())
            .filter_map(|line| state_in_group(&line, self.0))
            .collect();
        // Without any, the last one has gone while this looked, and the next look says so.
        !states.is_empty() && states.iter().all(|state| matches!(state, 'Z' | 'X'))
    }

    #[cfg(not(target_os = "linux"))]
    fn has_only_ended(self) -> bool {
        false
    }

    /// Whether there was somebody to send it to. The signal 0 only asks that.
    fn send(self, signal: libc::c_int) -> bool {
        // SAFETY: kill takes two numbers and touches no memory of this program. The number is above 1, so its negative
        // names one group and never "every process".
        unsafe { libc::kill(-self.0, signal) == 0 }
    }
}

/// The state in a `line` of `/proc/<number>/stat`, if that process is in `group`. The name stands before it in
/// parentheses, and can hold anything.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn state_in_group(line: &str, group: libc::pid_t) -> Option<char> {
    let (_, after_the_name) = line.rsplit_once(") ")?;
    let mut words = after_the_name.split(' ');
    let state = words.next()?.chars().next()?;
    let _parent = words.next()?;
    let own: libc::pid_t = words.next()?.parse().ok()?;
    (own == group).then_some(state)
}

/// There are no process groups here, so no program has one.
#[cfg(not(unix))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupId {}

#[cfg(not(unix))]
impl GroupId {
    fn led_by(_: u32) -> Option<GroupId> {
        None
    }

    fn signal(self, _: Signal) {
        match self {}
    }

    fn is_there(self) -> bool {
        match self {}
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    fn led_by_a_shell(line: &str) -> (Child, Group) {
        let mut command = Command::new("sh");
        command.args(["-c", line]).process_group(0);
        start(|| command.spawn(), |child| Some(child.id())).unwrap()
    }

    #[test]
    fn a_group_is_known_for_as_long_as_somebody_holds_it() {
        let (mut child, group) = led_by_a_shell("sleep 30");
        assert!(group.is_known() && group.is_there());
        group.signal(Signal::Ask);
        assert!(!child.wait().unwrap().success());
        let own = group.0.unwrap();
        drop(group);
        assert!(!known().contains(&own));
    }

    /// A program that has ended keeps its number until its parent looks. In a container the parent can be a program that
    /// never does.
    #[test]
    fn a_group_in_which_everything_has_ended_is_not_there() {
        let (mut child, group) = led_by_a_shell("exit 0");
        let until = Instant::now() + Duration::from_secs(5);
        while group.is_there() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!group.is_there(), "its program has only not been looked at");
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn the_state_of_a_process_is_read_whatever_its_name_is() {
        let line = "812 (a) R 1 (b) Z 1 700 700 0 -1 4194560 0";
        assert_eq!(state_in_group(line, 700), Some('Z'));
        assert_eq!(state_in_group(line, 1), None);
        assert_eq!(state_in_group("812 (sh", 700), None);
    }

    #[test]
    fn no_number_stands_for_more_than_one_group() {
        for number in [0, 1, u32::MAX] {
            assert_eq!(GroupId::led_by(number), None);
        }
    }
}
