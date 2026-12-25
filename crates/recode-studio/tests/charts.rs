//! Charts drawn from specs: what the picture says, what is refused, and that it is repeatable.

use recode_studio::chart::{ChartSpec, render, render_html};
use serde_json::{Value, json};

fn spec(value: Value) -> ChartSpec {
    serde_json::from_value(value).unwrap()
}

fn latency() -> Value {
    json!({
        "kind": "bar", "title": "Version 3 answers faster", "source": "bench run 12",
        "y": {"label": "Latency", "unit": "ms"},
        "categories": ["p50", "p95", "p99"],
        "series": [
            {"name": "v2", "values": [120, 480, null]},
            {"name": "v3", "values": [90, 300.5, 610]}
        ]
    })
}

#[test]
fn every_kind_draws_each_known_value_where_the_axis_says_it_is() {
    let line = json!({"kind": "line", "title": "t", "source": "s", "y": {"label": "Load"},
        "categories": ["2024-01-01", "2024-01-02", "2024-03-01"],
        "series": [{"name": "a", "values": [1, 5, 3], "low": [0, 4, 2], "high": [2, 6, 4]}], "note": "95% CI"});
    let scatter = json!({"kind": "scatter", "title": "t", "x": {"scale": "log"}, "y": {"scale": "log"},
        "series": [{"name": "a", "x": [1, 10, 4000], "values": [3, 70, 9000]}]});
    let dot = json!({"kind": "dot", "title": "t", "categories": ["m1", "m2"], "y": {"min": 60, "max": 90},
        "series": [{"values": [71.2, 84.9], "low": [70, 83], "high": [73, 86]}]});
    let stacked = json!({"kind": "stacked_bar", "title": "t", "categories": ["x", "y"],
        "series": [{"name": "a", "values": [1, 2]}, {"name": "b", "values": [3, 4]}]});
    let histogram = json!({"kind": "histogram", "title": "t",
        "series": [{"values": [1, 2, 2, 3, 3, 3, 4, 4, 5, 9]}]});
    for (value, count) in [
        (latency(), 5),
        (line, 3),
        (scatter, 3),
        (dot, 2),
        (stacked, 4),
        (histogram, 0),
    ] {
        let kind = value["kind"].clone();
        let chart = render(&spec(value)).unwrap();
        if count > 0 {
            assert_eq!(chart.marks.len(), count, "{kind}");
        } else {
            let total: f64 = chart.marks.iter().map(|mark| mark.value).sum();
            assert_eq!(total, 10.0, "every value is in exactly one bin");
        }
        assert!(
            chart.readback_error < 1e-4,
            "{kind}: {}",
            chart.readback_error
        );
        assert!(chart.svg.starts_with("<svg") && chart.svg.contains("<title"));
    }
}

#[test]
fn a_missing_value_is_a_gap_and_is_said_so() {
    let chart = render(&spec(latency())).unwrap();
    assert!(chart.marks.iter().all(|mark| mark.value > 0.0));
    assert!(chart.svg.contains("no data"));
    assert!(chart.warnings.iter().any(|w| w.contains("1 missing")));
    let line = json!({"kind": "line", "title": "t", "categories": ["a", "b", "c", "d", "e"],
        "series": [{"values": [1, 2, null, 4, 5]}]});
    let chart = render(&spec(line)).unwrap();
    assert_eq!(chart.svg.matches("data-line=\"0\"").count(), 2);
}

#[test]
fn uneven_dates_are_spaced_by_time() {
    let line = json!({"kind": "line", "title": "t", "categories": ["2024-01-01", "2024-01-11", "2024-03-01"],
        "series": [{"values": [1, 2, 3]}]});
    let marks = render(&spec(line)).unwrap().marks;
    let (first, second) = (marks[1].cx - marks[0].cx, marks[2].cx - marks[1].cx);
    assert!((second / first - 5.0).abs() < 0.01, "50 days against 10");
}

#[test]
fn misleading_or_broken_specs_are_refused_with_the_reason() {
    let refuse = |change: &dyn Fn(&mut Value), needle: &str| {
        let mut value = latency();
        change(&mut value);
        let error = render(&spec(value)).unwrap_err().to_string();
        assert!(error.contains(needle), "{error}");
    };
    refuse(&|v| v["y"]["min"] = json!(50), "starts at zero");
    refuse(&|v| v["y"]["scale"] = json!("log"), "log axis");
    refuse(
        &|v| v["series"][0]["values"] = json!([1, 2]),
        "2 values for 3 categories",
    );
    refuse(&|v| v["title"] = json!(" "), "title");
    refuse(
        &|v| v["highlight"] = json!("v9"),
        "neither a series nor a category",
    );
    refuse(&|v| v["accent"] = json!("#fafafa"), "contrast");
    refuse(&|v| v["y"]["max"] = json!(400), "cut off");
    refuse(
        &|v| {
            v["series"] = json!(
                (0..9)
                    .map(|i| json!({"name": format!("s{i}"), "values": [1,2,3]}))
                    .collect::<Vec<_>>()
            )
        },
        "cannot be told apart",
    );
    refuse(
        &|v| {
            v["series"][1]["low"] = json!([95, 1, 1]);
            v["series"][1]["high"] = json!([99, 999, 999]);
        },
        "outside its interval",
    );
    assert!(serde_json::from_value::<ChartSpec>(json!({"kind": "pie", "title": "t"})).is_err());
    assert!(
        serde_json::from_value::<ChartSpec>(json!({"kind": "bar", "title": "t", "y2": {}}))
            .is_err()
    );
}

