//! Draw a chart, diagram or scene spec from a file: `draw chart spec.json out.svg`.
//! For looking at output while working on this crate; the product goes through the agent's tools.

use std::process::ExitCode;

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kind, input, output] = args.as_slice() else {
        return Err("usage: draw chart|diagram|scene|plate SPEC.json OUT.svg|OUT.html".into());
    };
    let text = std::fs::read_to_string(input).map_err(|error| error.to_string())?;
    let (made, notes) = match kind.as_str() {
        "chart" => {
            let mut spec: recode_studio::chart::ChartSpec =
                serde_json::from_str(&text).map_err(|error| error.to_string())?;
            if let Some(data) = &spec.data {
                let csv = std::fs::read_to_string(&data.csv).map_err(|error| error.to_string())?;
                spec.fill_from_csv(&csv)
                    .map_err(|error| error.to_string())?;
            }
            let drawn = if output.ends_with(".html") {
                recode_studio::chart::render_html(&spec)
            } else {
                recode_studio::chart::render(&spec).map(|chart| (chart.svg.clone(), chart))
            }
            .map_err(|error| error.to_string())?;
            (drawn.0, drawn.1.warnings)
        }
        "diagram" => {
            let spec = serde_json::from_str(&text).map_err(|error| error.to_string())?;
            let drawn = if output.ends_with(".html") {
                recode_studio::diagram::render_html(&spec)
            } else {
                recode_studio::diagram::render(&spec).map(|one| (one.svg.clone(), one))
            }
            .map_err(|error| error.to_string())?;
            (drawn.0, drawn.1.warnings)
        }
        "scene" => {
            let spec = serde_json::from_str(&text).map_err(|error| error.to_string())?;
            let page = recode_studio::scene::render(&spec).map_err(|error| error.to_string())?;
            eprintln!("stops: {:?}", page.stops);
            (page.html, page.warnings)
        }
        "plate" => {
            let plate = serde_json::from_str(&text).map_err(|error| error.to_string())?;
            let request = recode_studio::image::ImageRequest {
                prompt: input.clone(),
                ratio: "16:9".into(),
                size: "1K".into(),
                plate,
                background: if input.contains("clear") {
                    recode_studio::image::Background::Transparent
                } else {
                    recode_studio::image::Background::Opaque
                },
                ..Default::default()
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .map_err(|error| error.to_string())?;
            let made = runtime
                .block_on(recode_studio::image::ImageProvider::make(
                    &recode_studio::image::Plates,
                    &request,
                ))
                .map_err(|error| error.to_string())?;
            (
                String::from_utf8_lossy(&made.bytes).into_owned(),
                made.warnings,
            )
        }
        other => return Err(format!("unknown kind `{other}`")),
    };
    std::fs::write(output, made).map_err(|error| error.to_string())?;
    for note in notes {
        eprintln!("note: {note}");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
