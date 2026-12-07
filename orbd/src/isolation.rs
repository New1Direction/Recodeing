//! First-party Linux boundary. Only our nftables table is managed here.
//! Docker/root on the host remain trusted; project code has neither authority.
use crate::docker::docker;
#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{Result, bail};
use serde_json::Value;
#[cfg(target_os = "linux")]
use serde_json::json;
#[cfg(target_os = "linux")]
use std::io::Write;
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};

pub const NETWORK: &str = "orbd-isolated";
pub const BRIDGE: &str = "orbd-isolated";
pub const CAPS: &[&str] = &[
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "SETGID",
    "SETUID",
    "SYS_CHROOT",
];

pub fn container_args() -> Vec<&'static str> {
    let mut args = vec![
        "--cap-drop",
        "ALL",
        "--sysctl",
        "net.ipv6.conf.all.disable_ipv6=1",
        "--sysctl",
        "net.ipv6.conf.default.disable_ipv6=1",
    ];
    for cap in CAPS {
        args.extend(["--cap-add", cap]);
    }
    args
}

#[cfg(target_os = "linux")]
fn nft(args: &[&str], input: Option<&Value>) -> Result<Value> {
    let mut cmd = if unsafe { libc::geteuid() } == 0 {
        Command::new("nft")
    } else {
        let mut c = Command::new("sudo");
        c.args(["-n", "nft"]);
        c
    };
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("isolation requires nftables and host privilege (sudo -n nft)")?;
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "isolation nftables failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    if out.stdout.is_empty() {
        Ok(Value::Null)
    } else {
        Ok(serde_json::from_slice(&out.stdout)?)
    }
}

#[cfg(target_os = "linux")]
fn eq(left: Value, right: Value) -> Value {
    json!({"match": {"op": "==", "left": left, "right": right}})
}

