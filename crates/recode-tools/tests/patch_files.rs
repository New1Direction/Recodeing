use recode_core::{CancellationToken, Display, ToolCall};
use recode_tools::ExecutionOptions;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

fn preview_call(edits: Value) -> ToolCall {
    ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits}),
    }
}

fn call(edits: Value) -> ToolCall {
    ToolCall {
        id: "patch".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":"0".repeat(64), "edits":edits}),
    }
}

fn run(root: &Path, edits: Value) -> recode_core::ToolOutput {
    let prev = recode_tools::prepare(&preview_call(edits.clone()), root)
        .unwrap()
        .run(root);
    if prev.is_error {
        return prev;
    }
    let review_id = prev.data["review_id"].as_str().unwrap().to_owned();
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":review_id, "edits":edits}),
    };
    recode_tools::prepare(&apply, root).unwrap().run(root)
}

#[test]
fn patch_tool_advertises_the_multi_replacement_input_and_correct_effect() {
    let spec = recode_tools::specs()
        .into_iter()
        .find(|s| s.name == "patch")
        .unwrap();
    assert_eq!(spec.effect, recode_core::Effect::NonIdempotentEffect);
    assert!(recode_tools::specs().iter().all(|s| !matches!(
        s.name.as_str(),
        "edit_file" | "patch_files" | "preview_patch"
    )));
    let edits = &spec.input_schema["properties"]["edits"];
    assert_eq!(edits["maxItems"], 8);
    let properties = &edits["items"]["properties"];
    assert_eq!(properties["old_text"]["type"], "string");
    assert_eq!(properties["new_text"]["type"], "string");
    assert_eq!(properties["replacements"]["maxItems"], 128);
    assert_eq!(
        properties["replacements"]["items"]["required"],
        json!(["old_text", "new_text"])
    );
}

#[test]
fn one_review_can_preview_and_apply_multiple_replacements_per_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "one 😀 two three").unwrap();
    fs::write(root.join("b"), "first and second").unwrap();
    // The requests need not be ordered by where they occur in the original file.
    let edits = json!([
        {"path":"a", "replacements":[
            {"old_text":"three", "new_text":"3"},
            {"old_text":"😀", "new_text":"sun"},
            {"old_text":"one", "new_text":"1"}
        ]},
        {"path":"b", "old_text":"second", "new_text":"2"}
    ]);
    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let prepared = recode_tools::prepare(&preview, &root).unwrap();
    assert_eq!(prepared.facts().reads, [root.join("a"), root.join("b")]);
    assert!(prepared.facts().writes.is_empty());
    let preview = prepared.run(&root);
    assert!(!preview.is_error, "{}", preview.text());
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        "one 😀 two three"
    );
    assert_eq!(
        fs::read_to_string(root.join("b")).unwrap(),
        "first and second"
    );
    let review_id = preview.data["review_id"].as_str().unwrap();
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":edits, "review_id":review_id}),
    };
    let prepared = recode_tools::prepare(&apply, &root).unwrap();
    assert_eq!(prepared.facts().writes, [root.join("a"), root.join("b")]);
    let result = prepared.run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "1 sun two 3");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "first and 2");
}

#[test]
fn overlapping_or_dependent_replacements_leave_all_files_unchanged() {
    let cases = [
        json!([
            {"old_text":"bcd", "new_text":"x"},
            {"old_text":"cde", "new_text":"y"}
        ]),
        json!([
            {"old_text":"abc", "new_text":"new-text"},
            {"old_text":"new-text", "new_text":"y"}
        ]),
    ];
    for replacements in cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), "abcdef").unwrap();
        let result = run(
            &root,
            json!([
                {"path":"a", "old_text":"first", "new_text":"changed"},
                {"path":"b", "replacements":replacements}
            ]),
        );
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], false);
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "abcdef");
    }
}

#[test]
fn a_review_id_refuses_reordered_replacements_even_if_the_result_matches() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first second").unwrap();
    let mut edits = json!([{"path":"a", "replacements":[
        {"old_text":"first", "new_text":"one"},
        {"old_text":"second", "new_text":"two"}
    ]}]);
    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let result = recode_tools::prepare(&preview, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    let review_id = result.data["review_id"].as_str().unwrap();
    edits[0]["replacements"].as_array_mut().unwrap().reverse();
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":edits, "review_id":review_id}),
    };
    let result = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(result.is_error);
    assert_eq!(result.data["error"], "patch_review_changed");
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first second");
}

#[test]
fn replacement_count_is_bounded_across_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let markers: Vec<_> = (0..128).map(|n| format!("[{n:03}]")).collect();
    fs::write(root.join("a"), markers.join(" ")).unwrap();
    fs::write(root.join("b"), "before").unwrap();
    let replacements: Vec<_> = markers
        .iter()
        .map(|marker| json!({"old_text":marker, "new_text":format!("new{marker}")}))
        .collect();
    let too_many = json!([
        {"path":"a", "replacements":replacements},
        {"path":"b", "old_text":"before", "new_text":"after"}
    ]);
    assert!(recode_tools::prepare(&call(too_many), &root).is_err());
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "before");
    let output = run(&root, json!([{"path":"a", "replacements":replacements}]));
    assert!(!output.is_error, "{}", output.text());
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        markers
            .iter()
            .map(|marker| format!("new{marker}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
}

#[test]
fn invalid_replacement_forms_and_no_op_combination_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "ab").unwrap();
    let invalid = [
        json!({"path":"a", "replacements":[]}),
        json!({"path":"a", "old_text":"a", "new_text":"x", "replacements":[]}),
        json!({"path":"a", "replacements":[{"old_text":"a", "new_text":"x", "extra":true}]}),
        json!({"path":"a", "replacements":[{"old_text":"", "new_text":"x"}]}),
        json!({"path":"a", "replacements":[{"old_text":"a", "new_text":"a"}]}),
        json!({"path":"a", "replacements":[{"old_text":"a", "new_text":"\0"}]}),
    ];
    for entry in invalid {
        assert!(recode_tools::prepare(&call(json!([entry])), &root).is_err());
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "ab");
    }
    let output = run(
        &root,
        json!([{"path":"a", "replacements":[
            {"old_text":"a", "new_text":""}, {"old_text":"b", "new_text":"ab"}
        ]}]),
    );
    assert!(output.is_error);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "ab");
}

