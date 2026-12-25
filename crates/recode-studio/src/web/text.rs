//! The readable text of an HTML page: headings, paragraphs, lists and tables, without scripts,
//! styles and navigation.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageText {
    pub title: String,
    pub published: String,
    pub text: String,
}

const SKIPPED: [&str; 10] = [
    "script", "style", "noscript", "template", "svg", "nav", "iframe", "select", "button", "form",
];

/// Entities decoded and tags dropped, on one line.
pub(super) fn inline(html: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    decode(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest
            .char_indices()
            .take(12)
            .find(|(_, c)| *c == ';')
            .map(|(end, _)| end);
        let found = end.and_then(|end| {
            let name = &rest[1..end];
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "ndash" => '\u{2013}',
                "mdash" => '\u{2014}',
                "hellip" => '\u{2026}',
                "lsquo" => '\u{2018}',
                "rsquo" => '\u{2019}',
                "ldquo" => '\u{201c}',
                "rdquo" => '\u{201d}',
                "times" => '\u{d7}',
                "deg" => '\u{b0}',
                "plusmn" => '\u{b1}',
                "micro" => '\u{b5}',
                "euro" => '\u{20ac}',
                "pound" => '\u{a3}',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end + 1))
        });
        match found {
            Some((c, used)) => {
                out.push(c);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = low[from..].find(name) {
        let at = from + at;
        from = at + name.len();
        if !low[..at].ends_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let rest = tag[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let value = match rest.chars().next()? {
            quote @ ('"' | '\'') => rest[1..].split(quote).next()?,
            _ => rest.split([' ', '\t', '\n', '>']).next()?,
        };
        return Some(decode(value));
    }
    None
}

pub fn page_text(html: &str) -> PageText {
    let mut page = PageText::default();
    let mut out = String::new();
    // Case-folded copy with the same byte offsets, for finding closing tags.
    let low = html.to_ascii_lowercase();
    let mut at = 0;
    let push = |out: &mut String, raw: &str| {
        let raw = decode(raw);
        for (index, word) in raw.split_whitespace().enumerate() {
            let spaced = raw.starts_with(|c: char| c.is_whitespace()) || index > 0;
            if spaced && !out.is_empty() && !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
            out.push_str(word);
        }
        if raw.ends_with(|c: char| c.is_whitespace())
            && !out.is_empty()
            && !out.ends_with([' ', '\n'])
        {
            out.push(' ');
        }
    };
    while at < html.len() {
        let Some(open) = html[at..].find('<').map(|index| at + index) else {
            push(&mut out, &html[at..]);
            break;
        };
        push(&mut out, &html[at..open]);
        if html[open..].starts_with("<!--") {
            at = html[open..]
                .find("-->")
                .map_or(html.len(), |end| open + end + 3);
            continue;
        }
        let Some(close) = html[open..].find('>').map(|index| open + index) else {
            break;
        };
        let tag = &html[open + 1..close];
        at = close + 1;
        let ending = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        if !ending && (SKIPPED.contains(&name.as_str()) || name == "title") {
            let end = low[at..]
                .find(&format!("</{name}"))
                .map_or(html.len(), |index| at + index);
            if name == "title" && page.title.is_empty() {
                page.title = inline(&html[at..end]);
            }
            at = html[end..]
                .find('>')
                .map_or(html.len(), |index| end + index + 1);
            continue;
        }
        match name.as_str() {
            "meta" => {
                let key = attribute(tag, "property")
                    .or_else(|| attribute(tag, "name"))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let dated = [
                    "article:published_time",
                    "date",
                    "dc.date",
                    "citation_publication_date",
                    "pubdate",
                ];
                if page.published.is_empty() && dated.contains(&key.as_str()) {
                    page.published = attribute(tag, "content")
                        .unwrap_or_default()
                        .chars()
                        .take(40)
                        .collect();
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                line_break(&mut out, 2);
                if !ending {
                    let level = name[1..].parse().unwrap_or(1);
                    out.push_str(&"#".repeat(level));
                    out.push(' ');
                }
            }
            "p" | "div" | "section" | "article" | "table" | "ul" | "ol" | "blockquote" | "pre"
            | "figure" | "dl" | "main" | "header" | "footer" | "aside" => line_break(&mut out, 2),
            "br" | "tr" | "dt" | "dd" | "figcaption" | "caption" => line_break(&mut out, 1),
            "li" if !ending => {
                line_break(&mut out, 1);
                out.push_str("- ");
            }
            "td" | "th" if !ending && !out.is_empty() && !out.ends_with('\n') => {
                out.push_str(" | ")
            }
            _ => {}
        }
    }
    let mut blank = 0;
    for line in out.lines().map(str::trim_end) {
        let empty = line.trim_matches(['#', '-', ' ', '|']).is_empty();
        blank = if empty { blank + 1 } else { 0 };
        if !empty {
            page.text.push_str(line);
            page.text.push('\n');
        } else if blank == 1 && !page.text.is_empty() {
            page.text.push('\n');
        }
    }
    page.text.truncate(page.text.trim_end().len());
    page
}

fn line_break(out: &mut String, count: usize) {
    if out.is_empty() {
        return;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    let have = out.len() - out.trim_end_matches('\n').len();
    for _ in have..count {
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_becomes_its_readable_text() {
        let html = "<html><head><title>A &amp; B</title><meta property=\"article:published_time\" content=\"2031-02-03\"><style>p{}</style></head>
            <body><nav>Home</nav><h1>Results</h1><p>It fell <b>from 120</b>&nbsp;ms to&#32;90&#x20;ms.</p><!-- <p>hidden</p> -->
            <ul><li>One</li><li>Two</li></ul><table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table><script>var x = '<p>no</p>';</script></body>";
        let page = page_text(html);
        assert_eq!(
            (page.title.as_str(), page.published.as_str()),
            ("A & B", "2031-02-03")
        );
        assert_eq!(
            page.text,
            "# Results\n\nIt fell from 120 ms to 90 ms.\n\n- One\n- Two\n\na | b\n1 | 2"
        );
    }

    #[test]
    fn broken_html_does_not_break_the_reader() {
        for html in [
            "<",
            "<p",
            "<script>",
            "&",
            "&#xffffffff;",
            "<title>",
            "é<b>ü</b>&é;",
        ] {
            let _ = page_text(html);
        }
    }
}
