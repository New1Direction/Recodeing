#![cfg(unix)]

use recode_ffi::{ProcessOptions, run};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

fn options(dir: &std::path::Path, script: &str) -> ProcessOptions {
    ProcessOptions {
        argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
        env: vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("VISIBLE".into(), "yes".into()),
        ],
        cwd: dir.into(),
        timeout_ms: 2_000,
    }
}

#[test]
fn process_captures_separate_streams_exit_and_explicit_environment() {
    let dir = tempfile::tempdir().unwrap();
    let result = run(&options(
        dir.path(),
        "printf '%s' \"$VISIBLE\"; printf err >&2; exit 7",
    ))
    .unwrap();
    assert_eq!(result.stdout, "yes");
    assert_eq!(result.stderr, "err");
    assert_eq!(result.exit_code, Some(7));
    assert!(!result.timed_out);
}

#[test]
fn a_successful_shell_can_leave_work_for_cleanup_even_with_both_streams_closed() {
    let dir = tempfile::tempdir().unwrap();
    for (line, closed) in [
        ("true", true),
        ("sleep 10 & exit 0", false),
        ("sleep 10 >/dev/null 2>&1 & exit 0", false),
    ] {
        let result = run(&options(dir.path(), line)).unwrap();
        assert_eq!(result.exit_code, Some(0), "{line}");
        assert_eq!(result.group_closed, closed, "{line}");
        assert!(!result.timed_out, "{line}");
    }
}

#[test]
fn process_timeout_stops_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path(), "sleep 10");
    opts.timeout_ms = 100;
    let result = run(&opts).unwrap();
    assert!(result.timed_out);
}

#[test]
fn a_command_that_never_stops_printing_still_times_out() {
    // At the deadline the pump may wait once for waiting output to be read (a child on a terminal
    // is not announced as exited before that), but only once: endless output cannot hold it off.
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path(), "while :; do echo x; done");
    opts.timeout_ms = 100;
    let started = std::time::Instant::now();
    let result = run(&opts).unwrap();
    assert!(result.timed_out);
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
}

#[test]
fn cancelling_a_started_process_stops_its_group_without_repeating_it() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let opts = options(
        dir.path(),
        "printf started > started; sleep 10; printf finished > finished",
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let worker = std::thread::spawn(move || {
        recode_ffi::run_cancellable(&opts, &|| worker_cancel.load(Ordering::SeqCst))
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.path().join("started").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(dir.path().join("started").exists());
    cancel.store(true, Ordering::SeqCst);
    let result = worker.join().unwrap().unwrap();
    assert!(result.cancelled);
    assert!(!dir.path().join("finished").exists());
}

#[test]
fn cancellation_before_spawn_does_not_run_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let opts = options(dir.path(), "printf started > started");
    let result = recode_ffi::run_cancellable(&opts, &|| true);
    assert!(matches!(
        result,
        Err(recode_ffi::NativeError::CancelledBeforeStart)
    ));
    assert!(!dir.path().join("started").exists());
}

#[test]
fn process_rejects_embedded_nuls_before_spawning() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path(), "ignored");
    opts.argv[2] = OsString::from_vec(b"echo\0ignored".to_vec());
    assert!(run(&opts).is_err());
}

#[test]
fn a_native_launch_failure_does_not_claim_the_command_definitely_never_started() {
    use recode_ffi::NativeError;

    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path(), "exit 0");
    opts.cwd = dir.path().join("missing-directory");
    match run(&opts) {
        Err(NativeError::OutcomeUnknown { .. }) => {}
        Ok(result) if result.spawn_errno.is_some() => {}
        other => panic!("unexpected launch outcome: {other:?}"),
    }
}