#[test]
fn multiple_replacements_cannot_assemble_a_recognized_credential() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::write(root.join("b"), "PREFIX-BEFORE").unwrap();
    let output = run(
        &root,
        json!([
            {"path":"a", "old_text":"first", "new_text":"changed"},
            {"path":"b", "replacements":[
                {"old_text":"PREFIX", "new_text":"sk"},
                {"old_text":"BEFORE", "new_text":"x".repeat(32)}
            ]}
        ]),
    );
    assert!(output.is_error);
    assert!(!output.text().contains(&format!("sk-{}", "x".repeat(32))));
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "PREFIX-BEFORE");
}

#[test]
fn multi_replacement_input_and_result_size_limits_apply_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::write(root.join("b"), "one two").unwrap();
    let oversized_input = json!([{"path":"b", "replacements":[
        {"old_text":"one", "new_text":"x".repeat(recode_tools::PATCH_MAX_INPUT_BYTES)}
    ]}]);
    assert!(recode_tools::prepare(&call(oversized_input), &root).is_err());
    fs::write(
        root.join("b"),
        format!(
            "{} one two",
            "z".repeat(recode_tools::PATCH_MAX_FILE_BYTES - 10)
        ),
    )
    .unwrap();
    let oversized_result = json!([
        {"path":"a", "old_text":"first", "new_text":"changed"},
        {"path":"b", "replacements":[
            {"old_text":"one", "new_text":"x".repeat(100)},
            {"old_text":"two", "new_text":"2"}
        ]}
    ]);
    let output = run(&root, oversized_result);
    assert!(output.is_error);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(
        fs::metadata(root.join("b")).unwrap().len(),
        (recode_tools::PATCH_MAX_FILE_BYTES - 2) as u64
    );
}

#[cfg(unix)]
#[test]
fn old_review_ids_are_not_accepted_under_the_new_format() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "before").unwrap();
    let metadata = fs::metadata(root.join("a")).unwrap();
    let old_identities = [
        json!([
            "recode-patch-review@v1",
            root.to_str().unwrap(),
            [[
                "a",
                "before",
                "after",
                "before",
                "after",
                metadata.dev(),
                metadata.ino(),
                metadata.mode(),
                metadata.uid(),
                metadata.gid()
            ]]
        ]),
        json!([
            "recode-patch-review@v2",
            root.to_str().unwrap(),
            [[
                "a",
                [["before", "after"]],
                "before",
                "after",
                metadata.dev(),
                metadata.ino(),
                metadata.mode(),
                metadata.uid(),
                metadata.gid()
            ]]
        ]),
    ];
    for old_identity in old_identities {
        let old_id = hex::encode(recode_ffi::sha256(
            &serde_json::to_vec(&old_identity).unwrap(),
        ));
        let apply = ToolCall {
            id: "apply".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "edits":[{"path":"a", "old_text":"before", "new_text":"after"}], "review_id":old_id}),
        };
        let output = recode_tools::prepare(&apply, &root).unwrap().run(&root);
        assert!(output.is_error);
        assert_eq!(output.data["error"], "patch_review_changed");
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "before");
    }
}

#[test]
fn preview_can_bind_a_later_multi_file_edit_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::write(root.join("b"), "second").unwrap();
    let edits = json!([
        {"path":"a", "old_text":"first", "new_text":"one"},
        {"path":"b", "old_text":"second", "new_text":"two"}
    ]);
    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let prepared = recode_tools::prepare(&preview, &root).unwrap();
    assert!(prepared.facts().writes.is_empty());
    assert_eq!(prepared.facts().reads, [root.join("a"), root.join("b")]);
    let output = prepared.run(&root);
    assert!(!output.is_error, "{}", output.text());
    assert_eq!(output.data["format"], "recode-patch-review@v4");
    let review_id = output.data["review_id"].as_str().unwrap();
    assert!(output.text().contains(review_id));
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "second");

    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":edits, "review_id":review_id}),
    };
    let output = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(!output.is_error, "{}", output.text());
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "two");
}

