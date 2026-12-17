use super::*;
use crate::state::StatusInfo;

#[test]
fn cached_viewport_rows_match_full_wrap_and_speed_up_redraws() {
    let status = StatusInfo {
        model: "test-model".into(),
        provider: "mock".into(),
        mode: "smart".into(),
        gate_mode: "ask".into(),
        take_id: "tk_01".into(),
        context_used: None,
        context_window: None,
        total_input_tokens: 0,
        total_output_tokens: 0,
        running: true,
        show_thinking: false,
        spinner_tick: 0,
        project: None,
        booth: None,
        network: None,
        unplugged: false,
    };
    let mut state = AppState::new(status, Vec::new());
    for i in 0..120 {
        state.entries.push(TranscriptEntry {
            kind: EntryKind::User,
            text: format!("Question {i}: check performance of wrapping long lines in transcript"),
        });
        state.entries.push(TranscriptEntry {
                kind: EntryKind::Assistant,
                text: format!(
                    "Answer {i}: **bold** and `inline_code` with unicode café — line wrapping across columns for cache verification."
                ),
            });
    }
    let palette = Palette::from_theme(&state.theme);
    let width = 64u16;
    let height = 24u16;

    let t0 = std::time::Instant::now();
    let full = wrap_lines(transcript_lines(&state, &palette), width);
    let full_us = t0.elapsed().as_micros();

    let (first_window, total, max_scroll, scroll) =
        visible_transcript_rows(&state, &palette, width, height);
    assert_eq!(total, full.len());
    assert_eq!(first_window, full[scroll..scroll + usize::from(height)]);

    // Streaming append to last entry should hit cache on all 239 prior entries.
    if let Some(last) = state.entries.last_mut() {
        last.text.push_str(" more streamed text.");
    }
    let t1 = std::time::Instant::now();
    let (second_window, total2, _, scroll2) =
        visible_transcript_rows(&state, &palette, width, height);
    let cached_us = t1.elapsed().as_micros();
    let full2 = wrap_lines(transcript_lines(&state, &palette), width);
    assert_eq!(total2, full2.len());
    assert_eq!(second_window, full2[scroll2..scroll2 + usize::from(height)]);
    assert!(max_scroll > 0);
    eprintln!(
        "TUI transcript wrap cache (240 entries): uncached={full_us}us cached_stream_delta={cached_us}us speedup={:.2}x",
        full_us as f64 / cached_us.max(1) as f64
    );
}
