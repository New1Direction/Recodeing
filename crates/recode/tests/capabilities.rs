use serde_json::Value;
use std::process::Command;

#[test]
fn capabilities_are_available_without_home_model_credentials_or_project_writes() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .current_dir(temp.path())
        .env_clear()
        .env("RECODE_HOME", &state)
        .env("RECODE_MODEL", "configured-but-unused")
        .arg("capabilities")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("configured-but-unused"));
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-cli-capabilities@v56");
    assert_eq!(report["dashboard"]["command"], "recode dashboard");
    assert_eq!(report["dashboard"]["loopback_only"], true);
    assert_eq!(report["dashboard"]["single_session"], true);
    assert_eq!(report["dashboard"]["private_link_required"], true);
    assert_eq!(report["dashboard"]["gate"], "workspace");
    assert_eq!(report["dashboard"]["command_sandbox"], "required");
    assert_eq!(report["dashboard"]["event_format"], "recode-dashboard@v2");
    assert_eq!(
        report["dashboard"]["startup_details_before_first_prompt"],
        true
    );
    assert_eq!(report["dashboard"]["provider_verified_at_startup"], false);
    assert_eq!(report["dashboard"]["offline_demo_flag"], "--demo");
    assert_eq!(report["dashboard"]["editor_context_max_input_bytes"], 32768);
    assert_eq!(report["dashboard"]["editor_selection_max_bytes"], 8192);
    assert_eq!(
        report["dashboard"]["editor_selection_automatically_sent"],
        false
    );
    assert_eq!(report["dashboard"]["work_receipt_complete_audit"], false);
    assert_eq!(
        report["dashboard"]["browser_unload_warning_guaranteed"],
        false
    );
    assert_eq!(report["dashboard"]["local_swarm_supported"], false);
    assert_eq!(
        report["model_providers"]["choices"],
        serde_json::json!(["anthropic", "openai", "local", "openrouter"])
    );
    assert_eq!(report["model_providers"]["local_url_loopback_only"], true);
    assert_eq!(
        report["model_providers"]["reported_model_substitution_stops_before_reply"],
        true
    );
    assert_eq!(report["file_edits"]["tool"], "patch");
    assert_eq!(report["file_edits"]["multi_file_tool"], "patch");
    assert_eq!(report["file_edits"]["preview_tool"], "patch");
    assert_eq!(
        report["file_edits"]["direct_preview_command"],
        "recode patch preview"
    );
    assert_eq!(
        report["file_edits"]["direct_preview_format"],
        "recode-patch-preview-cli@v1"
    );
    assert_eq!(
        report["file_edits"]["direct_preview_max_input_bytes"],
        4 * 1024 * 1024
    );
    assert_eq!(report["file_edits"]["direct_preview_changes_files"], false);
    assert_eq!(
        report["file_edits"]["direct_preview_checks_protected_paths"],
        true
    );
    assert_eq!(
        report["file_edits"]["direct_preview_guard_case_insensitive"],
        true
    );
    assert_eq!(report["file_edits"]["preview_pages"], true);
    assert_eq!(
        report["file_edits"]["preview_continuation_requires_review_id"],
        true
    );
    assert_eq!(report["file_edits"]["review_id_binds_redacted_diff"], true);
    assert_eq!(report["file_edits"]["preview_page_default_bytes"], 8192);
    assert_eq!(report["file_edits"]["preview_page_max_bytes"], 24576);
    assert_eq!(
        report["file_edits"]["review_format"],
        "recode-patch-review@v4"
    );
    assert_eq!(report["file_edits"]["review_id_optional"], false);
    assert_eq!(report["file_edits"]["review_id_authenticates"], false);
    assert_eq!(report["file_edits"]["max_files"], 8);
    assert_eq!(report["file_edits"]["max_replacements"], 32);
    assert_eq!(
        report["file_edits"]["one_exact_replacement_per_file"],
        false
    );
    assert_eq!(
        report["file_edits"]["replacements_match_original_and_do_not_overlap"],
        true
    );
    assert_eq!(report["file_edits"]["max_file_bytes"], 8 * 1024 * 1024);
    assert_eq!(report["file_edits"]["max_input_bytes"], 1024 * 1024);
    assert_eq!(
        report["file_edits"]["checks_all_targets_before_writing"],
        true
    );
    assert_eq!(report["file_edits"]["cross_file_atomic"], false);
    assert_eq!(report["file_edits"]["refuses_visible_xattrs_or_acls"], true);
    assert_eq!(
        report["file_edits"]["hidden_attributes_may_be_unobservable"],
        true
    );
    assert_eq!(
        report["file_edits"]["partial_or_unknown_outcome_stops_turn"],
        true
    );
    assert_eq!(report["local_workers"]["cli_flag"], "--worker-batch");
    assert_eq!(report["local_workers"]["agent_flag"], "--local-workers");
    assert_eq!(report["local_workers"]["agent_tool"], "batch_read");
    assert_eq!(report["local_workers"]["agent_opt_in_required"], true);
    assert_eq!(
        report["local_workers"]["batch_formats"],
        serde_json::json!([
            "recode-worker-batch@v1",
            "recode-worker-batch@v2",
            "recode-worker-batch@v3"
        ])
    );
    assert_eq!(
        report["local_workers"]["report_formats"],
        serde_json::json!([
            "recode-worker-report@v1",
            "recode-worker-report@v2",
            "recode-worker-report@v3"
        ])
    );
    assert_eq!(
        report["local_workers"]["fuzzy_query_batch_format"],
        "recode-worker-batch@v3"
    );
    assert_eq!(
        report["local_workers"]["fuzzy_query_capability"],
        "find_files_fuzzy"
    );
    assert_eq!(report["local_workers"]["worker_kind"], "local_snapshot");
    assert_eq!(report["local_workers"]["snapshots_filtered"], true);
    assert_eq!(report["local_workers"]["network_transport"], false);
    assert_eq!(report["local_workers"]["runs_commands"], false);
    assert_eq!(
        report["swarm_handoff"]["require_context_match_flag"],
        "--swarm-require-context-match"
    );
    assert_eq!(
        report["swarm_handoff"]["context_match_required_by_default"],
        false
    );
    assert_eq!(
        report["swarm_handoff"]["context_rechecked_before_apply"],
        true
    );
    assert_eq!(
        report["swarm_handoff"]["unknown_or_empty_context_refused"],
        true
    );
    assert_eq!(
        report["swarm_handoff"]["compare_context_flag"],
        "--swarm-compare-context"
    );
    assert_eq!(
        report["swarm_handoff"]["context_json_flag"],
        "--swarm-context-json"
    );
    assert_eq!(
        report["swarm_handoff"]["context_format"],
        "recode-swarm-context@v3"
    );
    assert_eq!(report["swarm_handoff"]["context_max_files"], 2000);
    assert_eq!(
        report["swarm_handoff"]["context_max_bytes"],
        16 * 1024 * 1024
    );
    assert_eq!(report["swarm_handoff"]["context_deadline_seconds"], 5);
    assert_eq!(
        report["swarm_handoff"]["context_deadline_checked_between_files"],
        true
    );
    assert_eq!(report["swarm_handoff"]["context_authentication"], false);
    assert_eq!(
        report["swarm_handoff"]["context_includes_files_omitted_from_snapshot"],
        false
    );
    assert_eq!(
        report["swarm_handoff"]["plan_id_binds_copied_context_scope"],
        true
    );
    assert_eq!(
        report["swarm_handoff"]["plan_id_binds_copied_context_contents"],
        false
    );
    assert_eq!(
        report["swarm_handoff"]["plan_id_binds_eligible_copied_context_contents_within_limits"],
        true
    );
    assert_eq!(
        report["swarm_handoff"]["context_fingerprint_max_files"],
        2000
    );
    assert_eq!(
        report["swarm_handoff"]["context_fingerprint_max_bytes"],
        16 * 1024 * 1024
    );
    assert_eq!(
        report["swarm_handoff"]["unbound_context_refused_by_strict_policy"],
        true
    );
    assert_eq!(report["swarm_handoff"]["plan_flag"], "--swarm-plan");
    assert_eq!(
        report["swarm_handoff"]["handoff_format"],
        "recode-swarm-handoff@v1"
    );
    assert_eq!(report["swarm_handoff"]["apply_flag"], "--swarm-apply");
    assert_eq!(report["swarm_handoff"]["plan_id_flag"], "--swarm-plan-id");
    assert_eq!(
        report["swarm_handoff"]["require_check_match_flag"],
        "--swarm-require-check-match"
    );
    assert_eq!(
        report["swarm_handoff"]["check_match_required_by_default"],
        false
    );
    assert_eq!(
        report["swarm_handoff"]["requires_passed_host_check_when_selected"],
        true
    );
    assert_eq!(
        report["swarm_handoff"]["comparison_refreshed_before_apply"],
        true
    );
    assert_eq!(report["swarm_handoff"]["unknown_check_match_refused"], true);
    assert_eq!(
        report["swarm_handoff"]["check_evidence_authenticated"],
        false
    );
    assert_eq!(report["swarm_handoff"]["comparison_atomic"], false);
    assert_eq!(report["editable_delegation"]["flag"], "--delegate-edit");
    assert_eq!(report["editable_delegation"]["tool"], "delegate_edit");
    assert_eq!(
        report["editable_delegation"]["format"],
        "recode-edit-proposal@v5"
    );
    assert_eq!(report["editable_delegation"]["max_task_bytes"], 4096);
    assert_eq!(report["editable_delegation"]["max_diff_bytes"], 32 * 1024);
    assert_eq!(report["editable_delegation"]["max_changed_paths"], 64);
    assert_eq!(
        report["editable_delegation"]["shared_helper_attempts_per_turn"],
        3
    );
    assert_eq!(
        report["editable_delegation"]["requires_flag"],
        "--max-requests"
    );
    assert_eq!(
        report["editable_delegation"]["shared_model_and_budget"],
        true
    );
    assert_eq!(
        report["editable_delegation"]["per_helper_request_counts"],
        true
    );
    assert_eq!(
        report["editable_delegation"]["per_helper_reported_token_totals"],
        true
    );
    assert_eq!(
        report["editable_delegation"]["per_helper_actual_cost_known"],
        false
    );
    assert_eq!(
        report["editable_delegation"]["source_comparison"],
        "listed_changed_paths"
    );
    assert_eq!(
        report["editable_delegation"]["source_compare_max_bytes"],
        8 * 1024 * 1024
    );
    assert_eq!(
        report["editable_delegation"]["source_compare_max_seconds"],
        5
    );
    assert_eq!(
        report["editable_delegation"]["source_comparison_authenticated"],
        false
    );
    assert_eq!(
        report["editable_delegation"]["source_mode_comparison"],
        "unix_permission_bits"
    );
    assert_eq!(
        report["editable_delegation"]["source_mode_comparison_available"],
        cfg!(unix)
    );
    assert_eq!(
        report["editable_delegation"]["source_mode_comparison_atomic"],
        false
    );
    assert_eq!(
        report["editable_delegation"]["parallel_flag"],
        "--delegate-edit-parallel"
    );
    assert_eq!(
        report["editable_delegation"]["parallel_tool"],
        "delegate_edits"
    );
    assert_eq!(
        report["editable_delegation"]["parallel_format"],
        "recode-edit-batch@v5"
    );
    assert_eq!(report["editable_delegation"]["parallel_min_helpers"], 2);
    assert_eq!(report["editable_delegation"]["parallel_max_helpers"], 3);
    assert_eq!(
        report["editable_delegation"]["parallel_max_json_bytes"],
        256 * 1024
    );
    assert_eq!(
        report["editable_delegation"]["parallel_shared_baseline"],
        true
    );
    assert_eq!(
        report["editable_delegation"]["parallel_automatic_merge"],
        false
    );
    assert_eq!(
        report["editable_delegation"]["parallel_exact_path_overlap"],
        true
    );
    assert_eq!(
        report["editable_delegation"]["parallel_max_overlap_paths"],
        64
    );
    assert_eq!(
        report["editable_delegation"]["parallel_overlap_content_comparison"],
        true
    );
    assert_eq!(
        report["editable_delegation"]["parallel_overlap_compare_max_bytes"],
        8 * 1024 * 1024
    );
    assert_eq!(
        report["editable_delegation"]["parallel_overlap_compare_max_seconds"],
        5
    );
    assert_eq!(
        report["editable_delegation"]["parallel_overlap_comparison_authenticated"],
        false
    );
    assert_eq!(report["editable_delegation"]["copy_is_os_sandbox"], false);
    assert_eq!(report["editable_delegation"]["can_run_shell"], false);
    assert_eq!(
        report["editable_delegation"]["automatically_applies_changes"],
        false
    );
    assert_eq!(
        report["editable_delegation"]["retains_workspace_on_success"],
        false
    );
    assert_eq!(report["editable_delegation"]["source_authenticated"], false);
    assert_eq!(
        report["editable_delegation"]["swarm_roles_supported"],
        false
    );
    assert_eq!(
        report["fixture_comparison"]["command"],
        "recode evaluate compare"
    );
    assert_eq!(
        report["fixture_comparison"]["prepare_command"],
        "recode evaluate prepare"
    );
    assert_eq!(
        report["fixture_comparison"]["prepare_requires_new_directory"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["prepare_creates_separate_fixture_directories"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["prepare_initial_run_state"],
        "not_run"
    );
    assert_eq!(report["fixture_comparison"]["prepare_runs_agents"], false);
    assert_eq!(report["fixture_comparison"]["prepare_cases"], 1);
    assert_eq!(report["fixture_comparison"]["prepare_repetitions"], 1);
    assert_eq!(
        report["fixture_comparison"]["record_command"],
        "recode evaluate record"
    );
    assert_eq!(
        report["fixture_comparison"]["record_requires_new_output"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["record_source_unchanged"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["record_requires_prepared_layout"],
        true
    );
    assert_eq!(report["fixture_comparison"]["record_filename_only"], true);
    assert_eq!(report["fixture_comparison"]["record_runs_agents"], false);
    assert_eq!(report["fixture_comparison"]["record_updates_metrics"], true);
    assert_eq!(
        report["fixture_comparison"]["record_collects_metrics"],
        false
    );
    assert_eq!(
        report["fixture_comparison"]["record_metric_unknown_value"],
        "unknown"
    );
    assert_eq!(
        report["fixture_comparison"]["record_omitted_metrics_preserved"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["record_metric_flags"],
        serde_json::json!({
            "first": {"elapsed_ms":"--first-elapsed-ms", "input_tokens":"--first-input-tokens",
                "output_tokens":"--first-output-tokens", "cost_micro_usd":"--first-cost-micro-usd"},
            "second": {"elapsed_ms":"--second-elapsed-ms", "input_tokens":"--second-input-tokens",
                "output_tokens":"--second-output-tokens", "cost_micro_usd":"--second-cost-micro-usd"}
        })
    );
    assert_eq!(report["fixture_comparison"]["text_flag"], "--text");
    assert_eq!(
        report["fixture_comparison"]["text_omits_fixture_paths"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["text_exits_nonzero_on_unscored"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["input_format"],
        "recode-fixture-comparison-input@v2"
    );
    assert_eq!(
        report["fixture_comparison"]["report_format"],
        "recode-fixture-comparison@v3"
    );
    assert_eq!(
        report["fixture_comparison"]["fixture_suite"],
        "recode-project-eval@v3"
    );
    assert_eq!(
        report["fixture_comparison"]["max_manifest_bytes"],
        128 * 1024
    );
    assert_eq!(report["fixture_comparison"]["max_report_bytes"], 256 * 1024);
    assert_eq!(report["fixture_comparison"]["arms"], 2);
    assert_eq!(report["fixture_comparison"]["max_cases"], 3);
    assert_eq!(report["fixture_comparison"]["max_repetitions"], 5);
    assert_eq!(report["fixture_comparison"]["calls_model"], false);
    assert_eq!(report["fixture_comparison"]["runs_agents"], false);
    assert_eq!(
        report["fixture_comparison"]["regrades_completed_fixtures"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["rejects_overlapping_resolved_fixture_paths"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["observed_hardlinked_project_files_unscored"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["per_pair_metric_differences"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["metric_differences_require_scored_pair"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["metric_differences_use_self_reported_values"],
        true
    );
    assert_eq!(
        report["fixture_comparison"]["metric_difference_encoding"],
        "unsigned_decimal_string"
    );
    assert_eq!(
        report["fixture_comparison"]["authenticates_run_conditions"],
        false
    );
    assert_eq!(report["fixture_comparison"]["unix_only"], true);
    assert_eq!(report["line_protocol"], "recode-line@v1");
    assert_eq!(report["json_input"]["flag"], "--stream-input");
    assert_eq!(report["json_input"]["max_total_bytes"], 256 * 1024);
    assert_eq!(report["json_input"]["max_messages"], 16);
    assert_eq!(report["json_input"]["requires_eof"], true);
    assert_eq!(report["json_output"]["max_line_bytes"], 1024 * 1024);
    assert_eq!(report["json_output"]["max_queued_lines"], 32);
    assert_eq!(report["json_output"]["live_token_deltas"], false);
    assert_eq!(
        report["json_output"]["content_free_response_progress"],
        true
    );
    assert_eq!(report["json_output"]["per_request_usage_meters"], true);
    assert_eq!(report["json_output"]["context_window_when_known"], true);
    assert_eq!(
        report["json_output"]["context_used_requires_all_input_counts"],
        true
    );
    assert_eq!(report["json_output"]["final_usage_reconciled"], true);
    assert_eq!(report["live_json_input"]["flag"], "--live-input");
    assert_eq!(report["live_json_input"]["cut"], true);
    assert_eq!(report["live_json_input"]["additional_prompts"], true);
    assert_eq!(report["live_json_input"]["max_queued_messages"], 16);
    assert_eq!(report["live_json_input"]["unsend"], true);
    assert_eq!(report["live_json_input"]["shutdown_when_idle"], true);
    assert_eq!(
        report["live_json_input"]["shutdown_after_turn_command"],
        "shutdown_after_turn"
    );
    assert_eq!(
        report["live_json_input"]["shutdown_after_turn_discards_queued"],
        true
    );
    assert_eq!(
        report["live_json_input"]["shutdown_after_turn_cancels_active"],
        false
    );
    assert_eq!(
        report["live_json_input"]["shutdown_after_turn_accepts_answers_and_cut"],
        true
    );
    assert_eq!(report["live_json_input"]["punch_in_while_running"], true);
    assert_eq!(
        report["live_json_input"]["punch_in_after_tool_results"],
        true
    );
    assert_eq!(
        report["live_json_input"]["punch_in_cancels_running_tools"],
        false
    );
    assert_eq!(
        report["live_json_input"]["punch_in_max_messages_per_boundary"],
        16
    );
    assert_eq!(
        report["live_json_input"]["punch_in_max_bytes_per_boundary"],
        256 * 1024
    );
    assert_eq!(report["live_json_input"]["bounce"], false);
    assert_eq!(report["live_json_input"]["answer"], true);
    assert_eq!(report["live_json_input"]["answer_choices_only"], false);
    assert_eq!(report["live_json_input"]["permission_answer"], true);
    assert_eq!(report["live_json_input"]["permission_scope"], "one_call");
    assert_eq!(
        report["live_json_input"]["permission_review_max_bytes"],
        16 * 1024
    );
    assert_eq!(report["live_json_input"]["resume_started_cut_turn"], false);
    assert_eq!(report["delegation"]["parallel_batches"], true);
    assert_eq!(report["delegation"]["scope"], "read_only_helpers");
    assert_eq!(
        report["delegation"]["editable_proposals"],
        "editable_delegation"
    );
    assert_eq!(
        report["delegation"]["project_access"],
        "filtered_read_only_snapshot"
    );
    assert_eq!(report["delegation"]["os_sandbox"], false);
    assert_eq!(report["delegation"]["editable"], false);
    assert_eq!(report["questions"]["tool"], "ask_choice");
    assert_eq!(report["questions"]["interactive_terminal"], true);
    assert_eq!(report["questions"]["min_options"], 2);
    assert_eq!(report["questions"]["max_options"], 5);
    assert_eq!(report["questions"]["unavailable_answer_stops_turn"], true);
    assert_eq!(report["questions"]["live_json_answer"], true);
    assert_eq!(report["questions"]["live_json_permission_answer"], true);
    assert_eq!(report["skills"]["flag"], "--skill");
    assert_eq!(report["skills"]["discovery_command"], "recode skills list");
    assert_eq!(
        report["skills"]["discovery_format"],
        "recode-skill-inventory@v1"
    );
    assert_eq!(report["skills"]["discovery_project_only"], true);
    assert_eq!(
        report["skills"]["inspection_command"],
        "recode skills inspect"
    );
    assert_eq!(
        report["skills"]["inspection_format"],
        "recode-skill-review@v1"
    );
    assert_eq!(report["skills"]["review_id_flag"], "--skill-review-id");
    assert_eq!(report["skills"]["review_id_required"], false);
    assert_eq!(report["skills"]["max_selected"], 8);
    assert_eq!(report["skills"]["max_file_bytes"], 64 * 1024);
    assert_eq!(report["skills"]["max_total_bytes"], 256 * 1024);
    assert_eq!(report["skills"]["unix_only"], true);
    assert_eq!(report["skills"]["project_relative_only"], true);
    assert_eq!(report["skills"]["requires_explicit_selection"], false);
    assert_eq!(report["skills"]["automatic_discovery"], true);
    assert_eq!(report["skills"]["discovery_requires_opt_in"], true);
    assert_eq!(report["skills"]["discovery_flag"], "--discover-skills");
    assert_eq!(report["skills"]["discovery_selects_all_candidates"], true);
    assert_eq!(report["skills"]["reselect_on_resume"], false);
    assert_eq!(report["skills"]["automatic_program_start"], false);
    assert_eq!(report["conversation_handoff"]["flag"], "--context-take");
    assert_eq!(
        report["conversation_handoff"]["format"],
        "recode-take-context@v1"
    );
    assert_eq!(
        report["conversation_handoff"]["scope"],
        "same_canonical_project_path"
    );
    assert_eq!(report["conversation_handoff"]["max_messages"], 64);
    assert_eq!(
        report["conversation_handoff"]["max_stored_bytes"],
        256 * 1024
    );
    assert_eq!(
        report["conversation_handoff"]["max_encoded_bytes"],
        256 * 1024
    );
    assert_eq!(report["conversation_handoff"]["recent_suffix"], true);
    assert_eq!(report["conversation_handoff"]["text_only"], true);
    assert_eq!(
        report["conversation_handoff"]["source_authenticated"],
        false
    );
    assert_eq!(
        report["conversation_handoff"]["save_new_take_required"],
        false
    );
    assert_eq!(report["conversation_handoff"]["supports_resume"], false);
    assert_eq!(report["conversation_handoff"]["supports_swarm"], true);
    assert_eq!(
        report["conversation_handoff"]["swarm_max_task_bytes"],
        16 * 1024
    );
    assert_eq!(report["history_search"]["flag"], "--allow-history-search");
    assert_eq!(report["history_search"]["tool"], "find_takes");
    assert_eq!(report["history_search"]["format"], "recode-take-search@v1");
    assert_eq!(
        report["history_search"]["project_scope"],
        "exact_stored_project_path"
    );
    assert_eq!(report["history_search"]["default_enabled"], false);
    assert_eq!(report["history_search"]["max_query_bytes"], 512);
    assert_eq!(report["history_search"]["max_query_terms"], 64);
    assert_eq!(report["history_search"]["default_results"], 5);
    assert_eq!(report["history_search"]["max_results"], 10);
    assert_eq!(report["history_search"]["max_document_bytes"], 16 * 1024);
    assert_eq!(report["history_search"]["max_preview_bytes"], 2 * 1024);
    assert_eq!(report["history_search"]["hidden_takes_included"], false);
    assert_eq!(
        report["history_search"]["guidance_index_rows_included"],
        false
    );
    assert_eq!(
        report["history_search"]["tool_result_index_rows_included"],
        false
    );
    assert_eq!(report["history_search"]["source_authenticated"], false);
    assert_eq!(report["history_search"]["requires_existing_database"], true);
    assert_eq!(report["history_search"]["save_new_take_required"], false);
    assert_eq!(
        report["history_search"]["gate_receives_database_path"],
        false
    );
    assert_eq!(report["history_search"]["supports_resume"], true);
    assert_eq!(report["history_search"]["supports_swarm"], false);
    assert_eq!(report["history_read"]["flag"], "--allow-history-read");
    assert_eq!(
        report["history_read"]["requires_flag"],
        "--allow-history-search"
    );
    assert_eq!(report["history_read"]["tool"], "playback_take");
    assert_eq!(report["history_read"]["format"], "recode-take-playback@v1");
    assert_eq!(
        report["history_read"]["project_scope"],
        "exact_stored_project_path"
    );
    assert_eq!(report["history_read"]["default_enabled"], false);
    assert_eq!(report["history_read"]["default_messages"], 8);
    assert_eq!(report["history_read"]["max_messages"], 16);
    assert_eq!(report["history_read"]["max_stored_bytes"], 64 * 1024);
    assert_eq!(report["history_read"]["max_output_bytes"], 64 * 1024);
    assert_eq!(report["history_read"]["full_take_id_required"], true);
    assert_eq!(report["history_read"]["pagination"], true);
    assert_eq!(report["history_read"]["hidden_takes_included"], false);
    assert_eq!(report["history_read"]["guidance_records_included"], false);
    assert_eq!(
        report["history_read"]["tool_traffic_blocks_included"],
        false
    );
    assert_eq!(report["history_read"]["source_authenticated"], false);
    assert_eq!(report["history_read"]["save_new_take_required"], false);
    assert_eq!(report["history_read"]["gate_receives_database_path"], false);
    assert_eq!(report["history_read"]["supports_resume"], true);
    assert_eq!(report["history_read"]["supports_swarm"], false);
    assert_eq!(
        report["manual_compaction"]["inspect_command"],
        "recode compact inspect"
    );
    assert_eq!(
        report["manual_compaction"]["apply_command"],
        "recode compact apply"
    );
    assert_eq!(
        report["manual_compaction"]["draft_command"],
        "recode compact draft"
    );
    assert_eq!(
        report["manual_compaction"]["source_command"],
        "recode compact source"
    );
    assert_eq!(
        report["manual_compaction"]["page"]["command"],
        "recode compact page"
    );
    assert_eq!(
        report["manual_compaction"]["review_format"],
        "recode-compaction-review@v1"
    );
    assert_eq!(
        report["manual_compaction"]["result_format"],
        "recode-compaction-result@v1"
    );
    assert_eq!(
        report["manual_compaction"]["draft_format"],
        "recode-compaction-draft@v1"
    );
    assert_eq!(
        report["manual_compaction"]["source_format"],
        "recode-compaction-source@v1"
    );
    assert_eq!(
        report["manual_compaction"]["page"]["format"],
        "recode-compaction-page@v1"
    );
    assert_eq!(
        report["manual_compaction"]["page"]["context_revision_format"],
        "recode-compaction-revision@v1"
    );
    assert_eq!(
        report["manual_compaction"]["page"]["context_revision_id_flag"],
        "--context-revision-id"
    );
    assert_eq!(report["manual_compaction"]["page"]["default_messages"], 16);
    assert_eq!(report["manual_compaction"]["page"]["max_messages"], 32);
    assert_eq!(
        report["manual_compaction"]["page"]["max_stored_bytes"],
        256 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["page"]["max_encoded_bytes"],
        512 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["page"]["max_report_bytes"],
        1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["page"]["max_cursor_bytes"],
        1024
    );
    assert_eq!(
        report["manual_compaction"]["page"]["source_is_serialized_text"],
        true
    );
    assert_eq!(report["manual_compaction"]["page"]["calls_model"], false);
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["command"],
        "recode compact draft-paged"
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["format"],
        "recode-compaction-paged-draft@v1"
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["plan_command"],
        "recode compact plan-paged"
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["plan_format"],
        "recode-compaction-paged-plan@v1"
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["plan_id_flag"],
        "--plan-id"
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["plan_id_required"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["plan_calls_model"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_plan_identity_bytes"],
        10 * 1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_plan_report_bytes"],
        256 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["plan_binds_provider_or_model"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["plan_authenticates_source"],
        false
    );
    assert_eq!(report["manual_compaction"]["paged_draft"]["max_pages"], 32);
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["default_page_size"],
        32
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_page_size"],
        32
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_page_stored_bytes"],
        256 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_total_prompt_bytes"],
        8 * 1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_page_prompt_bytes"],
        512 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_chunk_summary_encoded_bytes"],
        8 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_merge_prompt_bytes"],
        1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["chunk_max_requested_output_tokens"],
        1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["merge_max_requested_output_tokens"],
        4096
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_requests_required"],
        true
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["min_requests"],
        2
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_requests"],
        33
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["context_revision_id_flag"],
        "--context-revision-id"
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["context_revision_id_required"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["provider_reported_model_change_accepted"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["max_report_bytes"],
        2 * 1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["modifies_history"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["paged_draft"]["request_journaled"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["source_review_id_flag"],
        "--source-review-id"
    );
    assert_eq!(
        report["manual_compaction"]["source_review_id_required"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["source_review_calls_model"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["max_source_review_bytes"],
        2 * 1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["max_source_report_bytes"],
        4 * 1024 * 1024
    );
    assert_eq!(report["manual_compaction"]["review_id_required"], true);
    assert_eq!(
        report["manual_compaction"]["summary_project_relative"],
        true
    );
    assert_eq!(report["manual_compaction"]["max_summary_bytes"], 64 * 1024);
    assert_eq!(report["manual_compaction"]["max_guidance_messages"], 8);
    assert_eq!(
        report["manual_compaction"]["max_guidance_bytes"],
        256 * 1024
    );
    assert_eq!(report["manual_compaction"]["max_review_bytes"], 512 * 1024);
    assert_eq!(report["manual_compaction"]["unix_only"], true);
    assert_eq!(
        report["manual_compaction"]["inspect_apply_model_called"],
        false
    );
    assert_eq!(report["manual_compaction"]["draft_model_called"], true);
    assert_eq!(report["manual_compaction"]["draft_modifies_history"], false);
    assert_eq!(
        report["manual_compaction"]["draft_max_source_messages"],
        512
    );
    assert_eq!(
        report["manual_compaction"]["draft_max_source_stored_bytes"],
        2 * 1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["draft_max_prompt_bytes"],
        1024 * 1024
    );
    assert_eq!(
        report["manual_compaction"]["draft_max_requested_output_tokens"],
        4096
    );
    assert_eq!(
        report["manual_compaction"]["draft_includes_tool_text"],
        true
    );
    assert_eq!(
        report["manual_compaction"]["draft_includes_guidance_records"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["draft_includes_reasoning_or_attachment_blocks"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["draft_request_journaled"],
        false
    );
    assert_eq!(report["manual_compaction"]["automatic"], false);
    assert_eq!(
        report["manual_compaction"]["source_history_authenticated"],
        false
    );
    assert_eq!(
        report["manual_compaction"]["original_history_preserved"],
        true
    );
    assert_eq!(report["mcp"]["inventory_command"], "recode mcp list");
    assert_eq!(report["mcp"]["inspection_command"], "recode mcp inspect");
    assert_eq!(report["mcp"]["approval_command"], "recode mcp approve");
    assert_eq!(report["mcp"]["revocation_command"], "recode mcp revoke");
    assert_eq!(report["mcp"]["approval_requires_review_id"], true);
    assert_eq!(report["mcp"]["approval_writes_local_file"], true);
    assert_eq!(report["mcp"]["revocation_writes_local_file"], true);
    assert_eq!(report["mcp"]["revocation_stops_running_servers"], false);
    assert_eq!(report["mcp"]["inventory_preflight_only"], true);
    assert_eq!(report["mcp"]["inspection_preflight_only"], true);
    assert_eq!(report["mcp"]["max_servers"], 256);
    assert_eq!(report["mcp"]["max_name_bytes"], 256);
    assert_eq!(report["mcp"]["max_inspection_bytes"], 256 * 1024);
    assert_eq!(report["mcp"]["servers_started"], false);
    assert_eq!(report["mcp"]["real_server_environment_checked"], false);
    assert_eq!(report["mcp"]["agent_integration"], true);
    assert_eq!(report["mcp"]["personal_server_flag"], "--mcp-server");
    assert_eq!(report["mcp"]["personal_list_flag"], "--personal");
    assert_eq!(report["mcp"]["personal_inspection_flag"], "--personal");
    assert_eq!(report["mcp"]["personal_review_id_flag"], "--mcp-review-id");
    assert_eq!(report["mcp"]["personal_review_ids_required"], false);
    assert_eq!(
        report["mcp"]["project_trust_inspection_command"],
        "recode mcp project-trust inspect"
    );
    assert_eq!(
        report["mcp"]["project_trust_grant_command"],
        "recode mcp project-trust grant"
    );
    assert_eq!(
        report["mcp"]["project_trust_revocation_command"],
        "recode mcp project-trust revoke"
    );
    assert_eq!(report["mcp"]["project_trust_scope"], "project_mcp_settings");
    assert_eq!(
        report["mcp"]["project_file_trust_grant_flag"],
        "--file-review-id"
    );
    assert_eq!(report["mcp"]["project_trust_unix_only"], true);
    assert_eq!(report["mcp"]["max_selected_servers"], 8);
    assert_eq!(report["mcp"]["project_servers_supported"], true);
    assert_eq!(report["mcp"]["project_server_flag"], "--project-mcp-server");
    assert_eq!(report["mcp"]["project_trust_required"], true);
    assert_eq!(report["mcp"]["project_server_approval_required"], true);
    assert_eq!(report["mcp"]["project_root_required"], true);
    assert_eq!(report["mcp"]["mix_personal_and_project_supported"], false);
    assert_eq!(report["mcp"]["deferred_tools_supported"], false);
    assert_eq!(report["mcp"]["server_questions_supported"], false);
    assert_eq!(report["mcp"]["oauth_login_command_supported"], false);
    assert_eq!(report["mcp"]["swarm_tools_supported"], false);
    assert_eq!(report["mcp"]["booth_required_compatible"], false);
    assert_eq!(report["mcp"]["server_processes_sandboxed"], false);
    assert!(!state.exists());
    assert_eq!(temp.path().read_dir().unwrap().count(), 0);
}

/// A write the booth refuses comes back with the folders the command may write to, so the next
/// attempt puts its files there instead of guessing. Runs the real booth, with this build of
/// `recode` as its launcher.
#[test]
fn a_write_the_booth_refuses_names_the_folders_the_command_may_write() {
    use recode_core::ToolCall;
    use recode_tools::{Booth, ExecutionOptions};

    if !recode_ffi::probe_jail().is_ok_and(|caps| caps.fs_confine) {
        eprintln!("skipped: this host cannot confine file writes");
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    // Neither the project nor a temp folder, so the booth refuses it.
    let outside = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("booth-refused-write");
    let _ = std::fs::remove_file(&outside);
    let options = ExecutionOptions {
        booth: Booth::Required,
        launcher: Some(env!("CARGO_BIN_EXE_recode").into()),
        protected_paths: Vec::new(),
        read_allowed: None,
        vm: None,
        cancel: None,
        fast_build_tools: false,
        skip_shell_change_report: true,
        booth_unavailable_hint: None,
        ..ExecutionOptions::default()
    };
    let run = |command: String| {
        let call = ToolCall {
            id: "1".into(),
            name: "execute_command".into(),
            input: serde_json::json!({ "command": command }),
        };
        recode_tools::prepare(&call, &root)
            .unwrap()
            .run_with(&root, &options)
            .text()
            .to_string()
    };

    let text = run(format!("touch '{}'; touch inside", outside.display()));
    assert!(!outside.exists(), "the booth refused the write");
    assert!(
        root.join("inside").exists(),
        "writes in the project still work"
    );
    let temp = std::env::temp_dir();
    assert!(
        text.contains(&format!("write only under {}", root.display())),
        "{text}"
    );
    assert!(
        text.contains(&temp.join("cargo-target").display().to_string()),
        "{text}"
    );

    let quiet = run("touch inside-again".into());
    assert!(!quiet.contains("--- booth ---"), "{quiet}");
}