#[test]
fn a_review_id_refuses_changed_inputs_or_targets_before_any_write() {
    for change in ["input", "target", "project"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("first");
        let other = dir.path().join("other");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        let root = root.canonicalize().unwrap();
        let other = other.canonicalize().unwrap();
        for project in [&root, &other] {
            fs::write(project.join("a"), "first").unwrap();
            fs::write(project.join("b"), "second").unwrap();
        }
        let edits = json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"b", "old_text":"second", "new_text":"two"}
        ]);
        let preview = ToolCall {
            id: "preview".into(),
            name: "patch".into(),
            input: json!({"dry_run":true, "edits":edits.clone()}),
        };
        let result = recode_tools::prepare(&preview, &root).unwrap().run(&root);
        assert!(!result.is_error, "{}", result.text());
        let review_id = result.data["review_id"].as_str().unwrap();
        let mut changed_edits = edits.clone();
        if change == "input" {
            changed_edits[0]["new_text"] = json!("different");
        }
        if change == "target" {
            fs::write(root.join("b"), "second and more").unwrap();
        }
        let target = if change == "project" { &other } else { &root };
        let apply = ToolCall {
            id: "apply".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "edits":changed_edits, "review_id":review_id}),
        };
        let output = recode_tools::prepare(&apply, target).unwrap().run(target);
        assert!(output.is_error, "changed {change} was accepted");
        assert_eq!(output.data["error"], "patch_review_changed");
        assert_eq!(output.data["outcome_unknown"], false);
        assert_eq!(fs::read_to_string(target.join("a")).unwrap(), "first");
        assert_eq!(
            fs::read_to_string(target.join("b")).unwrap(),
            if change == "target" {
                "second and more"
            } else {
                "second"
            }
        );
    }
}

#[test]
fn malformed_review_ids_are_refused_for_edits_and_previews() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    let edits = json!([{"path":"a", "old_text":"first", "new_text":"one"}]);
    for dry_run in [false, true] {
        let call = ToolCall {
            id: "call".into(),
            name: "patch".into(),
            input: json!({"dry_run":dry_run, "edits":edits.clone(), "review_id":"bad"}),
        };
        assert!(recode_tools::prepare(&call, &root).is_err());
    }
    let missing_review = ToolCall {
        id: "call".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":edits}),
    };
    assert!(recode_tools::prepare(&missing_review, &root).is_err());
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
}

#[test]
fn a_large_preview_can_be_read_in_review_bound_pages_then_applied() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let old = "a".repeat(30_000);
    let new = "😀".repeat(8_000);
    fs::write(root.join("a"), &old).unwrap();
    let edits = json!([{"path":"a", "old_text":old, "new_text":new}]);
    let mut offset = 0usize;
    let mut id = None::<String>;
    let mut all = String::new();
    let mut page_count = 0;
    loop {
        let mut input = json!({"dry_run":true, "edits":edits.clone(), "diff_offset":offset});
        if let Some(expected) = &id {
            input["review_id"] = json!(expected);
        }
        if offset > 0 && page_count % 2 == 1 {
            input["diff_limit"] = json!(1024);
        }
        let call = ToolCall {
            id: "page".into(),
            name: "patch".into(),
            input,
        };
        let output = recode_tools::prepare(&call, &root).unwrap().run(&root);
        assert!(!output.is_error, "{}", output.text());
        let actual = output.data["review_id"].as_str().unwrap();
        if let Some(expected) = &id {
            assert_eq!(expected, actual);
        } else {
            id = Some(actual.to_owned());
        }
        assert_eq!(output.data["diff_offset"], offset);
        let page = output.data["diff_page"].as_str().unwrap();
        assert!(!page.is_empty());
        assert!(page.len() <= 8192);
        assert!(output.text().contains(page));
        all.push_str(page);
        page_count += 1;
        assert!(page_count < 100);
        match output.data["next_diff_offset"].as_u64() {
            Some(next) => {
                assert_eq!(next as usize, all.len());
                offset = next as usize;
            }
            None => {
                assert_eq!(output.data["diff_total_bytes"], all.len());
                break;
            }
        }
    }
    assert!(page_count > 2);
    assert!(all.contains(&"a".repeat(30_000)));
    assert!(all.contains(&"😀".repeat(8_000)));
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        "a".repeat(30_000)
    );
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":edits, "review_id":id.unwrap()}),
    };
    let result = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        "😀".repeat(8_000)
    );
}

#[test]
fn preview_continuation_refuses_a_changed_request_or_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "before and unchanged").unwrap();
    let edits = json!([{"path":"a", "old_text":"before", "new_text":"after"}]);
    let first = ToolCall {
        id: "first".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone(), "diff_limit":8}),
    };
    let result = recode_tools::prepare(&first, &root).unwrap().run(&root);
    assert!(!result.is_error, "{}", result.text());
    let review_id = result.data["review_id"].as_str().unwrap();
    let offset = result.data["next_diff_offset"].as_u64().unwrap();
    let mut changed = edits.clone();
    changed[0]["new_text"] = json!("different");
    let next = ToolCall {
        id: "next".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":changed, "diff_limit":8, "diff_offset":offset, "review_id":review_id}),
    };
    let changed_result = recode_tools::prepare(&next, &root).unwrap().run(&root);
    assert!(changed_result.is_error);
    assert_eq!(changed_result.data["error"], "patch_review_changed");
    assert!(changed_result.data.get("diff_page").is_none());
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        "before and unchanged"
    );
    fs::write(root.join("a"), "before and changed externally").unwrap();
    let next = ToolCall {
        id: "next".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits, "diff_limit":8, "diff_offset":offset, "review_id":review_id}),
    };
    let result = recode_tools::prepare(&next, &root).unwrap().run(&root);
    assert!(result.is_error);
    assert_eq!(result.data["error"], "patch_review_changed");
    assert!(result.data.get("diff_page").is_none());
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        "before and changed externally"
    );
}