/// Atomic replacement, then readback of every chain and rule. No global flush,
/// no Docker-managed chains, and no permissive fallback on any failure.
#[cfg(target_os = "linux")]
fn install(family: &str, chains: &[(&str, &str)], rules: Vec<(&str, Vec<Value>)>) -> Result<()> {
    let table = json!({"family": family, "name": "orbd_isolation"});
    let mut batch = vec![
        json!({"add": {"table": table}}),
        json!({"flush": {"table": table}}),
    ];
    let mut expected = vec![];
    for (name, hook) in chains {
        let chain = json!({"family": family, "table": "orbd_isolation", "name": name, "type": "filter", "hook": hook, "prio": -10, "policy": "accept"});
        batch.push(json!({"add": {"chain": chain}}));
        expected.push(json!({"chain": chain}));
    }
    for (chain, expr) in rules {
        let rule =
            json!({"family": family, "table": "orbd_isolation", "chain": chain, "expr": expr});
        batch.push(json!({"add": {"rule": rule}}));
        expected.push(json!({"rule": rule}));
    }
    nft(&["-j", "-f", "-"], Some(&json!({"nftables": batch})))?;
    let actual = nft(&["-j", "list", "table", family, "orbd_isolation"], None)?;
    let mut actual: Vec<Value> = actual["nftables"]
        .as_array()
        .context("nft readback")?
        .iter()
        .filter(|v| v.get("chain").is_some() || v.get("rule").is_some())
        .cloned()
        .collect();
    for entry in &mut actual {
        for obj in entry.as_object_mut().unwrap().values_mut() {
            obj.as_object_mut().unwrap().remove("handle");
        }
    }
    // nft groups rules by chain. Preserve rule order within each chain.
    let key = |v: &Value| {
        v.get("chain")
            .map(|c| format!("0{}", c["name"]))
            .unwrap_or_else(|| format!("1{}", v["rule"]["chain"]))
    };
    expected.sort_by_key(key);
    actual.sort_by_key(key);
    if actual != expected {
        bail!("isolation nftables readback differs from required boundary");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn ensure() -> Result<String> {
    // Same-bridge IPv4 packets must traverse the inet forward hook. Do not
    // change host sysctls or assume Docker enabled this prerequisite.
    if std::fs::read_to_string("/proc/sys/net/bridge/bridge-nf-call-iptables")?.trim() != "1" {
        bail!("isolation requires bridge-nf-call-iptables=1");
    }
    if docker(&["network", "inspect", NETWORK]).is_err() {
        docker(&[
            "network",
            "create",
            "--internal",
            "--driver",
            "bridge",
            "--opt",
            "com.docker.network.bridge.name=orbd-isolated",
            "--opt",
            "com.docker.network.bridge.enable_icc=false",
            "--label",
            "orbd.host=1",
            NETWORK,
        ])?;
    }
    let net: Value = serde_json::from_str(&docker(&["network", "inspect", NETWORK])?)?;
    let n = &net[0];
    if n["Internal"] != true
        || n["EnableIPv6"] != false
        || n["Driver"] != "bridge"
        || n["Options"]["com.docker.network.bridge.name"] != BRIDGE
        || n["Options"]["com.docker.network.bridge.enable_icc"] != "false"
    {
        bail!("existing isolation network does not match hardened profile");
    }
    let gw = n["IPAM"]["Config"][0]["Gateway"]
        .as_str()
        .context("isolation gateway")?
        .to_string();
    let inbound = eq(json!({"meta": {"key": "iifname"}}), json!(BRIDGE));
    install(
        "inet",
        &[("input", "input"), ("forward", "forward")],
        vec![
            (
                "input",
                vec![
                    inbound.clone(),
                    eq(json!({"ct": {"key": "direction"}}), json!("reply")),
                    eq(json!({"ct": {"key": "state"}}), json!("established")),
                    json!({"accept": null}),
                ],
            ),
            (
                "input",
                vec![
                    inbound.clone(),
                    eq(
                        json!({"payload": {"protocol": "ip", "field": "daddr"}}),
                        json!(gw),
                    ),
                    eq(
                        json!({"payload": {"protocol": "tcp", "field": "dport"}}),
                        json!(crate::egress::DEFAULT_PORT),
                    ),
                    json!({"accept": null}),
                ],
            ),
            ("input", vec![inbound.clone(), json!({"drop": null})]),
            ("forward", vec![inbound, json!({"drop": null})]),
            (
                "forward",
                vec![
                    eq(json!({"meta": {"key": "oifname"}}), json!(BRIDGE)),
                    json!({"drop": null}),
                ],
            ),
        ],
    )?;
    Ok(gw)
}

#[cfg(not(target_os = "linux"))]
pub fn ensure() -> Result<String> {
    bail!("host nftables isolation is only supported on Linux (Unsupported on this OS)")
}

/// Reject legacy/adopted or externally weakened containers before execution.
pub fn verify_container(cid: &str, network: &str) -> Result<()> {
    let data: Value = serde_json::from_str(&docker(&["inspect", cid])?)?;
    let c = &data[0];
    let h = &c["HostConfig"];
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim_start_matches("CAP_").to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut caps = strings(&h["CapAdd"]);
    caps.sort();
    let mut wanted: Vec<_> = CAPS.iter().map(|s| s.to_string()).collect();
    wanted.sort();
    if h["Privileged"] != false
        || strings(&h["CapDrop"]) != ["ALL"]
        || caps != wanted
        || h["NetworkMode"] != network
        || h["PidMode"] == "host"
        || h["IpcMode"] == "host"
        || h["RestartPolicy"]["Name"] != "no"
        || h["Sysctls"]["net.ipv6.conf.all.disable_ipv6"] != "1"
        || h["Sysctls"]["net.ipv6.conf.default.disable_ipv6"] != "1"
        || h["Devices"].as_array().is_some_and(|v| !v.is_empty())
        || h["SecurityOpt"].as_array().is_some_and(|v| {
            v.iter()
                .any(|s| s.as_str().is_some_and(|s| s.contains("unconfined")))
        })
        || c["NetworkSettings"]["Networks"]
            .as_object()
            .is_none_or(|n| n.len() != 1 || !n.contains_key(network))
    {
        bail!("container {cid} does not match hardened isolation profile; recreate it");
    }
    Ok(())
}
