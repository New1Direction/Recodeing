//! A fake MCP server on stdin and stdout, for this crate's tests only.
//!
//! Newline-delimited JSON-RPC, one message per line. What it answers is decided by
//! `protocol.rs`; this file only moves lines.
//!
//! ```text
//! recode-mcp-fake-server [--era modern|handshake] [--garbage] [--hang] [--ignore-eof]
//!                        [--odd-tools] [--exit-at-start CODE] [--stderr-at-start TEXT]
//!                        [--identity-from-env NAME] [--identity-prefix COUNT]
//!                        [--subscription-error-from-env NAME]
//!                        [--subscription-error-after-ack]
//!                        [--subscription-decline] [--subscription-ack-delay MS]
//!                        [--subscription-end-after-ack] [--subscription-end-delay MS]
//!                        [--subscription-end-before-crash]
//!                        [--method-log FILE]
//! ```
//!
//! | Flag | Behaviour |
//! | --- | --- |
//! | `--era` | Which protocol era to speak. Default `modern`. |
//! | `--garbage` | Print lines that are not JSON-RPC before and between real messages. |
//! | `--hang` | Read everything, answer nothing. |
//! | `--ignore-eof` | Keep running after stdin closes, until signalled. |
//! | `--odd-tools` | Also list tools with a schema that is not an object, no schema, or no name. |
//! | `--exit-at-start CODE` | Exit with `CODE` at once, before reading anything. |
//! | `--stderr-at-start TEXT` | Write `TEXT` to stderr first. |
//! | `--identity-from-env NAME` | Use an environment value for the server identity. |
//! | `--identity-prefix COUNT` | Prefix the identity with up to 10,000 `x` bytes. |
//! | `--subscription-error-from-env NAME` | Repeat an environment value in a subscription error. |
//! | `--subscription-error-after-ack` | Emit that error after acknowledging a subscription. |
//! | `--subscription-decline` | Acknowledge without accepting the requested notification. |
//! | `--subscription-ack-delay MS` | Delay the acknowledgment. |
//! | `--subscription-end-after-ack` | Finish the subscription after acknowledging it. |
//! | `--subscription-end-delay MS` | Delay the final result or error after acknowledgment. |
//! | `--subscription-end-before-crash` | Finish subscriptions 100 ms before a crash. |
//! | `--method-log FILE` | Append received method names to a file. |

mod protocol;

use protocol::{Action, Era, Fake};
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn write_line(out: &Mutex<std::io::Stdout>, line: &str) {
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    // A closed pipe means the client is gone; there is nobody left to tell.
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn main() {
    let mut era = Era::Modern;
    let mut garbage = false;
    let mut hang = false;
    let mut ignore_eof = false;
    let mut odd_tools = false;
    let mut identity_env = None;
    let mut identity_prefix = 0usize;
    let mut subscription_error_env = None;
    let mut subscription_error_after_ack = false;
    let mut subscription_declined = false;
    let mut subscription_ack_delay_ms = 0u64;
    let mut subscription_end_after_ack = false;
    let mut subscription_end_delay_ms = 30u64;
    let mut subscription_end_before_crash = false;
    let mut method_log = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--era" => {
                era = match args.next().as_deref() {
                    Some("handshake") => Era::Handshake,
                    _ => Era::Modern,
                }
            }
            "--garbage" => garbage = true,
            "--hang" => hang = true,
            "--ignore-eof" => ignore_eof = true,
            "--odd-tools" => odd_tools = true,
            "--identity-from-env" => identity_env = args.next(),
            "--subscription-error-from-env" => subscription_error_env = args.next(),
            "--subscription-error-after-ack" => subscription_error_after_ack = true,
            "--subscription-decline" => subscription_declined = true,
            "--subscription-ack-delay" => {
                subscription_ack_delay_ms = args.next().and_then(|n| n.parse().ok()).unwrap_or(0)
            }
            "--subscription-end-after-ack" => subscription_end_after_ack = true,
            "--subscription-end-before-crash" => subscription_end_before_crash = true,
            "--subscription-end-delay" => {
                subscription_end_delay_ms = args.next().and_then(|n| n.parse().ok()).unwrap_or(30)
            }
            "--method-log" => method_log = args.next(),
            "--identity-prefix" => {
                identity_prefix = args.next().and_then(|n| n.parse().ok()).unwrap_or(0)
            }
            "--exit-at-start" => {
                let code = args.next().and_then(|code| code.parse().ok()).unwrap_or(1);
                eprintln!("fake server: refusing to start (exit {code})");
                std::process::exit(code);
            }
            "--stderr-at-start" => eprintln!("{}", args.next().unwrap_or_default()),
            other => {
                eprintln!("fake server: unknown argument `{other}`");
                std::process::exit(64);
            }
        }
    }

    let out = Arc::new(Mutex::new(std::io::stdout()));
    let identity = identity_env
        .and_then(|name| std::env::var(name).ok())
        .map(|value| format!("{}{}", "x".repeat(identity_prefix.min(10_000)), value));
    let subscription_error = subscription_error_env.and_then(|name| std::env::var(name).ok());
    let fake = Arc::new(
        Fake::new(era)
            .with_odd_tools(odd_tools)
            .with_identity(identity)
            .with_subscription_error(subscription_error)
            .with_subscription_error_after_ack(subscription_error_after_ack)
            .with_subscription_end_before_crash(subscription_end_before_crash)
            .with_subscription_controls(
                subscription_declined,
                subscription_ack_delay_ms,
                subscription_end_after_ack,
                subscription_end_delay_ms,
            ),
    );
    let mut method_log = method_log.map(|path| {
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            Ok(file) => file,
            Err(error) => {
                eprintln!("fake server: cannot open method log: {error}");
                std::process::exit(1);
            }
        }
    });
    if garbage {
        write_line(&out, "Starting fake server v1.0 ...");
        write_line(&out, "{ this is not json");
        write_line(&out, "");
        write_line(&out, "\u{1b}[32mready\u{1b}[0m");
    }

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if hang {
            continue;
        }
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if let (Some(log), Some(method)) = (
            &mut method_log,
            message.get("method").and_then(|value| value.as_str()),
        ) && writeln!(log, "{method}").is_err()
        {
            eprintln!("fake server: cannot write method log");
            std::process::exit(1);
        }
        for action in fake.handle(&message) {
            match action {
                Action::Send(message) => {
                    write_line(&out, &message.to_string());
                    if garbage {
                        write_line(&out, "log: handled a message");
                    }
                }
                Action::SendLater {
                    delay_ms,
                    id,
                    message,
                } => {
                    let out = out.clone();
                    let fake = fake.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(delay_ms));
                        if !fake.is_cancelled(&id) {
                            write_line(&out, &message.to_string());
                        }
                    });
                }
                Action::Stderr(text) => eprintln!("{text}"),
                Action::Exit(code) => {
                    if subscription_end_before_crash {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    std::process::exit(code)
                }
            }
        }
    }

    // stdin closed: a well-behaved server exits. `--ignore-eof` makes it one that does not.
    if ignore_eof {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