#[test]
fn preview_pagination_rejects_unbound_or_invalid_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "a😀b").unwrap();
    let edits = json!([{"path":"a", "old_text":"b", "new_text":"c"}]);
    for extra in [
        json!({"diff_offset":1}),
        json!({"diff_limit":0}),
        json!({"diff_limit":3}),
        json!({"diff_offset":-1}),
        json!({"diff_limit":24577}),
    ] {
        let mut input = json!({"edits":edits.clone()});
        input
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let call = ToolCall {
            id: "invalid".into(),
            name: "patch".into(),
            input,
        };
        assert!(recode_tools::prepare(&call, &root).is_err());
    }
    let first = ToolCall {
        id: "first".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let result = recode_tools::prepare(&first, &root).unwrap().run(&root);
    let id = result.data["review_id"].as_str().unwrap();
    let page = result.data["diff_page"].as_str().unwrap();
    let inside_emoji = page.find('😀').unwrap() + 1;
    for offset in [inside_emoji, page.len()] {
        let call = ToolCall {
            id: "invalid".into(),
            name: "patch".into(),
            input: json!({"dry_run":true, "edits":edits.clone(), "diff_offset":offset, "review_id":id}),
        };
        assert!(
            recode_tools::prepare(&call, &root)
                .unwrap()
                .run(&root)
                .is_error
        );
    }
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":id, "edits":edits, "diff_offset":0, "diff_limit":100}),
    };
    let out = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(!out.is_error && fs::read_to_string(root.join("a")).unwrap() == "a😀c");
}

#[cfg(unix)]
#[test]
fn a_review_id_refuses_changed_file_mode() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::set_permissions(root.join("a"), fs::Permissions::from_mode(0o644)).unwrap();
    let edits = json!([{"path":"a", "old_text":"first", "new_text":"one"}]);
    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let output = recode_tools::prepare(&preview, &root).unwrap().run(&root);
    let review_id = output.data["review_id"].as_str().unwrap();
    fs::set_permissions(root.join("a"), fs::Permissions::from_mode(0o600)).unwrap();
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":edits, "review_id":review_id}),
    };
    let output = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(output.is_error);
    assert_eq!(output.data["error"], "patch_review_changed");
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(
        fs::metadata(root.join("a")).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn truncated_preview_still_binds_the_complete_requested_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let old = "a".repeat(30_000);
    let new = "b".repeat(30_000);
    fs::write(root.join("a"), &old).unwrap();
    let edits = json!([{"path":"a", "old_text":old, "new_text":new}]);
    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":edits.clone()}),
    };
    let output = recode_tools::prepare(&preview, &root).unwrap().run(&root);
    assert!(!output.is_error, "{}", output.text());
    assert_eq!(output.data["diff_truncated"], true);
    let review_id = output.data["review_id"].as_str().unwrap();
    let mut changed = edits;
    changed[0]["new_text"] = json!("b".repeat(29_999) + "c");
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "edits":changed, "review_id":review_id}),
    };
    let output = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(output.is_error);
    assert_eq!(output.data["error"], "patch_review_changed");
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        "a".repeat(30_000)
    );
}

#[test]
fn a_credential_like_project_path_cannot_be_hashed_into_a_review_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(format!("sk-{}", "x".repeat(32)));
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    let preview = ToolCall {
        id: "preview".into(),
        name: "patch".into(),
        input: json!({"dry_run":true, "edits":[{"path":"a", "old_text":"first", "new_text":"one"}]}),
    };
    let output = recode_tools::prepare(&preview, &root).unwrap().run(&root);
    assert!(output.is_error);
    assert!(output.data.get("review_id").is_none());
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
}

#[test]
fn a_later_mismatch_or_overlapping_match_leaves_every_file_unchanged() {
    for (second, old) in [("different", "missing"), ("aaaa", "aa"), ("😀😀😀", "😀😀")] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), second).unwrap();
        let output = run(
            &root,
            json!([
                {"path":"a", "old_text":"first", "new_text":"changed"},
                {"path":"b", "old_text":old, "new_text":"changed"}
            ]),
        );
        assert!(output.is_error);
        assert_eq!(output.data["outcome_unknown"], false);
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), second);
    }
}

#[test]
fn duplicate_normalized_paths_coalesce_updates_and_reject_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first and second").unwrap();
    let coalesced = run(
        &root,
        json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"./a", "old_text":"second", "new_text":"two"}
        ]),
    );
    assert!(!coalesced.is_error, "{}", coalesced.text());
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one and two");

    fs::write(root.join("a"), "before").unwrap();
    let cases = [
        json!([
            {"path":"a", "old_text":"before", "new_text":"first"},
            {"path":"./a", "op":"delete"}
        ]),
        json!([{"path":"../a", "old_text":"before", "new_text":"after"}]),
        json!([{"path":"a", "old_text":"before", "new_text":"after\0"}]),
        json!([{"path":"a", "old_text":"before", "new_text":"before"}]),
    ];
    for edits in cases {
        assert!(recode_tools::prepare(&call(edits), &root).is_err());
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "before");
    }
}

