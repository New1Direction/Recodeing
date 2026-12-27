//! What the arguments of a command alone say, for the commands that are more than a row in a table.

use super::super::CommandClass::{self, Catastrophic, Destructive, Outward};
use super::super::arguments::{is_python, is_remote_spec};
use super::super::rows::{AWS_WRITES, DEPLOY, PUBLISH, REMOVE_INFRA};
use super::Call;

/// The class, the category and the reason of a finding.
type Noticed = (CommandClass, &'static str, &'static str);

const DEPLOYS: Option<Noticed> = Some((Outward, "deploy", DEPLOY));
const PUBLISHES: Option<Noticed> = Some((Outward, "publish", PUBLISH));

pub(super) fn by_arguments(call: &Call<'_>) -> Option<Noticed> {
    match call.name {
        "aws" if changes_aws(call) => {
            Some((Outward, "deploy", "it changes resources in an AWS account"))
        }
        "gcloud" if deploys_to_gcloud(call) => DEPLOYS,
        "vercel" if deploys_to_vercel(call) => DEPLOYS,
        "terraform" | "tofu" | "terragrunt" if call.first() == Some("apply") => {
            if call.has("-destroy") || call.has("--destroy") {
                Some((Destructive, "infra", REMOVE_INFRA))
            } else {
                DEPLOYS
            }
        }
        "ansible-playbook" if !only_looks_at_a_playbook(call) => Some((
            Outward,
            "deploy",
            "it runs a playbook against other machines",
        )),
        "cap" if call.any_positional(|p| p == "deploy" || p.ends_with(":deploy")) => DEPLOYS,
        "surge" | "gh-pages" => DEPLOYS,
        "mvn" | "mvnw" if call.any_positional(is_maven_release) => PUBLISHES,
        "gradle" | "gradlew" if call.any_positional(is_gradle_publish) => PUBLISHES,
        "sbt" if call.any_positional(is_sbt_publish) => PUBLISHES,
        "ssh" if !call.positional.is_empty() && !call.has("-V") => {
            Some((Outward, "remote", "it runs on another machine"))
        }
        "scp" | "sftp" | "rsync" if call.any_positional(is_remote_spec) => Some((
            Outward,
            "remote",
            "it copies files to or from another machine",
        )),
        "diskutil" if call.any_positional(erases_a_disk) => {
            Some((Catastrophic, "disk", "it erases or repartitions a disk"))
        }
        "redis-cli" if call.any_positional(empties_redis) => Some((
            Destructive,
            "database",
            "it deletes every key in a Redis database",
        )),
        "mysqladmin" if call.positional.contains(&"drop") => {
            Some((Destructive, "database", "it deletes a database"))
        }
        "crontab" if call.has("-r") => Some((
            Destructive,
            "system",
            "it deletes every scheduled job of this user",
        )),
        _ => None,
    }
}

/// `python manage.py flush`.
pub(super) fn empties_a_django_database(call: &Call<'_>) -> bool {
    is_python(call.name)
        && call.first().is_some_and(|p| p.ends_with("manage.py"))
        && matches!(call.positional.get(1), Some(&("flush" | "reset_db")))
}

pub(super) fn deletes_compose_volumes(call: &Call<'_>) -> bool {
    matches!(call.name, "docker" | "podman")
        && call.positional.starts_with(&["compose", "down"])
        && (call.has("-v") || call.has("--volumes"))
}

fn changes_aws(call: &Call<'_>) -> bool {
    let service = call.first().unwrap_or("");
    let operation = call.positional.get(1).copied().unwrap_or("");
    if service == "s3" {
        return matches!(operation, "cp" | "mv" | "rm" | "sync" | "rb" | "mb");
    }
    AWS_WRITES
        .iter()
        .any(|prefix| operation.starts_with(prefix))
}

fn deploys_to_gcloud(call: &Call<'_>) -> bool {
    let mut pairs = call.positional.windows(2);
    call.positional.contains(&"deploy") || pairs.any(|pair| pair == ["builds", "submit"])
}

fn deploys_to_vercel(call: &Call<'_>) -> bool {
    let only_asks = ["--help", "-h", "--version", "-v"];
    let deploys = match call.first() {
        None => !only_asks.into_iter().any(|flag| call.has(flag)),
        Some(sub) => matches!(
            sub,
            "deploy" | "promote" | "rollback" | "redeploy" | "alias"
        ),
    };
    deploys || call.has("--prod")
}

fn only_looks_at_a_playbook(call: &Call<'_>) -> bool {
    let looks = [
        "--check",
        "-C",
        "--syntax-check",
        "--list-tasks",
        "--list-hosts",
    ];
    looks.into_iter().any(|flag| call.has(flag))
}

fn is_maven_release(goal: &str) -> bool {
    goal == "deploy" || goal.starts_with("release:") || goal.starts_with("deploy:")
}

fn is_gradle_publish(task: &str) -> bool {
    let task = task.rsplit(':').next().unwrap_or(task);
    task.starts_with("publish") && !task.contains("Local")
}

fn is_sbt_publish(task: &str) -> bool {
    matches!(
        task,
        "publish" | "publishSigned" | "+publish" | "+publishSigned"
    )
}

fn erases_a_disk(verb: &str) -> bool {
    matches!(
        verb.to_lowercase().as_str(),
        "erasedisk"
            | "erasevolume"
            | "reformat"
            | "partitiondisk"
            | "zerodisk"
            | "randomdisk"
            | "secureerase"
            | "deletecontainer"
            | "deletevolume"
    )
}

fn empties_redis(word: &str) -> bool {
    word.eq_ignore_ascii_case("flushall") || word.eq_ignore_ascii_case("flushdb")
}
