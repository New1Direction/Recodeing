//! The check in a fresh sandbox: the clean base, the final diff, and the protected paths put back.

use crate::coder::{PROJECT_ROOT, Run, excerpt, run_dir, shell_quote};
use crate::host::{Host, OrbRec};
use anyhow::{Context, Result, bail};
use recode_tape::checkout::git_command;
use std::path::Path;
use std::process::{Command, Stdio};

pub(crate) fn independent_check(
    h: &Host,
    rec: &OrbRec,
    run: &Run,
    seq: i64,
    diff: &Path,
) -> Result<(i64, String, String)> {
    let snapshot = rec
        .env_key
        .as_deref()
        .and_then(|k| h.lookup_snapshot(k).ok().flatten())
        .map(|(img, _)| img);
    let (image, have_source) = match snapshot {
        Some(img) => (img, true),
        None => (rec.image.clone().context("orb has no image")?, false),
    };
    let name = format!("orbd-verify-{}-{seq}", run.id);
    let _ = crate::docker::docker(&["rm", "-f", &name]);
    let stage = run_dir(&h.home, &run.id).join(format!("verify-{seq}"));
    struct Cleanup<'a>(&'a Host, &'a str, &'a Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.conn.execute(
                "DELETE FROM egress_credentials WHERE orb = ?1",
                [self.1.trim_start_matches("orbd-")],
            );
            let _ = crate::docker::docker(&["rm", "-f", self.1]);
            let _ = std::fs::remove_dir_all(self.2);
        }
    }
    let _cleanup = Cleanup(h, &name, &stage);
    h.ensure_network()?;
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage)?;
    std::fs::copy(diff, stage.join("final.diff"))?;
    let restore: String = run
        .protect
        .iter()
        .map(|p| {
            format!(
                "git checkout -q {} -- {} 2>/dev/null || true\n",
                run.base_commit,
                shell_quote(p)
            )
        })
        .collect();
    let setup = if have_source {
        ""
    } else {
        "[ -x .agents/setup ] && ./.agents/setup >/tmp/setup.log 2>&1\n"
    };
    let script = format!(
        "set -e\ncd {PROJECT_ROOT}\ngit checkout -q -f {base}\ngit clean -fdq\n{setup}\
         if [ -s /tmp/orbd-verify/final.diff ]; then git apply --binary --whitespace=nowarn /tmp/orbd-verify/final.diff; fi\n{restore}\
         echo \"[orbd-verify] fresh sandbox, base {base}, $(git status --porcelain | wc -l) changed paths\"\nset +e\n\
         timeout {t} bash -c {cmd}\ncode=$?\necho \"[orbd-verify] exit $code\"\nexit $code\n",
        base = run.base_commit,
        t = 900,
        cmd = shell_quote(&run.verify_command),
    );
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    let user = format!("{uid}:{gid}");
    // The verifier gets the same resources as the orb it checks: a project
    // whose tests need a 2-4 GB build must not fail verification for lack of memory.
    let sz = crate::host::size(&rec.size).unwrap_or(crate::host::SIZES[0]);
    let mut args = vec![
        "create",
        "--name",
        &name,
        "--label",
        "orbd.verify=1",
        "--user",
        &user,
        "--cpus",
        sz.cpus,
        "--memory",
        sz.memory,
        "--pids-limit",
        sz.pids,
        "--network",
        crate::isolation::NETWORK,
    ];
    args.extend(crate::isolation::container_args());
    args.extend(["--entrypoint", "sleep", image.as_str(), "infinity"]);
    crate::docker::docker(&args)?;
    crate::isolation::verify_container(&name, crate::isolation::NETWORK)?;
    if !have_source {
        // No prepared snapshot: copy a clean clone of the source in.
        let tmp = stage.join("src");
        let st = git_command()
            .args(["clone", "-q", "--no-hardlinks"])
            .arg(&rec.repo)
            .arg(tmp.join("project"))
            .status()?;
        if !st.success() {
            bail!("clone for verification failed");
        }
        let mut tar = Command::new("tar")
            .arg("-C")
            .arg(&tmp)
            .args(["-cf", "-", "project"])
            .stdout(Stdio::piped())
            .spawn()?;
        let o = Command::new("docker")
            .args(["cp", "-", &format!("{name}:/workspace/")])
            .stdin(tar.stdout.take().unwrap())
            .output()?;
        tar.wait()?;
        if !o.status.success() {
            bail!("docker cp: {}", String::from_utf8_lossy(&o.stderr));
        }
    }
    let o = Command::new("docker")
        .args([
            "cp",
            &stage.to_string_lossy(),
            &format!("{name}:/tmp/orbd-verify"),
        ])
        .output()?;
    if !o.status.success() {
        bail!("docker cp diff: {}", String::from_utf8_lossy(&o.stderr));
    }
    let env = crate::egress::verifier_env(h, &rec.name, &run.id, name.trim_start_matches("orbd-"))?;
    crate::docker::docker(&["start", &name])?;
    // Runtime exec environment, never image/container configuration or source.
    let mut command = Command::new("timeout");
    command.args(["960", "docker", "exec"]);
    for (k, v) in env {
        command.args(["-e", &format!("{k}={v}")]);
    }
    let out = command.args([&name, "bash", "-c", &script]).output()?;
    let code = out.status.code().unwrap_or(-1) as i64;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((code, excerpt(&log, 16_000), image))
}
