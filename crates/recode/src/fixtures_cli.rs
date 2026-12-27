//! `--fixture-list`, `--fixture-create` and `--fixture-grade`: the multi-file fixtures that another coding
//! agent can be compared on. None of them runs a model.

use crate::args::Args;
use anyhow::{Context, Result, bail};
use recode_agent::eval;

pub(crate) fn run(args: &Args) -> Result<()> {
    if args.fixture_list {
        println!("Suite: {}", eval::PROJECT_FORMAT);
        for (case, task) in eval::project_fixtures() {
            println!("\n{case}\n{task}");
        }
        return Ok(());
    }
    if args.fixture_dir.is_some() && args.fixture_create.is_none() && args.fixture_grade.is_none() {
        bail!("--fixture-dir requires --fixture-create or --fixture-grade");
    }
    if let Some(case) = &args.fixture_create {
        let path = args
            .fixture_dir
            .as_deref()
            .context("missing fixture directory")?;
        let task = eval::project_fixture_prompt(case)?;
        eval::create_project_fixture(case, path)?;
        println!(
            "Suite: {}\nFixture: {case}\nTask: {task}",
            eval::PROJECT_FORMAT
        );
        println!(
            "Run the coding agent in the new fixture directory, then use --fixture-grade with the same case and directory."
        );
        return Ok(());
    }
    if let Some(case) = &args.fixture_grade {
        let path = args
            .fixture_dir
            .as_deref()
            .context("missing fixture directory")?;
        let passed = eval::grade_project_fixture(case, path)?;
        println!(
            "Suite: {}\nFixture: {case}\nResult: {}",
            eval::PROJECT_FORMAT,
            if passed { "passed" } else { "failed" }
        );
        println!("A root .git directory, if present, was not inspected.");
        if !passed {
            bail!("the fixture did not match its expected result");
        }
        return Ok(());
    }
    Ok(())
}