#[test]
fn jail_wrapper_rejects_a_protected_path_with_an_embedded_nul() {
    use recode_ffi::{NativeError, wrap_jail_with_protected};
    use std::path::{Path, PathBuf};

    let dir = tempfile::tempdir().unwrap();
    let protected = PathBuf::from(OsString::from_vec(b"bad\0path".to_vec()));
    let args = vec![
        OsString::from("/bin/sh"),
        OsString::from("-c"),
        OsString::from("true"),
    ];
    let result = wrap_jail_with_protected(Path::new("/bin/sh"), dir.path(), &[protected], &args);
    assert!(matches!(
        result,
        Err(NativeError::Invalid("protected path"))
    ));
}
#[test]
fn jail_wrapper_hides_paths_only_where_the_host_can() {
    use recode_core::config::BoothNetwork;
    use recode_ffi::{JailPolicy, NativeError, wrap_jail_with_policy};
    use std::fs;
    use std::path::{Path, PathBuf};

    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret");
    let args = vec![
        OsString::from("/bin/sh"),
        OsString::from("-c"),
        OsString::from("true"),
    ];
    let policy = |unreadable: &[PathBuf]| -> Result<Vec<OsString>, NativeError> {
        let policy = JailPolicy {
            root: dir.path(),
            writable: &[],
            protected: &[],
            unreadable,
            git_guard: false,
            home: None,
            home_kept: &[],
            network: BoothNetwork::Deny,
            refused_ports: &[],
            refused_sockets: &[],
        };
        wrap_jail_with_policy(Path::new("/bin/sh"), &policy, &args)
    };

    let nul = PathBuf::from(OsString::from_vec(b"bad\0path".to_vec()));
    assert!(matches!(
        policy(&[nul]),
        Err(NativeError::Invalid("unreadable path"))
    ));

    let caps = recode_ffi::probe_jail().unwrap();
    assert_eq!(recode_ffi::can_hide_reads(), caps.hide_reads);
    if !caps.fs_confine {
        return;
    }
    let wrapped = policy(std::slice::from_ref(&secret));
    if cfg!(target_os = "macos") {
        let wrapped = wrapped.unwrap();
        let at = wrapped.iter().position(|arg| arg == "--hide").unwrap();
        assert_eq!(
            wrapped[at + 1],
            fs::canonicalize(dir.path()).unwrap().join("secret")
        );
    } else {
        // Landlock cannot keep a path unreadable, so the request is refused, never ignored.
        assert!(
            matches!(wrapped, Err(NativeError::Native { status: -4, .. })),
            "{wrapped:?}"
        );
    }
}

/// The project can be a worktree in another one, whose commands may write all of the way to it.
#[test]
fn a_link_that_took_the_place_of_a_folder_above_the_project_is_refused() {
    use recode_core::config::BoothNetwork;
    use recode_ffi::{JailPolicy, NativeError, wrap_jail_with_policy};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    if !recode_ffi::probe_jail().unwrap().fs_confine {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().canonicalize().unwrap();
    for folder in ["above/project", "outside/project"] {
        fs::create_dir_all(top.join(folder)).unwrap();
    }
    let root = top.join("above/project");
    let policy = JailPolicy {
        root: &root,
        writable: &[],
        protected: &[],
        unreadable: &[],
        git_guard: false,
        home: None,
        home_kept: &[],
        network: BoothNetwork::Deny,
        refused_ports: &[],
        refused_sockets: &[],
    };
    let wrapped = || wrap_jail_with_policy(Path::new("/bin/sh"), &policy, &["true".into()]);
    let as_it_was = wrapped().unwrap();
    assert!(as_it_was.contains(&root.clone().into()), "{as_it_was:?}");

    fs::rename(top.join("above"), top.join("gone")).unwrap();
    symlink(top.join("outside"), top.join("above")).unwrap();

    let refused = wrapped();
    assert!(
        matches!(refused, Err(NativeError::Native { status: -1, .. })),
        "{refused:?}"
    );
}

/// Bots keep their worktrees in the data folder, which a person can have put behind a link.
#[test]
fn a_folder_that_was_not_resolved_is_resolved_by_the_plain_wrapper() {
    use recode_ffi::wrap_jail;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    if !recode_ffi::probe_jail().unwrap().fs_confine {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(top.join("data/worktree")).unwrap();
    symlink(top.join("data"), top.join("link")).unwrap();

    let wrapped = wrap_jail(
        Path::new("/bin/sh"),
        &top.join("link/worktree"),
        &["true".into()],
    )
    .unwrap();

    assert!(
        wrapped.contains(&top.join("data/worktree").into()),
        "{wrapped:?}"
    );
}

#[test]
fn sandbox_probe_returns_host_capabilities() {
    let caps = recode_ffi::probe_jail().unwrap();
    assert!(!caps.mechanism.is_empty());
    assert!(!caps.detail.is_empty());
}

#[test]
fn native_errors_expose_stable_codes() {
    use recode_core::Coded;
    let error = recode_ffi::NativeError::Invalid("arguments");
    assert_eq!(error.code(), "native_invalid_argument");
    let unknown = recode_ffi::NativeError::OutcomeUnknown {
        source: Box::new(error),
    };
    assert_eq!(unknown.code(), "outcome_unknown");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn file_metadata_queries_detect_clean_and_marked_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.txt");
    std::fs::write(&path, "hello").unwrap();
    let file = std::fs::File::open(&path).unwrap();
    assert!(!recode_ffi::file_has_visible_xattrs(&file).unwrap());
    assert!(!recode_ffi::file_has_acls(&file).unwrap());

    #[cfg(target_os = "macos")]
    {
        let xattr_status = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "user.recode_test", "value"])
            .arg(&path)
            .status()
            .unwrap();
        if xattr_status.success() {
            assert!(recode_ffi::file_has_visible_xattrs(&file).unwrap());
        }

        let acl_path = dir.path().join("acl.txt");
        std::fs::write(&acl_path, "acl").unwrap();
        let acl_file = std::fs::File::open(&acl_path).unwrap();
        assert!(!recode_ffi::file_has_acls(&acl_file).unwrap());
        let chmod_status = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone deny write"])
            .arg(&acl_path)
            .status()
            .unwrap();
        if chmod_status.success() {
            assert!(recode_ffi::file_has_acls(&acl_file).unwrap());
        }
    }
}

