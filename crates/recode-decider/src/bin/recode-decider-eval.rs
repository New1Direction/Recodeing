//! Evaluate labelled cases against an explicitly started local server, or report saved observations.
use anyhow::{Context, bail};
use recode_core::Decider;
use recode_decider::{Case, Observation, StrandsDecider, report, validate_case};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: recode-decider-eval run CASES.json http://127.0.0.1:8000/v1/systemone THRESHOLD\n       recode-decider-eval report OBSERVATIONS.json THRESHOLD";
    let (observations, threshold) = match args.get(1).map(String::as_str) {
        Some("run") if args.len() == 5 => {
            let threshold: f64 = args[4].parse().context("invalid threshold")?;
            report(Vec::new(), threshold)?; // Validate before sending any case.
            let cases: Vec<Case> =
                serde_json::from_slice(&std::fs::read(&args[2]).context("read cases")?)
                    .context("parse cases")?;
            if cases.is_empty() {
                bail!("the case set is empty");
            }
            let mut ids = BTreeSet::new();
            for case in &cases {
                validate_case(case).with_context(|| format!("invalid case {}", case.id))?;
                if !ids.insert(&case.id) {
                    bail!("duplicate case id: {}", case.id);
                }
            }
            let decider = StrandsDecider::new(&args[3], Duration::from_secs(30))?;
            let mut observations = Vec::with_capacity(cases.len());
            for case in cases {
                let start = Instant::now();
                let decision = decider
                    .decide(&case.request)
                    .await
                    .with_context(|| format!("case {} failed; no report produced", case.id))?;
                observations.push(Observation {
                    id: case.id,
                    expected: case.expected,
                    choice: decision.choice,
                    confidence: decision.confidence,
                    elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                    model: Some(decision.model),
                    input_tokens: decision.usage.input_tokens,
                    output_tokens: decision.usage.output_tokens,
                });
            }
            (observations, threshold)
        }
        Some("report") if args.len() == 4 => {
            let threshold: f64 = args[3].parse().context("invalid threshold")?;
            let data = std::fs::read(&args[2]).context("read observations")?;
            let observations: Vec<Observation> =
                serde_json::from_slice(&data).context("parse observations")?;
            (observations, threshold)
        }
        _ => bail!(usage),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&report(observations, threshold)?)?
    );
    Ok(())
}
