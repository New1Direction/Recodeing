use recode_agent::eval::{self, EvalOptions, EvalOutcome};
use recode_llm::{MockError, MockProvider, MockStep};
use std::path::Path;
use std::sync::Arc;

fn options() -> EvalOptions {
    EvalOptions {
        spend_limit: None,
        model: "offline".into(),
        attempts: 1,
        max_requests: 42,
        output_per_request: 1024,
        max_requested_output: Some(42_000),
        project_suite: false,
        code_vm: None,
    }
}

#[tokio::test]
async fn repeated_comparisons_alternate_the_order_of_the_two_arms() {
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        (0..30).map(|_| MockStep::text("No change.")).collect(),
    ));
    let mut settings = options();
    settings.attempts = 2;
    settings.max_requests = 84;
    settings.max_requested_output = Some(84_000);
    let mut order = Vec::new();
    let report = eval::run(provider, settings, |case, arm, attempt| {
        order.push((case.to_owned(), arm.to_owned(), attempt));
    })
    .await
    .unwrap();
    assert_eq!(report.attempts.len(), 12);
    assert_eq!(order[0].1, "single");
    assert_eq!(order[1].1, "swarm");
    assert_eq!(order[2].1, "swarm");
    assert_eq!(order[3].1, "single");
    assert_eq!(
        (order[0].2, order[1].2, order[2].2, order[3].2),
        (1, 1, 2, 2)
    );
}

#[tokio::test]
async fn compares_both_arms_on_identical_fixtures_with_equal_limits() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-eval.json");
    let provider = Arc::new(MockProvider::from_file("mock", &script).unwrap());
    let report = eval::run(provider.clone(), options(), |_, _, _| {})
        .await
        .unwrap();
    assert_eq!(report.format, "recode-eval@v2");
    assert_eq!(report.limits_per_attempt.max_requests, 7);
    assert_eq!(report.limits_per_attempt.max_requested_output, Some(7000));
    assert_eq!(report.attempts.len(), 6);
    assert!(
        report
            .attempts
            .iter()
            .all(|result| result.outcome == EvalOutcome::Passed)
    );
    assert_eq!(
        report
            .attempts
            .iter()
            .filter(|result| result.arm == "single")
            .count(),
        3
    );
    assert_eq!(
        report
            .attempts
            .iter()
            .filter(|result| result.arm == "swarm")
            .count(),
        3
    );
    assert!(
        report
            .attempts
            .iter()
            .all(|result| result.usage.input_tokens.is_none())
    );
    assert_eq!(provider.requests().len(), 21);
    assert!(
        provider
            .requests()
            .iter()
            .all(|request| request.max_output_tokens <= 1024)
    );
}

#[tokio::test]
async fn project_suite_scores_multifile_work_for_both_arms() {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-project-eval.json");
    let provider = Arc::new(MockProvider::from_file("mock", &script).unwrap());
    let mut settings = options();
    settings.project_suite = true;
    let report = eval::run(provider.clone(), settings, |_, _, _| {})
        .await
        .unwrap();
    assert_eq!(report.format, "recode-project-eval@v3");
    assert_eq!(report.attempts.len(), 6);
    assert_eq!(report.limits_per_attempt.max_requests, 7);
    assert!(
        report
            .attempts
            .iter()
            .all(|row| row.outcome == EvalOutcome::Passed)
    );
    let cases: std::collections::HashSet<_> = report.attempts.iter().map(|row| row.case).collect();
    assert_eq!(cases.len(), 3);
    assert!(cases.contains("project-config-rename"));
    assert!(cases.contains("project-port-update"));
    assert!(cases.contains("project-data-summary"));
    assert_eq!(provider.requests().len(), 21);
}

#[tokio::test]
async fn too_small_a_run_budget_is_rejected_before_the_first_request() {
    let provider = Arc::new(MockProvider::with_steps("mock", vec![]));
    let mut settings = options();
    settings.max_requests = 23;
    assert!(matches!(
        eval::run(provider.clone(), settings, |_, _, _| {}).await,
        Err(eval::EvalError::InvalidLimits)
    ));
    assert!(provider.requests().is_empty());
}