#[test]
fn servers_a_command_must_not_reach_go_into_the_jail_or_are_refused() {
    use recode_core::config::BoothNetwork;
    use recode_ffi::{JailPolicy, NativeError, wrap_jail_with_policy};
    use std::path::{Path, PathBuf};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let socket = [root.join("tui.sock")];
    let wrap = |refused_ports: &[u16], refused_sockets: &[PathBuf]| {
        let policy = JailPolicy {
            root: &root,
            writable: &[],
            protected: &[],
            unreadable: &[],
            git_guard: false,
            home: None,
            home_kept: &[],
            network: BoothNetwork::Allow,
            refused_ports,
            refused_sockets,
        };
        wrap_jail_with_policy(Path::new("/bin/sh"), &policy, &["true".into()])
    };

    // The native list ends at a 0, so one in the middle would drop what follows without a word.
    assert!(matches!(
        wrap(&[8080, 0, 9090], &[]),
        Err(NativeError::Invalid("refused port"))
    ));
    let nul = PathBuf::from(OsString::from_vec(b"bad\0path".to_vec()));
    assert!(matches!(
        wrap(&[], &[nul]),
        Err(NativeError::Invalid("refused socket"))
    ));

    let caps = recode_ffi::probe_jail().unwrap();
    assert_eq!(recode_ffi::can_refuse_servers(), caps.net_refuse);
    if !caps.fs_confine {
        return;
    }
    assert!(!wrap(&[], &[]).unwrap().contains(&"--no-port".into()));
    let wrapped = wrap(&[8080, 9090], &socket);
    if cfg!(target_os = "macos") {
        let wrapped = wrapped.unwrap();
        let given = |name: &str| -> Vec<OsString> {
            let pairs = wrapped.windows(2).filter(|pair| pair[0] == name);
            pairs.map(|pair| pair[1].clone()).collect()
        };
        assert_eq!(given("--no-port"), ["8080", "9090"]);
        assert_eq!(given("--no-socket"), [socket[0].as_os_str()]);
    } else {
        // Landlock cannot refuse one server among all, so the request is refused, never ignored.
        assert!(
            matches!(wrapped, Err(NativeError::Native { status: -4, .. })),
            "{wrapped:?}"
        );
    }
}
