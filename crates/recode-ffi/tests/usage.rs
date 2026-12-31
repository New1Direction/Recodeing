//! What a command is said to have used: its processor time, and the most memory one of its processes had. The commands
//! here are this program itself, which runs [`as_a_command`] when it is told what to do.
#![cfg(unix)]

use recode_ffi::{NativeError, ProcessOptions, Usage, run, run_cancellable, run_streaming};
use std::ffi::OsString;
use std::time::{Duration, Instant};

const DOES: &str = "RECODE_TEST_DOES";
const BURNED: Duration = Duration::from_millis(200);
const MIB: usize = 1024 * 1024;

#[test]
#[ignore = "does something only when another test runs it as a command"]
fn as_a_command() {
    let Ok(does) = std::env::var(DOES) else {
        return;
    };
    match does.as_str() {
        "burn" => burn(),
        "burn and stay" => {
            burn();
            println!("burned");
            std::thread::sleep(Duration::from_secs(60));
        }
        "touch" => {
            let held = vec![1u8; 64 * MIB];
            assert_eq!(std::hint::black_box(&held).len(), 64 * MIB);
        }
        other => panic!("nothing is called {other}"),
    }
}

/// Keeps the processor busy until this process has used that much of it.
fn burn() {
    let used = || {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: time is a valid place for the answer.
        let answer = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) };
        assert_eq!(answer, 0);
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    };
    while used() < BURNED {
        std::hint::spin_loop();
    }
}

fn options(argv: &[&str]) -> ProcessOptions {
    ProcessOptions {
        argv: argv.iter().map(Into::into).collect(),
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        cwd: std::env::temp_dir(),
        timeout_ms: 60_000,
    }
}

/// This program as a command that `does` one thing.
fn that(does: &str) -> ProcessOptions {
    let mut options = options(&["", "as_a_command", "--exact", "--ignored", "--nocapture"]);
    options.argv[0] = std::env::current_exe().unwrap().into();
    options.env.push((DOES.into(), does.into()));
    options
}

fn assert_burned(usage: Option<Usage>, at_least: Duration) {
    let used = Duration::from_micros(usage.unwrap().cpu_us);
    assert!(used >= at_least, "{used:?}");
    assert!(used < at_least + Duration::from_secs(20), "{used:?}");
}

#[test]
fn each_way_to_run_a_command_says_what_it_used() {
    let result = run(&that("burn")).unwrap();
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    assert_burned(result.usage, BURNED);

    let result = run_cancellable(&that("burn"), &|| false).unwrap();
    assert_burned(result.usage, BURNED);

    let mut heard = 0;
    let result = run_streaming(&that("burn"), None, &mut |_, bytes| heard += bytes.len()).unwrap();
    assert_burned(result.usage, BURNED);
    assert!(heard > 0);
}

#[test]
fn a_command_that_waits_uses_little() {
    let begun = Instant::now();
    let usage = run(&options(&["sleep", "0.5"])).unwrap().usage.unwrap();
    assert!(begun.elapsed() >= Duration::from_millis(450));
    assert!(usage.cpu_us < 200_000, "{usage:?}");
}

#[test]
fn memory_that_was_touched_is_in_the_peak() {
    let result = run(&that("touch")).unwrap();
    assert_eq!(result.exit_code, Some(0), "{result:?}");
    let peak = result.usage.unwrap().peak_bytes.unwrap();
    let mib = u64::try_from(MIB).unwrap();
    assert!((64 * mib..1024 * mib).contains(&peak), "{peak}");
}

#[test]
fn what_a_shell_waited_for_is_included() {
    let mut twice = that("burn");
    let own = twice.argv;
    twice.argv = ["/bin/sh", "-c", "\"$@\"; \"$@\"; exit 3", "sh"]
        .map(OsString::from)
        .to_vec();
    twice.argv.extend(own);
    let result = run(&twice).unwrap();
    assert_eq!(result.exit_code, Some(3), "{result:?}");
    assert_burned(result.usage, 2 * BURNED);
}

#[test]
fn a_command_that_was_stopped_still_says_what_it_used() {
    let burned = std::cell::Cell::new(false);
    let is_cancelled = || burned.get();
    let result = run_streaming(
        &that("burn and stay"),
        Some(&is_cancelled),
        &mut |_, bytes| {
            burned.set(burned.get() || String::from_utf8_lossy(bytes).contains("burned"))
        },
    )
    .unwrap();
    assert!(result.cancelled && result.signal.is_some(), "{result:?}");
    assert_burned(result.usage, BURNED);
}

#[test]
fn a_program_that_cannot_be_started_used_nothing_that_anybody_knows() {
    match run(&options(&["/nonexistent/program"])) {
        Err(NativeError::OutcomeUnknown { .. }) => {}
        Ok(result) => assert!(
            result.spawn_errno.is_some() && result.usage.is_none(),
            "{result:?}"
        ),
        other => panic!("{other:?}"),
    }
}
