//! Test harness: a real git project, a real bots database, real processes, and a fake `recode`
//! that replays scripted lead replies and runs a scripted worker edit. No model, no network.

#![allow(dead_code)]

use recode_bots::agent::Isolation;
use recode_bots::commands;
use recode_bots::controller::{Config, Controller};
use recode_bots::github::FakeGitHub;
use recode_bots::linear::FakeLinear;
use recode_bots::model::{Bot, BotLimits, BotPolicy, NewBot, Task, TaskState};
use recode_bots::slack::FakeSlack;
use recode_bots::store::{events, inbox, tasks};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const FAKE_RECODE: &str = r#"#!/bin/sh
# bump COUNTER [CONTEXT]: count one run. Done under a mkdir lock (parallel workers), the new value
# replaced with mv so a reader never sees a half-written file, and a lead's context saved before
# the count is published, so "count >= n" means lead_ctx_n.md exists. A lock left by a killed
# process is broken after about three seconds.
bump() {
  i=0
  while ! mkdir "$FAKE_DIR/.lock" 2>/dev/null; do
    i=$((i + 1))
    if [ "$i" -gt 300 ]; then rmdir "$FAKE_DIR/.lock" 2>/dev/null; i=0; fi
    sleep 0.01
  done
  c=$(cat "$FAKE_DIR/$1" 2>/dev/null || echo 0)
  c=$((c + 1))
  if [ -n "$2" ]; then cp "$2" "$FAKE_DIR/lead_ctx_$c.md"; fi
  echo "$c" > "$FAKE_DIR/$1.tmp" && mv "$FAKE_DIR/$1.tmp" "$FAKE_DIR/$1"
  rmdir "$FAKE_DIR/.lock"
  echo "$c"
}
role=worker
ctx=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--gate" ] && [ "$arg" = "ask" ]; then role=lead; fi
  if [ "$prev" = "--context-file" ]; then ctx="$arg"; fi
  prev="$arg"
done
if [ "$role" = "lead" ]; then
  n=$(bump lead_count "$ctx")
  if [ -f "$FAKE_DIR/lead/$n.json" ]; then
    cat "$FAKE_DIR/lead/$n.json"
  else
    echo '{"ok":true,"text":"Nothing more to do.","usage":{"requests":1}}'
  fi
  exit 0
fi
w=$(bump worker_count)
if [ -f "$FAKE_DIR/worker_$w.sh" ]; then sh "$FAKE_DIR/worker_$w.sh" "$@"; else sh "$FAKE_DIR/worker.sh" "$@"; fi
code=$?
# A worker whose cost is known says it, as `recode` does, also when it fails.
spent=$(cat "$FAKE_DIR/spent" 2>/dev/null || echo null)
if [ "$code" != 0 ]; then
  echo '{"ok":false,"error":"worker script failed","usage":{"requests":1,"spent_micro_usd":'"$spent"'}}'
  exit "$code"
fi
echo '{"ok":true,"text":"Changed the files as asked.","usage":{"requests":2,"spent_micro_usd":'"$spent"'}}'
"#;

pub struct Harness {
    pub tmp: tempfile::TempDir,
    pub project: PathBuf,
    pub data: PathBuf,
    pub fake: PathBuf,
    pub github: Arc<FakeGitHub>,
    pub linear: Arc<FakeLinear>,
    pub slack: Arc<FakeSlack>,
    pub ctl: Controller,
}

pub fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