#[test]
fn missing_or_oversized_later_files_leave_earlier_files_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    let edits = || {
        json!([
            {"path":"a", "old_text":"first", "new_text":"changed"},
            {"path":"b", "old_text":"before", "new_text":"after"}
        ])
    };
    let missing = run(&root, edits());
    assert!(missing.is_error);
    assert_eq!(missing.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert!(!root.join("b").exists());

    fs::write(
        root.join("b"),
        "b".repeat(recode_tools::PATCH_MAX_FILE_BYTES + 1),
    )
    .unwrap();
    let oversized = run(&root, edits());
    assert!(oversized.is_error);
    assert_eq!(oversized.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(
        fs::metadata(root.join("b")).unwrap().len(),
        (recode_tools::PATCH_MAX_FILE_BYTES + 1) as u64
    );
}

#[test]
fn more_than_eight_targets_are_refused_before_preparation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let edits: Vec<_> = (0..9)
        .map(|index| {
            json!({
                "path":format!("file{index}"), "old_text":"before", "new_text":"after"
            })
        })
        .collect();
    assert!(recode_tools::prepare(&call(json!(edits)), &root).is_err());
}

#[cfg(unix)]
#[test]
fn successful_patch_preserves_file_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "before").unwrap();
    fs::set_permissions(root.join("a"), fs::Permissions::from_mode(0o640)).unwrap();
    let output = run(
        &root,
        json!([{"path":"a", "old_text":"before", "new_text":"after"}]),
    );
    assert!(!output.is_error, "{}", output.text());
    assert_eq!(
        fs::metadata(root.join("a")).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[cfg(unix)]
#[test]
fn special_permission_bits_are_refused_without_changing_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::write(root.join("b"), "second").unwrap();
    fs::set_permissions(root.join("b"), fs::Permissions::from_mode(0o4755)).unwrap();
    let output = run(
        &root,
        json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"b", "old_text":"second", "new_text":"two"}
        ]),
    );
    assert!(output.is_error);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "second");
    assert_eq!(
        fs::metadata(root.join("b")).unwrap().permissions().mode() & 0o7777,
        0o4755
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn visible_extended_attributes_on_a_later_target_are_not_silently_lost() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::write(root.join("b"), "second").unwrap();
    #[cfg(target_os = "macos")]
    let outcome = std::process::Command::new("/usr/bin/xattr")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-w", "user.recode_test", "value"])
        .arg(root.join("b"))
        .output();
    #[cfg(target_os = "linux")]
    let outcome = std::process::Command::new("/usr/bin/python3")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("PYTHONNOUSERSITE", "1")
        .arg("-c")
        .arg("import os, sys; os.setxattr(sys.argv[1], 'user.recode_test', b'value')")
        .arg(root.join("b"))
        .output();
    if !outcome.as_ref().is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: extended attributes tool unavailable on this filesystem");
        return;
    }
    let output = run(
        &root,
        json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"b", "old_text":"second", "new_text":"two"}
        ]),
    );
    assert!(output.is_error);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "second");
}

#[cfg(target_os = "macos")]
#[test]
fn extended_acls_on_a_later_target_are_not_silently_lost() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    fs::write(root.join("b"), "second").unwrap();
    let outcome = std::process::Command::new("/bin/chmod")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["+a", "everyone deny write"])
        .arg(root.join("b"))
        .output();
    if !outcome.as_ref().is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: chmod +a ACLs unavailable on this filesystem");
        return;
    }
    let output = run(
        &root,
        json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"b", "old_text":"second", "new_text":"two"}
        ]),
    );
    assert!(output.is_error);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "second");
}

#[cfg(unix)]
#[test]
fn case_insensitive_path_aliases_are_not_treated_as_separate_targets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("Example.txt"), "before").unwrap();
    if !root.join("example.txt").exists() {
        return; // This filesystem is case-sensitive; run this check on a case-insensitive one.
    }
    let output = run(
        &root,
        json!([
            {"path":"Example.txt", "old_text":"before", "new_text":"first"},
            {"path":"example.txt", "old_text":"before", "new_text":"second"}
        ]),
    );
    assert!(output.is_error);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(
        fs::read_to_string(root.join("Example.txt")).unwrap(),
        "before"
    );
}

#[test]
fn credential_like_source_can_be_edited_around_but_new_credentials_stop_all_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "first").unwrap();
    let credential = format!("sk-{}", "x".repeat(32));
    fs::write(root.join("b"), format!("before {credential}")).unwrap();
    let edits = json!([
        {"path":"a", "old_text":"first", "new_text":"changed"},
        {"path":"b", "old_text":"before", "new_text":"after"}
    ]);
    // The token stays exactly as it was, so the edit beside it applies and is never shown.
    let output = run(&root, edits);
    assert!(!output.is_error, "{}", output.text());
    assert!(!output.text().contains(&credential));
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "changed");
    assert_eq!(
        fs::read_to_string(root.join("b")).unwrap(),
        format!("after {credential}")
    );
    fs::write(root.join("a"), "first").unwrap();

    fs::write(root.join("b"), "sk-PLACEHOLDER").unwrap();
    let output = run(
        &root,
        json!([
            {"path":"a", "old_text":"first", "new_text":"changed"},
            {"path":"b", "old_text":"PLACEHOLDER", "new_text":"x".repeat(32)}
        ]),
    );
    assert!(output.is_error);
    assert!(!output.text().contains(&credential));
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(
        fs::read_to_string(root.join("b")).unwrap(),
        "sk-PLACEHOLDER"
    );
}

