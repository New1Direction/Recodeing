//! Data for charts: CSV text and histogram bins.

use super::{ChartError, ChartSpec, DataSource, Kind, Series, scale};

const MAX_ROWS: usize = 20_000;

/// Split CSV text into rows, following RFC 4180: quoted fields may hold commas, quotes (doubled)
/// and line breaks.
pub fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, ChartError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match (quoted, ch) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, ch) => field.push(ch),
            (false, '"') if field.is_empty() => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\r') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                if rows.len() > MAX_ROWS {
                    return Err(ChartError::Data(format!(
                        "the CSV has more than {MAX_ROWS} rows; aggregate it first"
                    )));
                }
            }
            (false, ch) => field.push(ch),
        }
    }
    if quoted {
        return Err(ChartError::Data(
            "the CSV ends inside a quoted field".into(),
        ));
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|row| row.iter().any(|cell| !cell.trim().is_empty()));
    Ok(rows)
}

/// A number cell. Blank, `NA`, `N/A`, `null`, `-` and `nan` are missing values.
fn cell(text: &str, line: usize, column: &str) -> Result<Option<f64>, ChartError> {
    let text = text.trim();
    if matches!(
        text.to_ascii_lowercase().as_str(),
        "" | "na" | "n/a" | "null" | "-" | "nan"
    ) {
        return Ok(None);
    }
    let plain = text.replace(',', "");
    let plain = plain.strip_suffix('%').unwrap_or(&plain);
    let plain = plain.strip_prefix('$').unwrap_or(plain);
    match plain.trim().parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(Some(value)),
        _ => Err(ChartError::Data(format!(
            "row {line}, column `{column}`: `{}` is not a number",
            text.chars().take(40).collect::<String>()
        ))),
    }
}

/// Categories and series from CSV text.
pub(super) fn from_csv(
    text: &str,
    source: &DataSource,
    numeric_x: bool,
) -> Result<(Vec<String>, Vec<Series>), ChartError> {
    let rows = parse_csv(text)?;
    let Some((header, rows)) = rows.split_first() else {
        return Err(ChartError::Data("the CSV is empty".into()));
    };
    let find = |name: &str| {
        header
            .iter()
            .position(|column| column.trim() == name)
            .ok_or_else(|| {
                ChartError::Data(format!(
                    "the CSV has no column `{name}`; it has {}",
                    header.join(", ")
                ))
            })
    };
    let maybe = |name: &str| (!name.is_empty()).then(|| find(name)).transpose();
    let x = find(&source.x)?;
    let (low, high) = (maybe(&source.low)?, maybe(&source.high)?);
    if source.y.is_empty() {
        return Err(ChartError::Spec("`data.y` names no column".into()));
    }
    let read = |row: &[String], at: usize, line: usize| {
        cell(row.get(at).map_or("", String::as_str), line, &header[at])
    };
    let mut categories: Vec<String> = Vec::new();
    let mut series: Vec<Series> = Vec::new();
    if source.group.is_empty() {
        if source.y.len() > 1 && low.is_some() {
            return Err(ChartError::Spec(
                "`data.low` and `data.high` need one `y` column, or a `group` column".into(),
            ));
        }
        for name in &source.y {
            let at = find(name)?;
            let mut one = Series {
                name: name.clone(),
                ..Series::default()
            };
            for (index, row) in rows.iter().enumerate() {
                let line = index + 2;
                let x_text = row.get(x).map_or("", String::as_str).trim();
                if numeric_x {
                    let Some(position) = cell(x_text, line, &source.x)? else {
                        return Err(ChartError::Data(format!("row {line} has no x value")));
                    };
                    one.x.push(position);
                } else if series.is_empty() {
                    if categories.iter().any(|known| known == x_text) {
                        return Err(ChartError::Data(format!(
                            "`{x_text}` is in column `{}` twice; aggregate the rows or name a `group` column",
                            source.x
                        )));
                    }
                    categories.push(x_text.to_string());
                }
                one.values.push(read(row, at, line)?);
                if let (Some(low), Some(high)) = (low, high) {
                    one.low.push(read(row, low, line)?);
                    one.high.push(read(row, high, line)?);
                }
            }
            series.push(one);
        }
        return Ok((categories, series));
    }
    let group = find(&source.group)?;
    let [value] = source.y.as_slice() else {
        return Err(ChartError::Spec(
            "with `data.group`, `data.y` names exactly one column".into(),
        ));
    };
    let value = find(value)?;
    let mut filled = std::collections::HashSet::new();
    for row in rows {
        let x_text = row.get(x).map_or("", String::as_str).trim().to_string();
        if !numeric_x && !categories.contains(&x_text) {
            categories.push(x_text);
        }
    }
    for (index, row) in rows.iter().enumerate() {
        let line = index + 2;
        let name = row.get(group).map_or("", String::as_str).trim();
        let at = match series.iter().position(|one| one.name == name) {
            Some(at) => at,
            None => {
                let blank = if numeric_x {
                    Vec::new()
                } else {
                    vec![None; categories.len()]
                };
                let interval = if low.is_some() {
                    blank.clone()
                } else {
                    Vec::new()
                };
                series.push(Series {
                    name: name.to_string(),
                    values: blank,
                    low: interval.clone(),
                    high: interval,
                    x: Vec::new(),
                });
                series.len() - 1
            }
        };
        let x_text = row.get(x).map_or("", String::as_str).trim();
        let known = (
            read(row, value, line)?,
            low.map(|at| read(row, at, line)).transpose()?.flatten(),
            high.map(|at| read(row, at, line)).transpose()?.flatten(),
        );
        let one = &mut series[at];
        if numeric_x {
            let Some(position) = cell(x_text, line, &source.x)? else {
                return Err(ChartError::Data(format!("row {line} has no x value")));
            };
            one.x.push(position);
            one.values.push(known.0);
            if low.is_some() {
                one.low.push(known.1);
                one.high.push(known.2);
            }
            continue;
        }
        let Some(place) = categories.iter().position(|known| known == x_text) else {
            continue;
        };
        if !filled.insert((at, place)) {
            return Err(ChartError::Data(format!(
                "row {line} repeats `{x_text}` for `{name}`; aggregate the rows first"
            )));
        }
        one.values[place] = known.0;
        if low.is_some() {
            one.low[place] = known.1;
            one.high[place] = known.2;
        }
    }
    Ok((categories, series))
}