#[tokio::test]
async fn unknown_provider_outcome_is_an_error_not_a_failed_fixture() {
    let mut steps = vec![MockStep::fail(MockError::code("outcome_unknown"))];
    steps.extend((0..15).map(|_| MockStep::text("No change.")));
    let provider = Arc::new(MockProvider::with_steps("mock", steps));
    let report = eval::run(provider, options(), |_, _, _| {}).await.unwrap();
    let first = &report.attempts[0];
    assert_eq!(first.outcome, EvalOutcome::Errored);
    assert_eq!(first.detail.as_deref(), Some("outcome_unknown"));
    assert_eq!(first.usage.failed_requests, 1);
    assert!(first.usage.input_tokens.is_none());
    assert!(
        report
            .attempts
            .iter()
            .any(|result| result.outcome == EvalOutcome::Failed)
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn unexpected_guest_exit_is_unscored_in_the_code_suite() {
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let qemu = temp.path().join("fake-qemu");
    fs::write(
        &qemu,
        "#!/usr/bin/python3\nimport re,sys\nb=open(sys.argv[sys.argv.index('-initrd')+1],'rb').read()\nm=re.search(rb'RECODE_VM_RESULT_[0-9a-f]{32}',b).group().decode()\nprint(m+(':'+str(0 if b'/tmp/smoke.c' in b else 137)))\n",
    )
    .unwrap();
    fs::set_permissions(&qemu, fs::Permissions::from_mode(0o755)).unwrap();
    let dummy = temp.path().join("dummy");
    fs::write(&dummy, b"test-only asset").unwrap();
    let asset = |path: &Path| json!({"path":path, "sha256":hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))});
    let config = temp.path().join("vm.json");
    fs::write(
        &config,
        serde_json::to_vec(&json!({"format":"recode-vm@v1", "qemu":asset(&qemu),
        "kernel":asset(&dummy), "busybox":asset(&dummy), "bios":asset(&dummy),
        "linuxboot_dma":asset(&dummy), "kvmvapic":asset(&dummy)}))
        .unwrap(),
    )
    .unwrap();
    let vm = Arc::new(recode_tools::VmConfig::from_file(&config).unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        (0..80).map(|_| MockStep::text("No change.")).collect(),
    ));
    let mut settings = options();
    settings.code_vm = Some(vm);
    let report = eval::run(provider, settings, |_, _, _| {}).await.unwrap();
    assert_eq!(report.format, "recode-code-eval@v4");
    assert_eq!(report.attempts.len(), 6);
    assert!(report.attempts.iter().all(|row| {
        row.outcome == EvalOutcome::Errored && row.detail.as_deref() == Some("vm_check_unknown")
    }));
    assert_eq!(report.paired_summary().unscored, 3);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn compiler_that_discards_program_exit_status_stops_before_model_requests() {
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let qemu = temp.path().join("fake-qemu");
    // Execute the actual preflight shell from the guest archive with a fake compiler that
    // always returns zero, without launching a guest or running any model-written code.
    fs::write(
        &qemu,
        r#"#!/usr/bin/python3
import os, re, subprocess, sys
data = open(sys.argv[sys.argv.index('-initrd') + 1], 'rb').read()
marker = re.search(rb'RECODE_VM_RESULT_[0-9a-f]{32}', data).group().decode()
offset = 0
check = None
while data[offset:offset+6] == b'070701':
    size = int(data[offset+54:offset+62], 16)
    name_size = int(data[offset+94:offset+102], 16)
    name = data[offset+110:offset+110+name_size-1]
    offset = (offset + 110 + name_size + 3) & ~3
    contents = data[offset:offset+size]
    offset = (offset + size + 3) & ~3
    if name == b'check':
        check = contents.decode()
        break
root = os.path.dirname(os.path.realpath(__file__))
if check is None or '/tmp/smoke.c' not in check:
    status = 1
else:
    check = check.replace('/tmp/smoke.c', root + '/smoke.c')
    status = subprocess.run(['/bin/sh', '-c', check],
        env={'PATH': root + ':/usr/bin:/bin', 'HOME': root},
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode
print(marker + ':' + str(status))
"#,
    )
    .unwrap();
    fs::set_permissions(&qemu, fs::Permissions::from_mode(0o755)).unwrap();
    let tcc = temp.path().join("tcc");
    fs::write(&tcc, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&tcc, fs::Permissions::from_mode(0o755)).unwrap();
    let dummy = temp.path().join("dummy");
    fs::write(&dummy, b"test-only asset").unwrap();
    let asset = |path: &Path| json!({"path":path, "sha256":hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))});
    let config = temp.path().join("vm.json");
    fs::write(
        &config,
        serde_json::to_vec(&json!({"format":"recode-vm@v1", "qemu":asset(&qemu),
        "kernel":asset(&dummy), "busybox":asset(&dummy), "bios":asset(&dummy),
        "linuxboot_dma":asset(&dummy), "kvmvapic":asset(&dummy)}))
        .unwrap(),
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps("mock", vec![]));
    let vm = Arc::new(recode_tools::VmConfig::from_file(&config).unwrap());
    let mut settings = options();
    settings.code_vm = Some(vm);
    assert!(matches!(
        eval::run(provider.clone(), settings, |_, _, _| {}).await,
        Err(eval::EvalError::Infrastructure)
    ));
    assert!(provider.requests().is_empty());
}

#[tokio::test]
async fn missing_vm_compiler_stops_before_any_model_request() {
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let qemu = temp.path().join("fake-qemu");
    fs::write(&qemu, "#!/usr/bin/python3\nimport re,sys\nb=open(sys.argv[sys.argv.index('-initrd')+1],'rb').read()\nm=re.search(rb'RECODE_VM_RESULT_[0-9a-f]{32}',b).group().decode()\nprint(m+':1')\n").unwrap();
    fs::set_permissions(&qemu, fs::Permissions::from_mode(0o755)).unwrap();
    let dummy = temp.path().join("dummy");
    fs::write(&dummy, b"test-only asset").unwrap();
    let asset = |path: &Path| json!({"path":path, "sha256":hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))});
    let config = temp.path().join("vm.json");
    fs::write(
        &config,
        serde_json::to_vec(&json!({"format":"recode-vm@v1", "qemu":asset(&qemu),
        "kernel":asset(&dummy), "busybox":asset(&dummy), "bios":asset(&dummy),
        "linuxboot_dma":asset(&dummy), "kvmvapic":asset(&dummy)}))
        .unwrap(),
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps("mock", vec![]));
    let vm = Arc::new(recode_tools::VmConfig::from_file(&config).unwrap());
    let mut incompatible = options();
    incompatible.project_suite = true;
    incompatible.code_vm = Some(vm.clone());
    assert!(matches!(
        eval::run(provider.clone(), incompatible, |_, _, _| {}).await,
        Err(eval::EvalError::InvalidSuite)
    ));
    assert!(provider.requests().is_empty());
    let mut settings = options();
    settings.code_vm = Some(vm);
    assert!(matches!(
        eval::run(provider.clone(), settings, |_, _, _| {}).await,
        Err(eval::EvalError::Infrastructure)
    ));
    assert!(provider.requests().is_empty());
}