#[test]
fn cancellation_before_writing_is_a_known_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a"), "before").unwrap();
    let prepared = recode_tools::prepare(
        &call(json!([
            {"path":"a", "old_text":"before", "new_text":"after"}
        ])),
        &root,
    )
    .unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let options = ExecutionOptions {
        cancel: Some(cancel),
        ..ExecutionOptions::default()
    };
    let output = prepared.run_with(&root, &options);
    assert!(output.is_error);
    assert_eq!(output.data["cancelled"], true);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "before");
}

#[cfg(unix)]
#[test]
fn links_in_a_later_target_do_not_allow_earlier_writes() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let outside = dir.path().join("outside");
    fs::write(&outside, "outside").unwrap();
    fs::write(root.join("a"), "first").unwrap();
    symlink(&outside, root.join("link")).unwrap();
    fs::hard_link(&outside, root.join("hard")).unwrap();
    let edits = |path| {
        json!([
            {"path":"a", "old_text":"first", "new_text":"changed"},
            {"path":path, "old_text":"outside", "new_text":"changed"}
        ])
    };
    assert!(recode_tools::prepare(&call(edits("link")), &root).is_err());
    let output = run(&root, edits("hard"));
    assert!(output.is_error);
    assert_eq!(output.data["outcome_unknown"], false);
    assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "first");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside");
}

#[test]
fn large_diff_is_marked_as_truncated_after_a_successful_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let old = "a".repeat(30_000);
    let new = "b".repeat(30_000);
    fs::write(root.join("a"), &old).unwrap();
    let output = run(&root, json!([{"path":"a", "old_text":old, "new_text":new}]));
    assert!(!output.is_error, "{}", output.text());
    assert_eq!(output.data["diff_truncated"], true);
    assert!(output.text().contains("diff truncated"));
    assert_eq!(
        fs::read_to_string(root.join("a")).unwrap(),
        "b".repeat(30_000)
    );
}

#[test]
fn create_with_credential_and_combo_rollback_leave_disk_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("clean.txt"), "before\n").unwrap();
    fs::write(root.join("gone.txt"), "remove\n").unwrap();

    // Reject create with credential before mutating clean.txt.
    let secret = format!("TOKEN=ghp_{}", "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6q7r8");
    let bad_prepare = recode_tools::prepare(
        &call(json!([
            {"path": "clean.txt", "old_text": "before", "new_text": "after"},
            {"path": "leaked.txt", "op": "create", "content": secret}
        ])),
        &root,
    );
    assert!(bad_prepare.is_err());
    assert_eq!(
        fs::read_to_string(root.join("clean.txt")).unwrap(),
        "before\n"
    );
    assert!(!root.join("leaked.txt").exists());

    // Combo create + update + delete preview -> apply emits Display::Diff and binds review_id.
    let combo_edits = json!([
        {"path": "created/new.txt", "op": "create", "content": "new line\n"},
        {"path": "clean.txt", "old_text": "before", "new_text": "after"},
        {"path": "gone.txt", "op": "delete"}
    ]);
    let preview = recode_tools::prepare(
        &ToolCall {
            id: "prev".into(),
            name: "patch".into(),
            input: json!({"dry_run": true, "edits": combo_edits}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!preview.is_error, "{}", preview.text());
    let review_id = preview.data["review_id"].as_str().unwrap().to_owned();

    let applied = recode_tools::prepare(
        &ToolCall {
            id: "apply".into(),
            name: "patch".into(),
            input: json!({"dry_run": false, "edits": combo_edits, "review_id": review_id}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!applied.is_error, "{}", applied.text());
    assert!(matches!(
        applied.display,
        Some(Display::Diff { added, removed, .. }) if added > 0 && removed > 0
    ));
    assert_eq!(
        fs::read_to_string(root.join("created/new.txt")).unwrap(),
        "new line\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("clean.txt")).unwrap(),
        "after\n"
    );
    assert!(!root.join("gone.txt").exists());
}

#[test]
fn patch_handles_files_above_256_kib_up_to_8_mib() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let prefix = "line of content for large bundle\n".repeat(16_000);
    assert!(prefix.len() > 512 * 1024);
    fs::write(
        root.join("bundle.js"),
        format!("{prefix}function target() {{ return 1; }}\n"),
    )
    .unwrap();
    let result = run(
        &root,
        json!([{"path":"bundle.js", "old_text":"return 1;", "new_text":"return 2;"}]),
    );
    assert!(!result.is_error, "{}", result.text());
    assert!(
        fs::read_to_string(root.join("bundle.js"))
            .unwrap()
            .ends_with("function target() { return 2; }\n")
    );
}

#[test]
fn external_file_change_invalidates_review_id_and_returns_current_region() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut lines: Vec<String> = (1..=40).map(|i| format!("line_{i} = {i}")).collect();
    let file = root.join("module.py");
    fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();

    let edits =
        json!([{"path":"module.py", "old_text":"line_35 = 35", "new_text":"line_35 = 350"}]);
    let prev = recode_tools::prepare(&preview_call(edits.clone()), &root)
        .unwrap()
        .run(&root);
    assert!(!prev.is_error, "{}", prev.text());
    let review_id = prev.data["review_id"].as_str().unwrap().to_owned();

    // Any external file modification between dry_run and apply invalidates the batch review_id.
    lines.insert(0, "# inserted unrelated header line".into());
    fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();

    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":review_id, "edits":edits.clone()}),
    };
    let err = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(err.is_error);
    assert_eq!(err.data["error"], "patch_review_changed");
    assert!(err.text().contains("line_35 = 35"), "{}", err.text());

    // Fresh preview -> apply without resending edits succeeds and preserves the external change.
    let prev2 = recode_tools::prepare(&preview_call(edits), &root)
        .unwrap()
        .run(&root);
    assert!(!prev2.is_error, "{}", prev2.text());
    let review_id2 = prev2.data["review_id"].as_str().unwrap().to_owned();
    let apply2 = ToolCall {
        id: "apply2".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":review_id2}),
    };
    let ok = recode_tools::prepare(&apply2, &root).unwrap().run(&root);
    assert!(!ok.is_error, "{}", ok.text());
    let content = fs::read_to_string(&file).unwrap();
    assert!(content.contains("# inserted unrelated header line"));
    assert!(content.contains("line_35 = 350"));
}

