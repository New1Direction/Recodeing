//! Small helpers for writing SVG text.
//!
//! Limits: text widths are estimated from average glyph widths, not measured, so a label can be
//! a few percent wider or narrower on screen. Layout code leaves room for that.

use std::fmt::Write as _;

/// The font stack drawings use. System fonts only: a drawing never fetches one.
pub const FONT: &str = "ui-sans-serif, system-ui, -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, sans-serif";

/// Escape text for an XML text node or a double-quoted attribute.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            // Not allowed in XML 1.0 at all.
            ch if ch.is_control() && !matches!(ch, '\n' | '\t') => {}
            ch => out.push(ch),
        }
    }
    out
}

/// JSON that is safe inside a `<script>` element.
pub fn script_json(value: &serde_json::Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// A coordinate: at most two decimals, no trailing zeros, never `-0`.
pub fn num(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 {
        return "0".into();
    }
    let mut text = format!("{rounded:.2}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

/// An estimate of how wide `text` is at `size` pixels in a sans-serif face.
pub fn text_width(text: &str, size: f64) -> f64 {
    let units: f64 = text
        .chars()
        .map(|ch| match ch {
            'i' | 'l' | 'j' | '\'' | '.' | ',' | ':' | ';' | '|' | '!' => 0.27,
            'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '/' | ' ' | '-' => 0.35,
            'm' | 'w' | 'M' | 'W' | '%' | '@' => 0.88,
            ch if ch.is_ascii_uppercase() => 0.68,
            ch if ch.is_ascii() => 0.56,
            // Wide scripts take about a full em.
            ch if (ch as u32) >= 0x1100 => 1.0,
            _ => 0.6,
        })
        .sum();
    units * size
}

/// Break `text` into lines no wider than `width`. A single longer word keeps its own line.
pub fn wrap(text: &str, size: f64, width: f64) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && text_width(&candidate, size) > width {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// How a piece of text is set.
#[derive(Clone, Copy, Debug)]
pub struct TextStyle<'a> {
    pub size: f64,
    pub fill: &'a str,
    pub weight: u32,
    /// `start`, `middle` or `end`.
    pub anchor: &'a str,
}

/// An SVG body being written.
#[derive(Debug, Default)]
pub struct Canvas {
    pub body: String,
}

impl Canvas {
    pub fn raw(&mut self, markup: &str) {
        self.body.push_str(markup);
        self.body.push('\n');
    }

    pub fn text(&mut self, x: f64, y: f64, style: TextStyle<'_>, text: &str) {
        let _ = writeln!(
            self.body,
            r#"<text x="{}" y="{}" font-size="{}" fill="{}" font-weight="{}" text-anchor="{}">{}</text>"#,
            num(x),
            num(y),
            num(style.size),
            style.fill,
            style.weight,
            style.anchor,
            escape(text)
        );
    }

    pub fn line(&mut self, from: (f64, f64), to: (f64, f64), stroke: &str, width: f64) {
        let _ = writeln!(
            self.body,
            r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{stroke}" stroke-width="{}"/>"#,
            num(from.0),
            num(from.1),
            num(to.0),
            num(to.1),
            num(width)
        );
    }

    /// Wrap the body into a standalone document with a title and a description for screen readers.
    pub fn finish(
        self,
        width: f64,
        height: f64,
        ground: &str,
        title: &str,
        description: &str,
    ) -> String {
        format!(
            concat!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" "#,
                r#"role="img" aria-labelledby="svg-title svg-desc" font-family="{font}">"#,
                "\n<title id=\"svg-title\">{title}</title>\n<desc id=\"svg-desc\">{desc}</desc>\n",
                "<rect width=\"{w}\" height=\"{h}\" fill=\"{ground}\"/>\n{body}</svg>\n"
            ),
            w = num(width),
            h = num(height),
            font = FONT,
            title = escape(title),
            desc = escape(description),
            ground = ground,
            body = self.body
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_script_data_cannot_break_out_of_their_place() {
        assert_eq!(
            escape("<b a=\"1\">&'\u{0}"),
            "&lt;b a=&quot;1&quot;&gt;&amp;&#39;"
        );
        let data = serde_json::json!({"x": "</script><!--"});
        let text = script_json(&data);
        assert!(!text.contains('<') && !text.contains('>'));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            data
        );
    }

    #[test]
    fn numbers_are_short_and_never_negative_zero() {
        assert_eq!(num(-0.001), "0");
        assert_eq!(num(12.5), "12.5");
        assert_eq!(num(10.0), "10");
        assert_eq!(num(1.239), "1.24");
    }

    #[test]
    fn wrapping_keeps_every_word_and_the_width() {
        let text = "one two three four five six seven";
        let lines = wrap(text, 14.0, 80.0);
        assert_eq!(lines.join(" "), text);
        assert!(lines.iter().all(|line| text_width(line, 14.0) <= 80.0));
        assert_eq!(wrap("incomprehensibilities", 14.0, 20.0).len(), 1);
    }
}
