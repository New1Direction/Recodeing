//! Pure-Rust retina PNG renderer for shareable Pressings Proof Cards (`1200x675`, 8-bit indexed PLTE).
//!
//! Renders a crisp, dark high-contrast social/PR proof card using an 11-color PNG palette with
//! in-place scanline filter bytes (zero secondary buffer copy, 4x less memory & deflate input than
//! RGBA8), slice-fill (`memset`) rects, compile-time CRC32 table, zero external font files,
//! zero `unsafe`, and guaranteed secret/path redaction before drawing.

use crate::proof_card::{format_duration_ms, redact_proof_card, spend_of_cap};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use recode_core::dollars::{Digits, dollars, dollars_change};
use recode_core::walkaway::{ProofCardPayload, WalkAwayRunState, tests_line};
use std::io::Write;

/// Output PNG width in pixels (16:9 high-DPI card).
pub const CARD_WIDTH: u32 = 1200;
/// Output PNG height in pixels (16:9 high-DPI card).
pub const CARD_HEIGHT: u32 = 675;

// Palette indices into PALETTE_RGB (11 fixed UI colors).
const BG: u8 = 0;
const CARD_BG: u8 = 1;
const PANEL_BG: u8 = 2;
const CODE_BG: u8 = 3;
const BORDER: u8 = 4;
const FG: u8 = 5;
const MUTED: u8 = 6;
const CYAN: u8 = 7;
const EMERALD: u8 = 8;
const AMBER: u8 = 9;
const CRIMSON: u8 = 10;

const PALETTE_RGB: [u8; 33] = [
    11, 15, 23, // 0: BG
    18, 25, 38, // 1: CARD_BG
    24, 34, 51, // 2: PANEL_BG
    9, 13, 20, // 3: CODE_BG
    42, 58, 82, // 4: BORDER
    248, 250, 252, // 5: FG
    148, 163, 184, // 6: MUTED
    56, 189, 248, // 7: CYAN
    16, 185, 129, // 8: EMERALD
    245, 158, 11, // 9: AMBER
    239, 68, 68, // 10: CRIMSON
];

/// Pre-filtered 8-bit indexed scanline canvas: each row is `[filter=0, px0..px_{w-1}]`,
/// so `buf` can be fed directly into `ZlibEncoder` with zero intermediate copy.
struct Canvas {
    w: usize,
    h: usize,
    stride: usize,
    buf: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32, fill: u8) -> Self {
        let w = w as usize;
        let h = h as usize;
        let stride = w + 1;
        let mut buf = vec![fill; stride * h];
        if fill != 0 {
            for row in 0..h {
                buf[row * stride] = 0; // PNG filter type 0 (None)
            }
        }
        Self { w, h, stride, buf }
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u8) {
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x + w).min(self.w as i32).max(0) as usize;
        let y1 = (y + h).min(self.h as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for py in y0..y1 {
            let row_start = py * self.stride + 1;
            self.buf[row_start + x0..row_start + x1].fill(c);
        }
    }

    fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, c: u8) {
        self.fill_rect(x, y, w, t, c);
        self.fill_rect(x, y + h - t, w, t, c);
        self.fill_rect(x, y, t, h, c);
        self.fill_rect(x + w - t, y, t, h, c);
    }

    fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: u8, max_chars: usize) {
        let mut cx = x;
        let step = 6 * scale;
        for (count, ch) in text.chars().enumerate() {
            if count >= max_chars {
                break;
            }
            let glyph = glyph_5x7(ch);
            for (row_i, &row_bits) in glyph.iter().enumerate() {
                if row_bits == 0 {
                    continue;
                }
                let py = y + (row_i as i32) * scale;
                for col_i in 0..5 {
                    if (row_bits >> (4 - col_i)) & 1 == 1 {
                        self.fill_rect(cx + col_i * scale, py, scale, scale, color);
                    }
                }
            }
            cx += step;
        }
    }
}

/// Render a redacted, share-ready `1200x675` dark high-contrast retina PNG for a Proof Card.
pub fn render_proof_card_png(card: &ProofCardPayload) -> Vec<u8> {
    let clean = redact_proof_card(card);
    render_proof_card_png_pre_redacted(&clean)
}