#[test]
fn target_region_conflict_fails_and_returns_current_region_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("module.py");
    fs::write(&file, "a = 1\nb = 2\nc = 3\n").unwrap();

    let edits = json!([{"path":"module.py", "old_text":"b = 2", "new_text":"b = 20"}]);
    let prev = recode_tools::prepare(&preview_call(edits.clone()), &root)
        .unwrap()
        .run(&root);
    let review_id = prev.data["review_id"].as_str().unwrap().to_owned();

    fs::write(&file, "a = 100\nb = 2\nc = 3\n").unwrap();
    let apply = ToolCall {
        id: "apply".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":review_id, "edits":edits}),
    };
    let err = recode_tools::prepare(&apply, &root).unwrap().run(&root);
    assert!(err.is_error);
    assert_eq!(err.data["error"], "patch_review_changed");
    assert!(err.text().contains("a = 100"), "{}", err.text());
}

#[test]
fn failed_match_and_ambiguous_match_return_current_text_and_lines() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("code.py");
    fs::write(
        &file,
        "def one():\n    return 1\n\ndef two():\n    return 1\n",
    )
    .unwrap();

    let amb = recode_tools::prepare(
        &preview_call(json!([{"path":"code.py", "old_text":"return 1", "new_text":"return 2"}])),
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(amb.is_error);
    assert!(amb.text().contains("line 2"), "{}", amb.text());
    assert!(amb.text().contains("line 5"), "{}", amb.text());

    let miss = recode_tools::prepare(
        &preview_call(json!([{"path":"code.py", "old_text":"def one():\n    return 99", "new_text":"def one():\n    return 2"}])),
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(miss.is_error);
    assert!(miss.text().contains("return 1"), "{}", miss.text());
}

#[test]
fn auto_verify_reports_python_ok_and_syntax_diagnostics_after_patch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("mod.py");
    fs::write(&file, "def ok():\n    return 1\n").unwrap();

    let good = json!([{"path":"mod.py", "old_text":"return 1", "new_text":"return 2"}]);
    let prev = recode_tools::prepare(&preview_call(good.clone()), &root)
        .unwrap()
        .run(&root);
    let rid = prev.data["review_id"].as_str().unwrap().to_owned();
    let applied = recode_tools::prepare(
        &ToolCall {
            id: "a1".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "review_id":rid, "edits":good}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!applied.is_error, "{}", applied.text());
    assert!(
        applied.text().contains("Auto-verify: ok (python"),
        "with ruff installed the label also names python-ruff: {}",
        applied.text()
    );

    let broken = json!([{"path":"mod.py", "old_text":"return 2", "new_text":"return (2"}]);
    let prev2 = recode_tools::prepare(&preview_call(broken.clone()), &root)
        .unwrap()
        .run(&root);
    let rid2 = prev2.data["review_id"].as_str().unwrap().to_owned();
    let applied2 = recode_tools::prepare(
        &ToolCall {
            id: "a2".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "review_id":rid2, "edits":broken}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!applied2.is_error, "{}", applied2.text());
    assert!(
        applied2.text().contains("Auto-verify diagnostics (python)"),
        "{}",
        applied2.text()
    );
    assert!(
        applied2.text().contains("SyntaxError") || applied2.text().contains("was never closed"),
        "{}",
        applied2.text()
    );
    assert!(
        !root.join("__pycache__").exists(),
        "auto-verify must not leave __pycache__ in the project"
    );
}