/// Count one series into bins, as a bar chart spec.
pub(super) fn histogram(spec: &ChartSpec) -> Result<ChartSpec, ChartError> {
    let [series] = spec.series.as_slice() else {
        return Err(ChartError::Data("a histogram takes one series".into()));
    };
    let mut values: Vec<f64> = series.values.iter().flatten().copied().collect();
    values.sort_by(f64::total_cmp);
    let (lo, hi) = (values[0], values[values.len() - 1]);
    // Sturges' rule when no bin count is given, then a round bin width.
    let wanted = spec.bins.map_or_else(
        || ((values.len() as f64).log2().ceil() + 1.0).clamp(4.0, 24.0),
        |bins| f64::from(bins.clamp(2, 60)),
    );
    let (start, _, edges) = scale::ticks(
        super::ScaleKind::Linear,
        (lo, hi),
        (None, None),
        false,
        wanted,
    );
    let step = if edges.len() > 1 {
        edges[1] - edges[0]
    } else {
        1.0
    };
    // A value on the last edge gets a bin of its own, as every bin holds its lower edge.
    let count = (((hi - start) / step + 1e-9).floor() as usize + 1).min(MAX_BINS);
    let mut counts = vec![0u32; count];
    for value in &values {
        let at = (((value - start) / step + 1e-9).floor().max(0.0) as usize).min(count - 1);
        counts[at] += 1;
    }
    let mut out = spec.clone();
    out.kind = Kind::Histogram;
    out.categories = (0..count)
        .map(|index| {
            let from = start + index as f64 * step;
            format!("{}–{}", scale::show(from), scale::show(from + step))
        })
        .collect();
    out.series = vec![Series {
        name: series.name.clone(),
        values: counts.iter().map(|count| Some(f64::from(*count))).collect(),
        ..Series::default()
    }];
    if out.y.label.is_empty() {
        out.y.label = "Count".into();
    }
    if out.note.is_empty() {
        out.note = format!(
            "n = {}. Each bin includes its lower edge.",
            scale::show(values.len() as f64)
        );
    }
    out.horizontal = Some(false);
    Ok(out)
}

const MAX_BINS: usize = 60;

#[cfg(test)]
mod tests {
    use super::*;

    fn source(x: &str, y: &[&str]) -> DataSource {
        DataSource {
            csv: "d.csv".into(),
            x: x.into(),
            y: y.iter().map(|name| name.to_string()).collect(),
            ..DataSource::default()
        }
    }

    #[test]
    fn csv_quotes_blanks_and_bad_cells_are_told_apart() {
        let text = "name,\"ms, p50\",note\n\"a \"\"x\"\"\",1,\nb,NA,\n";
        let (names, series) = from_csv(text, &source("name", &["ms, p50"]), false).unwrap();
        assert_eq!(names, ["a \"x\"", "b"]);
        assert_eq!(series[0].values, [Some(1.0), None]);
        let bad = from_csv("a,b\nx,ten\n", &source("a", &["b"]), false).unwrap_err();
        assert!(bad.to_string().contains("row 2, column `b`"), "{bad}");
        assert!(from_csv("a,b\nx,1\nx,2\n", &source("a", &["b"]), false).is_err());
        assert!(from_csv("a,b\nx,1\n", &source("a", &["c"]), false).is_err());
        assert!(parse_csv("a,\"b\n").is_err());
    }

    #[test]
    fn long_data_becomes_one_series_per_group_with_gaps_left_missing() {
        let mut long = source("day", &["ms"]);
        long.group = "arm".into();
        let text = "day,arm,ms\n1,base,10\n1,new,8\n2,base,12\n";
        let (days, series) = from_csv(text, &long, false).unwrap();
        assert_eq!(days, ["1", "2"]);
        assert_eq!(series[1].name, "new");
        assert_eq!(series[1].values, [Some(8.0), None]);
    }
}
