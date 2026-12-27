//! `make_image`: a picture from Gemini when a key is set, or a drawn plate.

use super::{Channels, Done, RiffTool, Stop, failed, parse};
use crate::*;
use recode_core::CallFacts;
use recode_core::riff_config::ImageSource as Source;
use recode_studio::image::{
    Background, GeminiImages, ImageError, ImageKind, ImageProvider, ImageRequest, Plate, Plates,
    Reference,
};
use serde::Deserialize;
use serde_json::json;

const MAX_REFERENCE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    out: String,
    prompt: String,
    #[serde(default = "square")]
    ratio: String,
    #[serde(default = "one_k")]
    size: String,
    #[serde(default)]
    background: Background,
    #[serde(default)]
    references: Vec<String>,
    #[serde(default)]
    plate: Plate,
    #[serde(default)]
    provider: Source,
}

fn square() -> String {
    "1:1".into()
}

fn one_k() -> String {
    "1K".into()
}

impl Agent {
    pub(super) async fn make_image(
        &self,
        tool: &RiffTool,
        call: &ToolCall,
        channels: Channels<'_>,
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Done {
        let input: Input = parse(&call.input)?;
        let (maker, why) = self.image_maker(input.provider)?;
        // The ending follows what comes back, so ask about each file it could be.
        let stem = match input.out.rsplit_once('.') {
            Some((stem, "png" | "jpg" | "jpeg" | "webp" | "svg")) => stem,
            _ => input.out.as_str(),
        };
        let kinds: &[&str] = if maker.name() == GeminiImages::NAME {
            &["png", "jpg", "webp"]
        } else {
            &["svg"]
        };
        let mut facts = CallFacts::default();
        for kind in kinds {
            facts
                .writes
                .push(self.output_file(&format!("{stem}.{kind}"), kinds)?);
        }
        for named in &input.references {
            facts.reads.push(
                recode_tools::project_file(&self.root, named)
                    .map_err(|error| Stop::Input(format!("`references`: {error}")))?,
            );
        }
        facts.urls.extend(maker.address().map(ToString::to_string));
        self.allow(tool, call, &facts, channels, ask, cancel)
            .await?;

        let mut references = Vec::new();
        for (path, named) in facts.reads.iter().zip(&input.references) {
            let bytes = recode_tools::read_bytes(&self.root, path, MAX_REFERENCE_BYTES)
                .map_err(|error| failed(format!("`{named}`: {error}")))?;
            let mime = match ImageKind::of(&bytes) {
                Some(kind) if kind != ImageKind::Svg => kind.mime(),
                _ => {
                    return Err(failed(format!(
                        "`{named}` is not a PNG, JPEG or WebP picture"
                    )));
                }
            };
            references.push(Reference { mime, bytes });
        }
        let request = ImageRequest {
            prompt: input.prompt,
            ratio: input.ratio,
            size: input.size,
            background: input.background,
            references,
            plate: input.plate,
        };
        let work = maker.make(&request);
        let made = match cancel {
            Some(cancel) => tokio::select! {
                made = work => made,
                () = cancel.cancelled() => return Err(Stop::Turn(AgentError::Stop(
                    "the turn was interrupted while a picture was being made; it may still be billed".into(),
                ))),
            },
            None => work.await,
        };
        let made = made.map_err(|error| match error {
            ImageError::Request(text) => Stop::Input(text),
            other => failed(other.to_string()),
        })?;
        let path = self.output_file(
            &format!("{stem}.{}", made.kind.extension()),
            &[made.kind.extension()],
        )?;
        let (bytes, name) = (made.bytes.len(), self.shown(&path));
        self.write_made(vec![(path, made.bytes)]).await?;
        let mut text = format!(
            "Wrote {name} ({} KiB), made by {}{}.",
            bytes.div_ceil(1024),
            made.provider,
            made.model
                .as_ref()
                .map(|model| format!(" ({model})"))
                .unwrap_or_default()
        );
        if let Some(why) = why {
            text.push(' ');
            text.push_str(why);
        }
        for warning in &made.warnings {
            text.push_str("\n- ");
            text.push_str(warning);
        }
        Ok(ToolOutput::ok(text).with_data(json!({
            "provider": made.provider,
            "model": made.model,
            "bytes": bytes,
            "input_tokens": made.tokens.map(|(input, _)| input),
            "output_tokens": made.tokens.map(|(_, output)| output),
            "cost_micro_usd": if made.model.is_some() { Value::Null } else { json!(0) },
        })))
    }

    /// Who makes the picture. The person's setting is the outer limit; a call can only narrow it.
    fn image_maker(
        &self,
        asked: Source,
    ) -> Result<(Box<dyn ImageProvider>, Option<&'static str>), Stop> {
        let Some(engine) = self.riffs() else {
            return Err(failed("riff tools are not on"));
        };
        let settings = &engine.options.settings;
        let drawn = |why| Ok((Box::new(Plates) as Box<dyn ImageProvider>, why));
        let want = match (settings.images, asked) {
            (Source::Drawn, Source::Gemini) => {
                return Err(failed(
                    "the setting `riffs.images` allows drawn pictures only",
                ));
            }
            (Source::Drawn, _) | (_, Source::Drawn) => return drawn(None),
            (Source::Gemini, _) | (_, Source::Gemini) => Source::Gemini,
            _ => Source::Auto,
        };
        let Some(key) = engine.options.image_key.clone() else {
            if want == Source::Auto {
                return drawn(Some(
                    "No Gemini key is set, so this is a drawn plate, not a picture of the prompt.",
                ));
            }
            return Err(failed(
                "Gemini pictures need a key: set GEMINI_API_KEY, or use `\"provider\": \"drawn\"`",
            ));
        };
        let ceiling = match &self.budget {
            Some(budget) => budget
                .spend_ceiling()
                .map_err(|error| Stop::Turn(error.into()))?
                .is_some(),
            None => false,
        };
        if ceiling {
            let text =
                "This take has a spend ceiling and the price of a Gemini picture is not known here";
            if want == Source::Auto {
                return drawn(Some(
                    "This take has a spend ceiling and the price of a Gemini picture is not known here, so this is a drawn plate.",
                ));
            }
            return Err(failed(text));
        }
        let maker = GeminiImages::new(
            key,
            settings.image_model.clone(),
            settings.image_url.clone(),
        )
        .map_err(|error| failed(error.to_string()))?;
        Ok((Box::new(maker), None))
    }
}