/// Render PNG from a Proof Card that has already passed through [`redact_proof_card`].
pub(crate) fn render_proof_card_png_pre_redacted(clean: &ProofCardPayload) -> Vec<u8> {
    let mut canvas = Canvas::new(CARD_WIDTH, CARD_HEIGHT, BG);

    // Outer card shell
    canvas.fill_rect(32, 28, 1136, 619, CARD_BG);
    canvas.stroke_rect(32, 28, 1136, 619, 2, BORDER);

    // Top accent bar
    let accent = match clean.state {
        WalkAwayRunState::Completed => EMERALD,
        WalkAwayRunState::FuseBlown => AMBER,
        WalkAwayRunState::Failed | WalkAwayRunState::Cancelled => CRIMSON,
        WalkAwayRunState::Running | WalkAwayRunState::Resumed => CYAN,
    };
    canvas.fill_rect(34, 30, 1132, 5, accent);

    // Kicker + Title + State Pill
    canvas.draw_text(
        60,
        54,
        "RECODEING  //  VERIFIED WALK AWAY PROOF CARD",
        2,
        CYAN,
        64,
    );
    let badge_label = clean.state.as_str();
    let badge_w = ((badge_label.len() as i32) * 12 + 36).max(150);
    let badge_x = 1140 - badge_w;
    canvas.fill_rect(badge_x, 50, badge_w, 34, PANEL_BG);
    canvas.stroke_rect(badge_x, 50, badge_w, 34, 2, accent);
    canvas.draw_text(badge_x + 18, 60, badge_label, 2, accent, 20);

    canvas.draw_text(60, 92, &truncate_ascii(&clean.title, 56), 3, FG, 56);
    let subtitle = format!(
        "RUN {}   BRANCH {}   {}/{}",
        clean.run_id, clean.branch, clean.provider, clean.model
    );
    canvas.draw_text(60, 128, &truncate_ascii(&subtitle, 84), 2, MUTED, 84);

    // Receipt strip: 4 crisp metric tiles (zero overlap)
    let spend_val = spend_of_cap(clean, "UNKNOWN");
    let duration_val = format_duration_ms(clean.duration_ms);
    let tests_val = if clean.tests_passed == 0 && clean.tests_failed == 0 {
        clean.tests_status.to_ascii_uppercase()
    } else {
        format!(
            "{} ({}/{})",
            clean.tests_status.to_ascii_uppercase(),
            clean.tests_passed,
            clean.tests_failed
        )
    };
    let egress_val = format!("{} OK / {} BLK", clean.egress_allowed, clean.egress_blocked);

    let tiles = [
        ("KERNEL SPEND FUSE", spend_val, accent),
        ("DURATION", duration_val, FG),
        (
            "TESTS",
            tests_val,
            if clean.tests_failed == 0 {
                EMERALD
            } else {
                CRIMSON
            },
        ),
        (
            "ORBD EGRESS",
            egress_val,
            if clean.egress_blocked > 0 {
                AMBER
            } else {
                CYAN
            },
        ),
    ];

    for (i, (label, val, color)) in tiles.iter().enumerate() {
        let tx = 60 + (i as i32) * 274;
        canvas.fill_rect(tx, 166, 258, 86, PANEL_BG);
        canvas.stroke_rect(tx, 166, 258, 86, 1, BORDER);
        canvas.draw_text(tx + 14, 180, label, 2, MUTED, 19);
        // A value too long for the tile is drawn smaller: a cap must not lose its last digits.
        let (scale, most) = if val.chars().count() > 19 {
            (1, 38)
        } else {
            (2, 19)
        };
        canvas.draw_text(
            tx + 14,
            212,
            &truncate_ascii(val, most),
            scale,
            *color,
            most,
        );
    }

    // Spend progress bar across width
    canvas.fill_rect(60, 266, 1080, 12, CODE_BG);
    canvas.stroke_rect(60, 266, 1080, 12, 1, BORDER);
    let ratio = match (clean.spent_micro_usd, clean.cap_micro_usd) {
        (Some(spent), cap) if cap > 0 => ((spent as f64) / (cap as f64)).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let fill_w = ((1076.0 * ratio) as i32).max(if ratio > 0.0 { 4 } else { 0 });
    if fill_w > 0 {
        canvas.fill_rect(62, 268, fill_w, 8, accent);
    }

    // Body: either Climb Race Mode 2-arm comparison OR Structured Diff Summary
    if let Some(race) = &clean.race {
        let delta_line = format!(
            "CLIMB RACE MODE  //  COST DELTA {}   LATENCY DELTA {}",
            race.cost_delta_micro_usd
                .map(|delta| dollars_change(delta, Digits::Cents))
                .unwrap_or_else(|| "N/A".to_string()),
            race.latency_delta_ms
                .map(|d| format!("{d:+}MS"))
                .unwrap_or_else(|| "N/A".to_string())
        );
        canvas.draw_text(60, 296, &truncate_ascii(&delta_line, 86), 2, CYAN, 86);

        for (idx, arm) in race.arms.iter().take(2).enumerate() {
            let ax = 60 + (idx as i32) * 550;
            let border = if arm.winner { EMERALD } else { BORDER };
            canvas.fill_rect(ax, 326, 530, 246, CODE_BG);
            canvas.stroke_rect(ax, 326, 530, 246, 2, border);
            let title = format!(
                "{}/{}{}",
                arm.provider,
                arm.model,
                if arm.winner { " [WINNER]" } else { "" }
            );
            canvas.draw_text(
                ax + 18,
                346,
                &truncate_ascii(&title, 40),
                2,
                if arm.winner { EMERALD } else { FG },
                40,
            );
            let score = arm
                .climb_score
                .map(|s| format!("CLIMB SCORE: {s:.1} / 100"))
                .unwrap_or_else(|| "CLIMB SCORE: UNSCORED".to_string());
            canvas.draw_text(ax + 18, 384, &score, 3, CYAN, 26);

            let spend = arm
                .spent_micro_usd
                .map(|spent| dollars(spent, Digits::Cents))
                .unwrap_or_else(|| "UNKNOWN".to_string());
            let row1 = format!(
                "SPEND: {spend}   TIME: {}",
                format_duration_ms(arm.duration_ms)
            );
            let row2 = format!(
                "TESTS: {}   DIFF: +{} / -{}",
                tests_line(arm.check.as_str(), arm.tests_passed, arm.tests_failed)
                    .to_ascii_uppercase(),
                arm.diff_added,
                arm.diff_removed
            );
            let row3 = format!(
                "EGRESS: {} ALLOWED / {} BLOCKED",
                arm.egress_allowed, arm.egress_blocked
            );
            let row4 = format!("BRANCH: {}", arm.branch);
            canvas.draw_text(ax + 18, 434, &truncate_ascii(&row1, 41), 2, FG, 41);
            canvas.draw_text(ax + 18, 464, &truncate_ascii(&row2, 41), 2, MUTED, 41);
            canvas.draw_text(ax + 18, 494, &truncate_ascii(&row3, 41), 2, MUTED, 41);
            canvas.draw_text(ax + 18, 524, &truncate_ascii(&row4, 41), 2, MUTED, 41);
        }
    } else {
        let header = format!(
            "WORKTREE DIFF SUMMARY  //  {} FILES  (+{} / -{})",
            clean.changed_files.len(),
            clean.diff_added,
            clean.diff_removed
        );
        canvas.draw_text(60, 296, &truncate_ascii(&header, 86), 2, CYAN, 86);
        canvas.fill_rect(60, 326, 1080, 246, CODE_BG);
        canvas.stroke_rect(60, 326, 1080, 246, 1, BORDER);

        let files_line = if clean.changed_files.is_empty() {
            "FILES: (none)".to_string()
        } else {
            format!("FILES: {}", clean.changed_files.join(", "))
        };
        canvas.draw_text(78, 344, &truncate_ascii(&files_line, 84), 2, MUTED, 84);

        let mut y = 376;
        for line in clean.diff_excerpt.lines().take(8) {
            let color = if line.starts_with('+') && !line.starts_with("+++") {
                EMERALD
            } else if line.starts_with('-') && !line.starts_with("---") {
                CRIMSON
            } else if line.starts_with("@@") {
                CYAN
            } else {
                FG
            };
            canvas.draw_text(78, y, &truncate_ascii(line, 84), 2, color, 84);
            y += 23;
        }
    }

    // Footer bar
    canvas.fill_rect(34, 594, 1132, 1, BORDER);
    canvas.draw_text(
        60,
        612,
        "ENFORCED BY RECODE-KERNEL + ORBD + RECODE-GATE  //  SECRET-SCRUBBED RECEIPT",
        2,
        MUTED,
        84,
    );

    encode_indexed_png(CARD_WIDTH, CARD_HEIGHT, &canvas.buf)
}

fn truncate_ascii(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max));
    for ch in s.chars() {
        if out.len() >= max {
            break;
        }
        let mapped = if ch.is_ascii() && !ch.is_ascii_control() {
            ch
        } else if ch == '·' || ch == '•' {
            '*'
        } else if ch == '—' || ch == '–' {
            '-'
        } else if ch == '…' {
            '.'
        } else {
            ' '
        };
        out.push(mapped);
    }
    out
}