impl Harness {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("README.md"), "hello\n").unwrap();
        std::fs::write(project.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(project.join("src/other.rs"), "pub fn b() {}\n").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-q", "--no-gpg-sign", "-m", "init"]);
        let fake = tmp.path().join("fake");
        std::fs::create_dir_all(fake.join("lead")).unwrap();
        let bin = fake.join("recode");
        std::fs::write(&bin, FAKE_RECODE).unwrap();
        Command::new("chmod").arg("+x").arg(&bin).status().unwrap();
        std::fs::write(
            fake.join("worker.sh"),
            "printf 'hello fixed\\n' > README.md\n",
        )
        .unwrap();
        let data = tmp.path().join("bots");
        let mut cfg = Config::new(data.clone(), bin, Isolation::WorktreeOnly);
        cfg.extra_env = vec![("FAKE_DIR".into(), fake.clone().into())];
        cfg.kill_grace_ms = 200;
        let github = Arc::new(FakeGitHub::default());
        let linear = Arc::new(FakeLinear::default());
        let slack = Arc::new(FakeSlack::default());
        let conn = recode_bots::db::open(&data.join("bots.db")).unwrap();
        let ctl = Controller::new(conn, cfg, github.clone())
            .with_connectors(linear.clone(), slack.clone());
        Self {
            tmp,
            project,
            data,
            fake,
            github,
            linear,
            slack,
            ctl,
        }
    }

    /// A second controller on the same database (a restarted dashboard).
    pub fn restart(&mut self, owner: &str) {
        let mut cfg = self.ctl.config().clone();
        cfg.owner = owner.to_owned();
        let conn = recode_bots::db::open(&self.data.join("bots.db")).unwrap();
        self.ctl = Controller::new(conn, cfg, self.github.clone())
            .with_connectors(self.linear.clone(), self.slack.clone());
    }

    pub fn bot(&self, policy: BotPolicy, limits: BotLimits, verify: &str) -> Bot {
        commands::create_bot(
            self.ctl.conn(),
            &NewBot {
                name: "Keeper".into(),
                responsibility: "Keep the README right".into(),
                project_path: self.project.display().to_string(),
                repos: vec!["acme/app".into()],
                verify_command: verify.into(),
                policy: Some(policy),
                limits: Some(limits),
                ..NewBot::default()
            },
        )
        .unwrap()
    }

    pub fn default_bot(&self) -> Bot {
        self.bot(
            BotPolicy::default(),
            BotLimits::default(),
            "grep -q fixed README.md",
        )
    }

    /// Script the lead agent's `n`th reply. `block` is the JSON inside the actions block.
    pub fn lead_says(&self, n: u32, reply: &str, block: serde_json::Value) {
        let text = format!(
            "{reply}\n\n```json\n{}\n```\n",
            serde_json::to_string(&block).unwrap()
        );
        let line = serde_json::json!({"ok": true, "text": text, "usage": {"requests": 1}});
        std::fs::write(
            self.fake.join("lead").join(format!("{n}.json")),
            line.to_string(),
        )
        .unwrap();
    }

    /// Script a raw lead output line (for failures).
    pub fn lead_raw(&self, n: u32, line: &str) {
        std::fs::write(self.fake.join("lead").join(format!("{n}.json")), line).unwrap();
    }

    pub fn worker_does(&self, n: Option<u32>, script: &str) {
        let name = n.map_or("worker.sh".to_owned(), |n| format!("worker_{n}.sh"));
        std::fs::write(self.fake.join(name), script).unwrap();
    }

    pub fn lead_count(&self) -> u32 {
        std::fs::read_to_string(self.fake.join("lead_count"))
            .map(|s| s.trim().parse().unwrap())
            .unwrap_or(0)
    }

    /// Tick until `done` holds, or panic after `secs`.
    pub fn until(&mut self, secs: u64, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            self.ctl.tick().unwrap();
            if done(self) {
                return;
            }
            if start.elapsed() > Duration::from_secs(secs) {
                let log: Vec<String> = self
                    .all_events()
                    .iter()
                    .map(|e| format!("{} {} {}", e.seq, e.kind, e.text))
                    .collect();
                panic!("timed out waiting for {what}\n{}", log.join("\n"));
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    pub fn all_events(&self) -> Vec<recode_bots::model::Event> {
        let mut out = Vec::new();
        for bot in recode_bots::store::bots::list(self.ctl.conn()).unwrap() {
            out.extend(events::tail(self.ctl.conn(), &bot.id, 500).unwrap());
        }
        out
    }

    pub fn task_by_key(&self, bot: &Bot, key: &str) -> Option<Task> {
        tasks::find_by_key(self.ctl.conn(), &bot.id, key).unwrap()
    }

    pub fn task_state(&self, bot: &Bot, key: &str) -> Option<TaskState> {
        self.task_by_key(bot, key).map(|t| t.state)
    }

    pub fn pending(&self, bot: &Bot) -> Vec<recode_bots::model::InboxItem> {
        inbox::list(self.ctl.conn(), Some(&bot.id), true).unwrap()
    }

    pub fn has_event(&self, kind: &str) -> bool {
        self.all_events().iter().any(|e| e.kind == kind)
    }
}

/// A plan that creates one task editing the README.
pub fn plan_readme() -> serde_json::Value {
    serde_json::json!({
        "format": "recode-bot-actions@v1",
        "reply": "I will fix the README.",
        "tasks": [{"key": "readme", "title": "Fix README", "objective": "Say fixed in the README",
                   "acceptance": ["README mentions fixed"], "write_scope": ["README.md"]}]
    })
}

pub fn accept(key: &str) -> serde_json::Value {
    serde_json::json!({
        "format": "recode-bot-actions@v1",
        "reply": "The patch looks right and the checks pass.",
        "accept": [{"task": key, "note": "Matches the request."}]
    })
}