#[test]
fn labels_do_not_run_into_each_other() {
    let names: Vec<String> = (0..6).map(|i| format!("series number {i}")).collect();
    let series: Vec<Value> = names
        .iter()
        .enumerate()
        .map(|(i, name)| json!({"name": name, "values": [i, 10.0 + i as f64 * 0.01]}))
        .collect();
    let chart = render(&spec(
        json!({"kind": "line", "title": "t", "categories": ["a", "b"], "series": series}),
    ))
    .unwrap();
    let mut ys: Vec<f64> = chart
        .svg
        .lines()
        .filter(|line| line.contains("series number"))
        .filter_map(|line| line.split(" y=\"").nth(1)?.split('"').next()?.parse().ok())
        .collect();
    ys.sort_by(f64::total_cmp);
    assert_eq!(ys.len(), 6);
    assert!(
        ys.windows(2).all(|pair| pair[1] - pair[0] >= 16.0),
        "{ys:?}"
    );
}

#[test]
fn the_page_is_self_contained_repeatable_and_holds_the_numbers() {
    let mut value = latency();
    value["series"][0]["name"] = json!("</script><img src=x>");
    let (page, _) = render_html(&spec(value.clone())).unwrap();
    assert_eq!(page, render_html(&spec(value)).unwrap().0);
    assert!(!page.contains("<img"));
    assert!(!page.contains("src=\"http") && !page.contains("@import") && !page.contains("url("));
    for number in ["120 ms", "300.5 ms", "610 ms", "no data"] {
        assert!(page.contains(number), "{number}");
    }
    assert!(page.contains("<details>") && page.contains("aria-live"));
}

#[test]
fn csv_data_fills_the_spec() {
    let mut chart = spec(
        json!({"kind": "line", "title": "t", "data": {"csv": "x.csv", "x": "day", "y": ["ms"], "group": "arm"}}),
    );
    assert!(render(&chart).is_err(), "data must be read first");
    chart
        .fill_from_csv("day,arm,ms\n2024-01-01,a,5\n2024-01-02,a,6\n2024-01-01,b,7\n")
        .unwrap();
    let drawn = render(&chart).unwrap();
    assert_eq!(drawn.marks.len(), 3);
    assert_eq!(chart.series[1].values, [Some(7.0), None]);
}

