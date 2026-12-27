//! Where tests step in while files are written: something else can write to the same file at any of these
//! moments, and a disk can be full. Outside of tests nothing happens at them.

pub(in crate::changes_api) use recode_ext::replace::Moment;
use std::io::Result;
use std::path::Path;

#[cfg(not(test))]
pub(super) fn reached(_: Moment, _: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
pub(in crate::changes_api) use in_tests::act;
#[cfg(test)]
pub(super) use in_tests::reached;

#[cfg(test)]
mod in_tests {
    use super::{Moment, Path, Result};
    use std::cell::RefCell;

    type Act = Box<dyn FnMut(Moment, &Path) -> Result<()>>;

    thread_local! {
        static ACT: RefCell<Option<Act>> = const { RefCell::new(None) };
    }

    /// Have `act` called at every moment on this thread, with the path of the file in the project. What it
    /// returns happens to that step.
    pub fn act(act: impl FnMut(Moment, &Path) -> Result<()> + 'static) {
        ACT.with_borrow_mut(|now| *now = Some(Box::new(act)));
    }

    pub fn reached(moment: Moment, path: &Path) -> Result<()> {
        // Taken out, so that what it does can come by here again.
        let Some(mut act) = ACT.with_borrow_mut(Option::take) else {
            return Ok(());
        };
        let done = act(moment, path);
        ACT.with_borrow_mut(|now| {
            now.get_or_insert(act);
        });
        done
    }
}
