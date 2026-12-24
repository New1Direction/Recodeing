//! Running the same work on many files, on a few threads.
//!
//! # Limits
//!
//! - At most [`MAX_THREADS`] threads, the caller's included, and never more than the machine has.
//! - The threads live for one call. Starting one costs tens of microseconds, so callers say how
//!   much work makes a thread worthwhile.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

const MAX_THREADS: usize = 4;
/// Items a thread takes at a time, so that one slow item does not hold up its neighbours.
const TAKE: usize = 8;

/// How many threads a call may use.
pub(crate) fn threads() -> usize {
    // Asking reads control group files on Linux, so it is asked once.
    static THREADS: OnceLock<usize> = OnceLock::new();
    *THREADS.get_or_init(|| {
        std::thread::available_parallelism().map_or(1, |count| count.get().min(MAX_THREADS))
    })
}

/// Run `work` on every item and return the results in the items' order. The calling thread works
/// with `first`, and one more thread runs for each of `more`, as long as there are `grain` items
/// for each. A thread the system refuses to start is done without.
pub(crate) fn map_in_order<T: Sync, S: Send, R: Send>(
    items: &[T],
    first: &mut S,
    more: &mut [S],
    grain: usize,
    work: impl Fn(&mut S, &T) -> R + Sync,
) -> Vec<R> {
    let extra = (items.len() / grain.max(1))
        .saturating_sub(1)
        .min(more.len());
    if extra == 0 {
        return items.iter().map(|item| work(first, item)).collect();
    }
    let next = AtomicUsize::new(0);
    let run = |state: &mut S| {
        let mut done = Vec::new();
        loop {
            let from = next.fetch_add(TAKE, Ordering::Relaxed);
            if from >= items.len() {
                return done;
            }
            for (index, item) in items.iter().enumerate().skip(from).take(TAKE) {
                done.push((index, work(state, item)));
            }
        }
    };
    let mut all = std::thread::scope(|scope| {
        let run = &run;
        let helpers: Vec<_> = more
            .iter_mut()
            .take(extra)
            .filter_map(|state| {
                std::thread::Builder::new()
                    .name("recode-files".into())
                    .spawn_scoped(scope, move || run(state))
                    .ok()
            })
            .collect();
        let mut all = run(first);
        for helper in helpers {
            match helper.join() {
                Ok(done) => all.extend(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        all
    });
    all.sort_unstable_by_key(|(index, _)| *index);
    all.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_keep_the_order_of_the_items_whatever_the_number_of_threads() {
        for count in [0, 1, 7, 8, 9, 64, 1000] {
            let items: Vec<usize> = (0..count).collect();
            for helpers in 0..4 {
                let mut first = 0usize;
                let mut more = vec![0usize; helpers];
                let doubled = map_in_order(&items, &mut first, &mut more, 1, |mine, item| {
                    *mine += 1;
                    item * 2
                });
                assert_eq!(
                    doubled,
                    items.iter().map(|item| item * 2).collect::<Vec<_>>()
                );
                assert_eq!(first + more.iter().sum::<usize>(), count);
            }
        }
    }

    #[test]
    fn little_work_stays_on_the_calling_thread() {
        let here = std::thread::current().id();
        let used = map_in_order(&[1, 2, 3], &mut (), &mut [(), ()], 2, |(), _| {
            std::thread::current().id()
        });
        assert_eq!(used, vec![here; 3]);
    }

    #[test]
    #[should_panic(expected = "the work failed")]
    fn a_panic_in_a_helper_reaches_the_caller() {
        let items: Vec<usize> = (0..100).collect();
        map_in_order(&items, &mut (), &mut [()], 1, |(), item| {
            assert!(*item != 50, "the work failed");
        });
    }
}
