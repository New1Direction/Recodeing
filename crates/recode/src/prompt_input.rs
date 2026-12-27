//! The prompts that a program sends on stdin before the run starts (`--stream-input`, `--live-input`).

use crate::args::Args;
use crate::line;
use crate::live_input::{self, LiveInput};
use crate::prompt_context::blocks_text;
use anyhow::{Context, Result};
use recode_core::{Block, Delivery};

/// What came in on stdin. The text of its first message is the run's prompt as well.
pub(crate) struct PromptInput {
    pub(crate) queued: Option<Vec<(Vec<Block>, Delivery)>>,
    pub(crate) live: Option<LiveInput>,
}

pub(crate) async fn read(args: &mut Args) -> Result<PromptInput> {
    let mut queued_prompts: Option<Vec<(Vec<Block>, Delivery)>> = None;
    let mut live_input = None;
    if args.stream_input {
        let prompts = line::read_prompts().await?;
        args.prompt = prompts.first().map(|(blocks, _)| blocks_text(blocks));
        queued_prompts = Some(prompts);
    }
    if args.live_input {
        let mut input = live_input::LiveInput::stdin(line::MAX_INPUT_BYTES)
            .context("could not start live JSON input")?;
        let prompt = line::read_live_first(&mut input).await?;
        args.prompt = Some(blocks_text(&prompt.0));
        queued_prompts = Some(vec![prompt]);
        live_input = Some(input);
    }
    Ok(PromptInput {
        queued: queued_prompts,
        live: live_input,
    })
}
