//! Every kernel step, compiled into a static library and nothing else, so the link check in
//! `scripts/kernel-freestanding.sh` can read what the kernel's code needs from outside.
#![no_std]

use core::hint::black_box;
use recode_kernel::budget::{Budget, Limits, Reply, Report};

fn every_step() {
    let limits = Limits::new(black_box(4), black_box(1024))
        .and_then(|limits| limits.with_requested_output(black_box(Some(4096))))
        .and_then(|limits| limits.with_spend_ceiling(black_box(Some(1_000))));
    let Ok(limits) = limits else {
        return;
    };
    let budget = Budget::new(limits).record_spend(black_box(Some(1)));
    let _ = black_box(budget.check_spend());
    if let Ok((admitted, output)) = budget.admit() {
        black_box(output);
        let reply = black_box(Reply::Completed(Report {
            cost_micro_usd: Some(10),
            ..Report::default()
        }));
        if let Ok(finished) = admitted.finish(reply) {
            black_box(finished.usage());
            black_box(finished.within_limits());
            black_box(finished.fuse_status());
            if let Ok(bumped) = finished.bump_spend_ceiling(black_box(2_000)) {
                black_box(bumped.fuse_status());
            }
            if let Ok(cp) = finished.checkpoint() {
                let _ = black_box(Budget::restore_checkpoint(cp));
            }
        }
    }
}

/// Keeps `every_step`, and the kernel code it calls, in the library.
#[used]
static EVERY_STEP: fn() = every_step;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    #[allow(clippy::empty_loop)]
    loop {}
}