#[test]
fn batch_review_applies_without_resending_edits_and_uses_compact_diff() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let lines: Vec<String> = (1..=20).map(|i| format!("row_{i} = {i}")).collect();
    fs::write(root.join("a.txt"), format!("{}\n", lines.join("\n"))).unwrap();
    fs::write(root.join("b.txt"), "hello world\n").unwrap();

    let edits = json!([
        {"path":"a.txt", "old_text":"row_10 = 10", "new_text":"row_10 = 99"},
        {"path":"b.txt", "old_text":"world", "new_text":"recode"},
        {"path":"c.txt", "op":"create", "content":"created\n"}
    ]);
    let prev = recode_tools::prepare(&preview_call(edits), &root)
        .unwrap()
        .run(&root);
    assert!(!prev.is_error, "{}", prev.text());
    // Minimal 1-line context keeps distant lines out of the preview diff.
    assert!(prev.text().contains("row_9 = 9"));
    assert!(prev.text().contains("row_11 = 11"));
    assert!(!prev.text().contains("row_8 = 8"));
    let review_id = prev.data["review_id"].as_str().unwrap().to_owned();

    let apply_call = ToolCall {
        id: "apply-omitted".into(),
        name: "patch".into(),
        input: json!({"dry_run":false, "review_id":review_id}),
    };
    let prepared = recode_tools::prepare(&apply_call, &root).unwrap();
    assert_eq!(
        prepared.facts().writes,
        vec![root.join("a.txt"), root.join("b.txt"), root.join("c.txt")]
    );
    assert_eq!(
        prepared.requires_prior_read_paths(|_| false),
        vec![root.join("a.txt"), root.join("b.txt")]
    );
    let applied = prepared.run(&root);
    assert!(!applied.is_error, "{}", applied.text());
    assert!(
        applied
            .text()
            .starts_with("Applied 3 edit(s) across 3 file(s)")
    );
    assert!(!applied.text().contains("row_9 = 9"));
    assert!(matches!(
        applied.display,
        Some(Display::Diff { ref unified, added, removed, .. })
            if unified.contains("row_10 = 99") && added > 0 && removed > 0
    ));
    assert!(
        fs::read_to_string(root.join("a.txt"))
            .unwrap()
            .contains("row_10 = 99")
    );
    assert_eq!(
        fs::read_to_string(root.join("b.txt")).unwrap(),
        "hello recode\n"
    );
    assert_eq!(fs::read_to_string(root.join("c.txt")).unwrap(), "created\n");
}

#[test]
fn security_replay_tampered_edits_and_invalid_review_ids_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("x.txt"), "alpha\nbeta\n").unwrap();
    fs::write(root.join("y.txt"), "one\ntwo\n").unwrap();

    let edits = json!([
        {"path":"x.txt", "old_text":"alpha", "new_text":"ALPHA"},
        {"path":"y.txt", "old_text":"one", "new_text":"ONE"}
    ]);
    let prev = recode_tools::prepare(&preview_call(edits.clone()), &root)
        .unwrap()
        .run(&root);
    let review_id = prev.data["review_id"].as_str().unwrap().to_owned();

    // 1. Tampered edits with valid review_id must fail without writing.
    let tampered = ToolCall {
        id: "tamper".into(),
        name: "patch".into(),
        input: json!({
            "dry_run": false,
            "review_id": review_id,
            "edits": [{"path":"x.txt", "old_text":"alpha", "new_text":"EVIL"}]
        }),
    };
    let tamper_res = recode_tools::prepare(&tampered, &root).unwrap().run(&root);
    assert!(tamper_res.is_error);
    assert_eq!(tamper_res.data["error"], "patch_review_changed");
    assert_eq!(
        fs::read_to_string(root.join("x.txt")).unwrap(),
        "alpha\nbeta\n"
    );

    // 2. Single-use apply succeeds, then replay (both with and without edits) is rejected.
    let ok = recode_tools::prepare(
        &ToolCall {
            id: "apply".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "review_id":review_id.clone()}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(!ok.is_error, "{}", ok.text());

    for replay_input in [
        json!({"dry_run":false, "review_id":review_id.clone()}),
        json!({"dry_run":false, "review_id":review_id, "edits":edits}),
    ] {
        let replay = recode_tools::prepare(
            &ToolCall {
                id: "replay".into(),
                name: "patch".into(),
                input: replay_input,
            },
            &root,
        )
        .unwrap()
        .run(&root);
        assert!(replay.is_error, "replayed review_id must be rejected");
        assert_eq!(replay.data["error"], "patch_review_changed");
    }

    // 3. Unknown / flipped-bit 64-hex review_id rejected even when omitting edits.
    let fake_id = "f".repeat(64);
    let unknown = recode_tools::prepare(
        &ToolCall {
            id: "unknown".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "review_id":fake_id}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(unknown.is_error);
    assert_eq!(unknown.data["error"], "patch_review_changed");
}

#[test]
fn external_batch_mutation_invalidates_other_files_in_same_review() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("f1.txt"), "keep1\n").unwrap();
    fs::write(root.join("f2.txt"), "keep2\n").unwrap();

    let edits = json!([
        {"path":"f1.txt", "old_text":"keep1", "new_text":"new1"},
        {"path":"f2.txt", "old_text":"keep2", "new_text":"new2"}
    ]);
    let prev = recode_tools::prepare(&preview_call(edits), &root)
        .unwrap()
        .run(&root);
    let review_id = prev.data["review_id"].as_str().unwrap().to_owned();

    // External change to f2.txt invalidates the entire batch.
    fs::write(root.join("f2.txt"), "keep2\nexternal_line\n").unwrap();
    let apply = recode_tools::prepare(
        &ToolCall {
            id: "apply".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "review_id":review_id.clone()}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(apply.is_error);
    assert_eq!(apply.data["error"], "patch_review_changed");
    assert_eq!(fs::read_to_string(root.join("f1.txt")).unwrap(), "keep1\n");

    // Once invalidated, even restoring original contents cannot revive old review_id.
    fs::write(root.join("f2.txt"), "keep2\n").unwrap();
    let retry = recode_tools::prepare(
        &ToolCall {
            id: "retry".into(),
            name: "patch".into(),
            input: json!({"dry_run":false, "review_id":review_id}),
        },
        &root,
    )
    .unwrap()
    .run(&root);
    assert!(retry.is_error);
    assert_eq!(retry.data["error"], "patch_review_changed");
    assert_eq!(fs::read_to_string(root.join("f1.txt")).unwrap(), "keep1\n");
}