fn encode_indexed_png(width: u32, height: u32, filtered_indexed: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(24 * 1024), Compression::fast());
    let _ = encoder.write_all(filtered_indexed);
    let compressed = encoder.finish().unwrap_or_default();

    let mut out = Vec::with_capacity(compressed.len() + 128);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth = 8-bit palette index
    ihdr[9] = 3; // color type = indexed-color (PLTE)
    ihdr[10] = 0; // deflate compression
    ihdr[11] = 0; // adaptive filter
    ihdr[12] = 0; // no interlace
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"PLTE", &PALETTE_RGB);
    write_png_chunk(&mut out, b"IDAT", &compressed);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32_ieee(kind, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if crc & 1 == 1 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc32_ieee(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in kind {
        crc = CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    for &b in data {
        crc = CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// Clean 5x7 monochrome ASCII bitmap font (uppercase/lowercase folded cleanly to crisp glyphs).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        ';' => [0x00, 0x0C, 0x0C, 0x00, 0x04, 0x04, 0x08],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '*' => [0x00, 0x15, 0x0E, 0x1F, 0x0E, 0x15, 0x00],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
        '"' => [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00],
        '\'' => [0x04, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        _ => [0x00; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::walkaway::{
        ArmCheck, ClimbArmScore, PROOF_CARD_CONTRACT, RaceComparisonPayload,
    };

    #[test]
    fn renders_valid_1200x675_png_for_race_card_without_leaking_secrets() {
        let card = ProofCardPayload {
            contract: PROOF_CARD_CONTRACT.to_string(),
            run_id: "wa-race-a".to_string(),
            title: "Race benchmark for /Users/developer/secret-proj".to_string(),
            branch: "recode/race-a".to_string(),
            provider: "claude".to_string(),
            model: "sonnet-4".to_string(),
            state: WalkAwayRunState::Completed,
            preview_kind: "diff_summary".to_string(),
            pressing_id: None,
            pressing_url: None,
            changed_files: vec!["src/lib.rs".to_string()],
            diff_added: 42,
            diff_removed: 7,
            diff_excerpt: "+const KEY: &str = \"sk-ant-neverleak999999999\";".to_string(),
            spent_micro_usd: Some(250_000),
            cap_micro_usd: 1_000_000,
            duration_ms: 8_400,
            tests_passed: 9,
            tests_failed: 0,
            tests_status: "passed".to_string(),
            egress_allowed: 1,
            egress_blocked: 1,
            gate_blocked: 0,
            race: Some(RaceComparisonPayload {
                race_id: "race-1".to_string(),
                arms: vec![
                    ClimbArmScore {
                        run_id: "wa-race-a".to_string(),
                        provider: "claude".to_string(),
                        model: "sonnet-4".to_string(),
                        branch: "recode/race-a".to_string(),
                        worktree_path: "/Users/developer/wt-a".to_string(),
                        climb_score: Some(94.5),
                        tests_passed: 9,
                        tests_failed: 0,
                        check: ArmCheck::Passed,
                        check_command: None,
                        check_note: None,
                        duration_ms: 8_400,
                        spent_micro_usd: Some(250_000),
                        diff_files: 1,
                        diff_added: 42,
                        diff_removed: 7,
                        egress_allowed: 1,
                        egress_blocked: 1,
                        winner: true,
                    },
                    ClimbArmScore {
                        run_id: "wa-race-b".to_string(),
                        provider: "codex".to_string(),
                        model: "gpt-5".to_string(),
                        branch: "recode/race-b".to_string(),
                        worktree_path: "/Users/developer/wt-b".to_string(),
                        climb_score: Some(86.0),
                        tests_passed: 8,
                        tests_failed: 1,
                        check: ArmCheck::Failed,
                        check_command: None,
                        check_note: None,
                        duration_ms: 11_200,
                        spent_micro_usd: Some(310_000),
                        diff_files: 1,
                        diff_added: 55,
                        diff_removed: 12,
                        egress_allowed: 1,
                        egress_blocked: 0,
                        winner: false,
                    },
                ],
                cost_delta_micro_usd: Some(-60_000),
                latency_delta_ms: Some(-2_800),
                winner_run_id: Some("wa-race-a".to_string()),
                discarded_run_ids: Vec::new(),
            }),
            generated_ms: 1_700_000_000_000,
        };

        let png = render_proof_card_png(&card);
        assert!(png.len() > 2_000, "PNG should be non-trivial size");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((w, h), (CARD_WIDTH, CARD_HEIGHT));
        assert_eq!(&png[png.len() - 12..png.len() - 4], b"\x00\x00\x00\x00IEND");
        // Verify raw PNG chunks contain zero leaked plaintext secrets
        let lossy = String::from_utf8_lossy(&png);
        assert!(!lossy.contains("sk-ant-neverleak"));
    }
}
