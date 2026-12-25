//! `check_sources` with claims: whether the evidence says what the answer says.

use super::{Channels, Done, RiffTool, Stop, blocking_work, failed, parse};
use crate::*;
use recode_core::CallFacts;
use recode_studio::evidence::{self, Evidence, Verdict};
use serde_json::json;
use std::collections::BTreeMap;

const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;

struct Input {
    evidence: Evidence,
    report: String,
    save: String,
}

/// The evidence and the two fields next to it. They are taken apart by hand so that a misspelt
/// field is still an error, which serde does not check for flattened structs.
fn split(input: &Value) -> Result<Input, Stop> {
    let mut evidence = input.clone();
    let mut take = |key: &str| match evidence.as_object_mut().and_then(|map| map.remove(key)) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(Stop::Input(format!("`{key}` is text"))),
    };
    let (report, save) = (take("report")?, take("save")?);
    Ok(Input {
        evidence: parse(&evidence)?,
        report,
        save,
    })
}

impl Agent {
    pub(super) async fn check_sources(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Done {
        if call.input.get("claims").is_none() {
            return self.check_written(tool, call, channels, ask, cancel).await;
        }
        let input = split(&call.input)?;
        let mut facts = CallFacts::default();
        let project_file = |named: &str| {
            recode_tools::project_file(&self.root, named)
                .map_err(|error| Stop::Input(format!("`{named}`: {error}")))
        };
        let mut files = Vec::new();
        for source in &input.evidence.sources {
            if source.file.is_empty() {
                continue;
            }
            files.push((source.id.clone(), project_file(&source.file)?));
        }
        // A report is a path when it is one short line that names a file.
        let named = input.report.trim();
        let report_file = (!named.is_empty() && named.len() < 300 && !named.contains('\n'))
            .then(|| project_file(named).ok())
            .flatten()
            .filter(|path| path.is_file());
        let save = if input.save.is_empty() {
            None
        } else {
            Some(self.output_file(&input.save, &["json"])?)
        };
        facts
            .reads
            .extend(files.iter().map(|(_, path)| path.clone()));
        facts.reads.extend(report_file.clone());
        facts.writes.extend(save.clone());
        // Only a call that saves something changes anything.
        let effect = if save.is_some() {
            Effect::IdempotentEffect
        } else {
            tool.effect
        };
        let tool = RiffTool {
            effect,
            name: tool.name,
            doc: tool.doc,
        };
        self.allow(&tool, call, &facts, channels, ask, cancel)
            .await?;

        let mut texts = BTreeMap::new();
        for (id, path) in &files {
            texts.insert(id.clone(), self.read_text(path, MAX_SOURCE_BYTES).await?);
        }
        for source in &input.evidence.sources {
            if source.file.is_empty()
                && let Some(text) = self.page_read(&source.url)
            {
                texts.insert(source.id.clone(), text);
            }
        }
        let report = match &report_file {
            Some(path) => self.read_text(path, MAX_SOURCE_BYTES).await?,
            None => input.report.clone(),
        };
        let evidence = input.evidence;
        let (verdict, evidence) = blocking_work(move || {
            let report = Some(report.as_str()).filter(|text| !text.trim().is_empty());
            (evidence::check(&evidence, &texts, report), evidence)
        })
        .await?;
        let verdict = verdict.map_err(|error| Stop::Input(error.to_string()))?;
        let mut text = summary(&verdict, evidence.claims.len());
        if let Some(path) = save {
            let saved =
                json!({"version": "recode-evidence@v1", "evidence": evidence, "verdict": verdict});
            let bytes =
                serde_json::to_vec_pretty(&saved).map_err(|error| failed(error.to_string()))?;
            let name = self.shown(&path);
            self.write_made(vec![(path, bytes)]).await?;
            text.push_str(&format!("Saved {name}.\n"));
        }
        Ok(ToolOutput::ok(text).with_data(json!({
            "claims": evidence.claims.len(),
            "quotes_found": verdict.quotes_found,
            "quotes_total": verdict.quotes_total,
            "problems": verdict.problems.len(),
        })))
    }

    /// The text of a page read earlier in this conversation.
    pub(super) fn page_read(&self, url: &str) -> Option<String> {
        self.web_engine()?.pages.lock().ok()?.get(url).cloned()
    }
}

fn summary(verdict: &Verdict, claims: usize) -> String {
    let mut text = format!(
        "{}: {claims} claims, {} of {} quotes found in their sources.\n",
        if verdict.passed() {
            "Holds up"
        } else {
            "Needs work"
        },
        verdict.quotes_found,
        verdict.quotes_total
    );
    for problem in &verdict.problems {
        text.push_str(&format!("- fix: {problem}\n"));
    }
    for note in &verdict.notes {
        text.push_str(&format!("- note: {note}\n"));
    }
    text
}
