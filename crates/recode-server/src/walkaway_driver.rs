use super::cost;

/// The program and arguments for `provider`, which may spend `limit` millionths of a dollar.
pub(super) fn build_provider_command(
    provider: &str,
    model: &str,
    prompt: &str,
    limit: u64,
) -> (String, Vec<String>) {
    let mut limit = cost::limit_args(provider, limit);
    match provider {
        "claude" => {
            let mut args = vec![
                "-p".to_string(),
                prompt.to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
            ];
            args.append(&mut limit);
            if !model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            ("claude".to_string(), args)
        }
        "codex" => {
            let mut args = vec!["exec".to_string(), "--json".to_string()];
            if !model.trim().is_empty() {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
            ("codex".to_string(), args)
        }
        "opencode" => {
            let mut args = vec![
                "run".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ];
            if !model.trim().is_empty() && model != "opencode/default" {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
            ("opencode".to_string(), args)
        }
        _ => {
            let mut args = vec![
                "--stream-json".to_string(),
                "--full-auto".into(),
                "--booth-network=deny".into(),
                "--no-push".into(),
            ];
            if !model.trim().is_empty() {
                args.push(format!("--model={model}"));
            }
            args.append(&mut limit);
            args.push(format!("--prompt={prompt}"));
            ("recode".to_string(), args)
        }
    }
}

#[test]
fn guarded_driver_keeps_prompt_data_and_enforces_budget() {
    let (_, args) = build_provider_command("recode", "", "--booth=off", 42);
    assert_eq!(
        args,
        [
            "--stream-json",
            "--full-auto",
            "--booth-network=deny",
            "--no-push",
            "--max-cost",
            "0.000042",
            "--prompt=--booth=off"
        ]
    );
    assert!(super::check_driver("unknown").is_err());
}
