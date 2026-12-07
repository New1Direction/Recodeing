//! Thin wrapper over the docker CLI.
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;
use std::process::Command;

pub fn docker(args: &[&str]) -> Result<String> {
    let out = Command::new("docker")
        .args(args)
        .output()
        .context("spawn docker")?;
    if !out.status.success() {
        bail!(
            "docker {} failed: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawInspect {
    id: String,
    name: String,
    state: RawState,
    config: RawConfig,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawState {
    running: bool,
    paused: bool,
    started_at: String,
    exit_code: i64,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConfig {
    labels: Option<HashMap<String, String>>,
    image: String,
}

#[derive(Debug, Clone)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub running: bool,
    pub paused: bool,
    pub started_at: String,
    pub exit_code: i64,
    pub labels: HashMap<String, String>,
    pub image: String,
}

pub fn inspect(name_or_id: &str) -> Result<Option<Container>> {
    let out = Command::new("docker")
        .args(["container", "inspect", name_or_id])
        .output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("No such") || err.contains("no such") {
            return Ok(None);
        }
        bail!("docker inspect {name_or_id}: {}", err.trim());
    }
    let mut v: Vec<RawInspect> = serde_json::from_slice(&out.stdout)?;
    let r = v.pop().context("empty inspect")?;
    Ok(Some(Container {
        id: r.id,
        name: r.name.trim_start_matches('/').to_string(),
        running: r.state.running,
        paused: r.state.paused,
        started_at: r.state.started_at,
        exit_code: r.state.exit_code,
        labels: r.config.labels.unwrap_or_default(),
        image: r.config.image,
    }))
}

/// Containers carrying `label=value` (any state).
pub fn list_by_label(label: &str, value: &str) -> Result<Vec<String>> {
    let out = docker(&[
        "ps",
        "-aq",
        "--no-trunc",
        "--filter",
        &format!("label={label}={value}"),
    ])?;
    Ok(out
        .lines()
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .collect())
}

/// Resolve an image reference to an immutable `repo@sha256:...`, pulling if needed.
pub fn resolve_image(image: &str) -> Result<(String, String)> {
    if docker(&["image", "inspect", image]).is_err() {
        docker(&["pull", "-q", image])?;
    }
    let digests = docker(&[
        "image",
        "inspect",
        "--format",
        "{{json .RepoDigests}}",
        image,
    ])?;
    let digests: Vec<String> = serde_json::from_str(&digests).unwrap_or_default();
    let id = docker(&["image", "inspect", "--format", "{{.Id}}", image])?;
    let pinned = digests
        .into_iter()
        .next()
        .unwrap_or_else(|| image.to_string());
    Ok((pinned, id))
}