#[test]
fn a_fit_is_computed_drawn_and_written_on_the_chart() {
    let x: Vec<f64> = (1..=20).map(f64::from).collect();
    let y: Vec<f64> = x.iter().map(|x| 3.0 * x.powf(0.5)).collect();
    let mut value = json!({"kind": "scatter", "title": "t", "source": "s", "fit": "power",
        "x": {"label": "Hours", "scale": "log"}, "y": {"label": "Wear", "scale": "log"},
        "series": [{"x": x, "values": y}]});
    let chart = render(&spec(value.clone())).unwrap();
    assert!(chart.svg.contains(r#"data-fit="0.5""#));
    assert!(
        chart
            .description
            .contains("y = 3 × x^0.5 (R² = 1.000, n = 20"),
        "{}",
        chart.description
    );
    value["kind"] = json!("line");
    assert!(
        render(&spec(value))
            .unwrap_err()
            .to_string()
            .contains("`fit` needs")
    );
}

#[test]
fn few_points_carry_their_values_and_months_their_names() {
    let chart = render(&spec(
        json!({"kind": "line", "title": "t", "source": "s", "y": {"label": "Level", "min": 0},
        "categories": ["2023-11", "2023-12", "2024-01", "2024-02", "2024-03"],
        "series": [{"values": [12, 13.5, null, null, 9]}]}),
    ))
    .unwrap();
    for text in [
        "Nov", "2023", "Jan", "2024", "12.0", "13.5", "9.0", "No data",
    ] {
        assert!(chart.svg.contains(&format!(">{text}</text>")), "{text}");
    }
    assert!(!chart.svg.contains(">2023-11<"));
}

#[test]
fn a_large_heatmap_leaves_the_numbers_to_the_colours() {
    let map = |columns: usize| {
        let names: Vec<String> = (0..columns).map(|at| format!("h{at}")).collect();
        let values: Vec<usize> = (0..columns).map(|at| 1000 + at).collect();
        json!({"kind": "heatmap", "title": "t", "source": "s", "y": {"label": "Calls"}, "split_before": ["Sat"],
            "categories": names,
            "series": [{"name": "Fri", "values": values}, {"name": "Sat", "values": values}]})
    };
    let small = render(&spec(map(4))).unwrap().svg;
    assert!(small.contains(">1,003</text>"));
    let large = render(&spec(map(24))).unwrap().svg;
    assert!(!large.contains(">1,003</text>"));
    let mut wrong = map(4);
    wrong["split_before"] = json!(["Sunday"]);
    assert!(
        render(&spec(wrong))
            .unwrap_err()
            .to_string()
            .contains("Sunday")
    );
}

#[test]
fn losses_differ_from_gains_in_colour_and_sign() {
    let mut value = json!({"kind": "bar", "title": "Three grew", "source": "s", "y": {"unit": "%"},
        "categories": ["North", "East", "South"], "series": [{"values": [11.2, 0, -9.5]}]});
    let svg = render(&spec(value.clone())).unwrap().svg;
    assert!(svg.contains(">+11.2%<") && svg.contains(">−9.5%<") && svg.contains(">0.0%<"));
    assert!(svg.contains("fill=\"#1f5fbf\"") && svg.contains("fill=\"#c2410c\""));
    // An accent close to the usual colour for losses gets another one against it.
    value["accent"] = json!("#b83b10");
    let svg = render(&spec(value.clone())).unwrap().svg;
    assert!(!svg.contains("#c2410c") && svg.contains("fill=\"#b83b10\""));
    // All on one side: one colour and no signs.
    value["series"][0]["values"] = json!([11.2, 1, 9.5]);
    let svg = render(&spec(value)).unwrap().svg;
    assert!(svg.contains(">11.2%<") && !svg.contains(">+"));
}

#[test]
fn columns_stand_beside_the_bars_and_must_fit_them() {
    let mut value = json!({"kind": "bar", "title": "Three grew", "source": "s", "y": {"unit": "%"},
        "categories": ["North", "South"], "series": [{"values": [11.2, -9.5]}],
        "columns": [{"name": "2014", "values": ["125,000", "40,000"]}, {"name": "2024", "values": ["139,000", "36,200"]}]});
    let chart = render(&spec(value.clone())).unwrap();
    for text in [">2014<", ">125,000<", ">36,200<"] {
        assert!(chart.svg.contains(text), "{text}");
    }
    assert!(
        chart
            .marks
            .iter()
            .all(|mark| mark.cx < 960.0 - 24.0 - 140.0)
    );
    assert!(chart.readback_error < 1e-4);
    let why = |value: &Value| render(&spec(value.clone())).unwrap_err().to_string();
    value["columns"][0]["values"] = json!(["125,000"]);
    assert!(why(&value).contains("`2014` has 1 entries for 2 categories"));
    value["columns"] = json!([{"name": "n", "values": ["1", "2"]}]);
    value["horizontal"] = json!(false);
    assert!(why(&value).contains("beside lying bars"));
}

#[test]
fn a_single_fit_line_is_seen_over_its_points() {
    let points: Vec<f64> = (1..40).map(f64::from).collect();
    let values: Vec<f64> = points.iter().map(|x| 2.0 * x + 1.0).collect();
    let mut value = json!({"kind": "scatter", "title": "t", "source": "s", "fit": "linear",
        "series": [{"name": "a", "x": points, "values": values}]});
    let svg = render(&spec(value.clone())).unwrap().svg;
    let line = svg.find("data-fit").unwrap();
    assert!(
        line > svg.rfind("data-mark").unwrap(),
        "drawn over the points"
    );
    assert!(svg[line..].contains("stroke=\"#c2410c\""));
    // Two clouds: each line has the colour of its own points.
    let other = json!({"name": "b", "x": points, "values": points});
    value["series"].as_array_mut().unwrap().push(other);
    let svg = render(&spec(value)).unwrap().svg;
    let after = &svg[svg.find("data-fit").unwrap()..];
    assert!(after[..after.find("/>").unwrap()].contains("#1f5fbf"));
}

#[test]
fn a_heatmap_key_has_round_numbers() {
    let row = |name: &str, top: f64| json!({"name": name, "values": [0, 40, top]});
    let key = |top: f64| {
        let value = json!({"kind": "heatmap", "title": "t", "source": "s", "categories": ["a", "b", "c"],
            "series": [row("x", 60.0), row("y", top)]});
        render(&spec(value)).unwrap().svg
    };
    let svg = key(114.0);
    let ends = &svg[svg.rfind("height=\"13\"").unwrap()..];
    assert!(ends.contains(">100<") && !ends.contains(">114<"), "{ends}");
    // Without a round number near the dark end, the highest value names it.
    let svg = key(148.0);
    let ends = &svg[svg.rfind("height=\"13\"").unwrap()..];
    assert!(ends.contains(">148<"), "{ends}");
}
