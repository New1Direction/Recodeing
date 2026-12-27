//! The rules are compiled one by one, when the set of all rules says one matches. So the set and
//! the rules have to agree about every text.

use super::*;

/// Every text in the shared cases, and each of them in surroundings that move its edges.
fn texts() -> Vec<String> {
    fn collect(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(text) => out.push(text.clone()),
            Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
            Value::Object(members) => members.values().for_each(|item| collect(item, out)),
            _ => {}
        }
    }
    let mut plain = Vec::new();
    for vectors in [
        include_str!("../../../../native/tests/vectors/redaction/korg-redact-v1.json"),
        include_str!("../../tests/recode-redact-v1.json"),
    ] {
        collect(&serde_json::from_str(vectors).unwrap(), &mut plain);
    }
    let word = "a".repeat(40);
    let upper = "A".repeat(16);
    plain.extend([
        "-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----".to_string(),
        "-----BEGIN PRIVATE KEY-----\nMIIabc, cut off".to_string(),
        "https://user:hunter2@example.invalid/x".to_string(),
        format!("Bearer {word}"),
        format!("sk-{word}"),
        format!("ghp_{word} github_pat_{word}"),
        format!("xoxb-{word}"),
        format!("AKIA{upper} ASIA{upper}"),
        format!("AIza{}", "b".repeat(35)),
        format!("eyJ{word}.eyJ{word}.{word}"),
        "DB_PASSWORD=hunter2 API_KEY: 'x y' SECRET=${A}".to_string(),
        r#"{"password": "x", "token":"y\"z", "id_token" : ""}"#.to_string(),
    ]);
    let around: [fn(&str) -> String; 6] = [
        |text| text.to_string(),
        |text| format!("é{text}é"),
        |text| format!("x{text}x"),
        |text| format!("\n\t{text}\r\n"),
        |text| format!("{text}{text}"),
        |text| text.chars().rev().collect(),
    ];
    plain
        .iter()
        .flat_map(|text| around.iter().map(move |change| change(text)))
        .collect()
}

#[test]
fn the_set_and_the_rules_find_the_same() {
    let mut fired = vec![0; rules().len()];
    for text in texts() {
        let by_set: Vec<usize> = rule_set().matches(&text).into_iter().collect();
        let by_rule: Vec<usize> = (0..rules().len())
            .filter(|&index| rules()[index].regex().is_match(&text))
            .collect();
        assert_eq!(by_set, by_rule, "{text:?}");
        by_rule.iter().for_each(|&index| fired[index] += 1);
    }
    assert!(
        fired.iter().all(|&count| count > 0),
        "a rule without a case: {fired:?}"
    );
}

/// What the rules did when each was compiled up front, written out plainly: every rule in order,
/// again and again until nothing changes.
fn redact_plainly(text: &str) -> (String, Vec<&'static str>) {
    let mut now = text.to_string();
    let mut fired = Vec::new();
    for _ in 0..MAX_PASSES {
        let before = now.clone();
        for rule in rules() {
            let next = Regex::new(&rule.pat)
                .unwrap()
                .replace_all(&now, |found: &Captures| {
                    if (rule.harmless)(found, &mut Line::of(&now)) {
                        found[0].to_string()
                    } else {
                        (rule.repl)(found)
                    }
                })
                .into_owned();
            if next != now && !fired.contains(&rule.id) {
                fired.push(rule.id);
            }
            now = next;
        }
        if now == before {
            break;
        }
    }
    let order = rule_ids();
    fired.sort_by_key(|id| order.iter().position(|known| known == id));
    (now, fired)
}

#[test]
fn compiling_late_redacts_exactly_the_same() {
    let mut changed = 0;
    // Compiling eleven rules for each pass is slow, so this takes every third text.
    for text in texts().iter().step_by(3) {
        let expected = redact_plainly(text);
        assert_eq!(redact_string(text), expected, "{text:?}");
        assert_eq!(is_clean_str(text), expected.1.is_empty(), "{text:?}");
        changed += usize::from(!expected.1.is_empty());
    }
    assert!(changed > 20, "only {changed} texts had a finding");
}

#[test]
fn a_line_is_passed_over_once_however_many_matches_it_has() {
    // The second has no mark that ends an expression.
    for one in [
        "a.API_TOKEN=process.env.API_TOKEN;b(function(){return 1});",
        "API_TOKEN=process.env.API_TOKEN x ",
        "API_TOKEN=${API_TOKEN} x ",
    ] {
        let text = one.repeat(2000);
        let mut line = Line::of(&text);
        let values = text.match_indices('=').map(|(at, _)| at + 1);
        for at in values {
            assert!(names_a_place(&mut line, at), "{one}");
        }
        assert!(line.passed <= 2 * text.len(), "{one}: {}", line.passed);
        assert!(is_clean_str(&text), "{one}");
    }
}

#[test]
fn what_is_kept_of_a_line_is_not_taken_for_another_one() {
    let read = "API_TOKEN=process.env.API_TOKEN x";
    for (text, is_clean) in [
        (format!("{read}\n{read} || 'hunter2'"), false),
        (format!("{read} || 'hunter2'\n{read}"), false),
        (format!("{read} || \"hunter2\"; {read}, {read}"), false),
        (format!("{read}; b('text'); {read}\n'text'\n{read}"), true),
    ] {
        let plainly = redact_plainly(&text);
        assert_eq!(redact_string(&text), plainly, "{text}");
        assert_eq!(is_clean_str(&text), is_clean, "{text}");
    }
}
