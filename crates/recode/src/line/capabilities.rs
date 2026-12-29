//! What `recode capabilities` says about this build.

use super::output::MAX_QUEUED_BYTES;
use super::{MAX_INPUT_BYTES, MAX_INPUT_PROMPTS, MAX_LINE_BYTES};
use anyhow::Result;
use recode_agent::MAX_APPROVAL_REVIEW_BYTES;
use serde_json::{Value, json};

/// Describe built-in capabilities without reading a project or contacting a provider.
pub(crate) fn print_capabilities() -> Result<()> {
    use std::io::Write;

    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &capabilities())?;
    writeln!(stdout)?;
    Ok(stdout.flush()?)
}

fn capabilities() -> Value {
    json!({
        "format": "recode-cli-capabilities@v59",
        "version": env!("CARGO_PKG_VERSION"),
        "line_protocol": recode_line::PROTOCOL,
        "build": crate::optional::build_report(),
        "dashboard": crate::dashboard::capabilities(),
        "model_providers": model_providers(),
        "file_edits": file_edits(),
        "swarm_handoff": swarm_handoff(),
        "json_input": json_input(),
        "json_output": json_output(),
        "live_json_input": live_json_input(),
        "delegation": delegation(),
        "local_workers": local_workers(),
        "questions": questions(),
        "skills": skills(),
        "conversation_handoff": conversation_handoff(),
        "history_search": history_search(),
        "history_read": history_read(),
        "manual_compaction": manual_compaction(),
        "fixture_comparison": fixture_comparison(),
        "editable_delegation": editable_delegation(),
        "mcp": mcp(),
        "project_settings": project_settings(),
        "recovery": crate::undo_cli::capabilities()
    })
}

fn model_providers() -> Value {
    json!({
        "choices": crate::flags::ProviderArg::names(),
        "chat_replies_buffered": true,
        "local_url_env": "RECODE_LOCAL_CHAT_URL",
        "local_url_loopback_only": true,
        "local_requires_key": false,
        "openrouter_key_env": "OPENROUTER_API_KEY",
        "local_and_openrouter_require_model": true,
        "reported_model_substitution_stops_before_reply": true,
        "unreported_routing_changes_are_detectable": false
    })
}

fn file_edits() -> Value {
    let mut said = json!({
        "tool": "patch",
        "multi_file_tool": "patch",
        "preview_tool": "patch",
        "direct_preview_command": "recode patch preview",
        "direct_preview_format": crate::patch_review::FORMAT,
        "direct_preview_max_input_bytes": crate::patch_review::MAX_INPUT_BYTES,
        "direct_preview_requires_model": false,
        "direct_preview_changes_files": false,
        "direct_preview_checks_protected_paths": true,
        "direct_preview_guard_case_insensitive": true,
        "direct_preview_rejects_duplicate_json_keys": true,
        "direct_preview_preflight_error_may_have_no_json": true,
        "review_format": recode_tools::PATCH_REVIEW_FORMAT,
        "review_id_optional": false,
        "review_id_authenticates": false,
        "review_id_binds_project_inputs_contents_and_file_metadata": true,
        "review_id_binds_redacted_diff": true,
        "preview_pages": true,
        "preview_continuation_requires_review_id": true,
        "preview_page_default_bytes": recode_tools::PATCH_PREVIEW_DEFAULT_BYTES,
        "preview_page_min_bytes": recode_tools::PATCH_PREVIEW_MIN_BYTES,
        "preview_page_max_bytes": recode_tools::PATCH_MAX_DIFF_BYTES
    });
    if let (Some(all), Value::Object(limits)) = (said.as_object_mut(), file_edit_limits()) {
        all.extend(limits);
    }
    said
}

/// The second half of [`file_edits`]: `json!` cannot take all of it at once.
fn file_edit_limits() -> Value {
    json!({
        "max_files": recode_tools::PATCH_MAX_EDITS,
        "max_replacements": recode_tools::PATCH_MAX_REPLACEMENTS,
        "max_file_bytes": recode_tools::PATCH_MAX_FILE_BYTES,
        "max_input_bytes": recode_tools::PATCH_MAX_INPUT_BYTES,
        "max_diff_body_bytes": recode_tools::PATCH_MAX_DIFF_BYTES,
        "existing_files_only": false,
        "one_exact_replacement_per_file": false,
        "replacements_match_original_and_do_not_overlap": true,
        "checks_all_targets_before_writing": true,
        "cross_file_atomic": false,
        "partial_or_unknown_outcome_stops_turn": true,
        "follows_symlinks": false,
        "rejects_hard_links": true,
        "checks_file_identity_for_aliases": cfg!(unix),
        "refuses_visible_xattrs_or_acls": true,
        "refuses_special_permission_bits": cfg!(unix),
        "checks_ownership_and_mode_before_replace": cfg!(unix),
        "hidden_attributes_may_be_unobservable": true,
        "refuses_recognized_credentials": true,
        "concurrent_writers_safe": false
    })
}

fn swarm_handoff() -> Value {
    json!({
        "plan_flag": "--swarm-plan",
        "handoff_format": recode_agent::swarm::handoff::HANDOFF_FORMAT,
        "apply_flag": "--swarm-apply",
        "plan_id_flag": "--swarm-plan-id",
        "require_check_match_flag": "--swarm-require-check-match",
        "check_match_required_by_default": false,
        "requires_passed_host_check_when_selected": true,
        "comparison_refreshed_before_apply": true,
        "unknown_check_match_refused": true,
        "check_evidence_authenticated": false,
        "comparison_atomic": false,
        "compare_context_flag": "--swarm-compare-context",
        "context_json_flag": "--swarm-context-json",
        "context_format": recode_agent::swarm::handoff::CONTEXT_FORMAT,
        "context_max_files": recode_agent::swarm::handoff::CONTEXT_MAX_FILES,
        "context_max_bytes": recode_agent::swarm::handoff::CONTEXT_MAX_BYTES,
        "context_deadline_seconds": recode_agent::swarm::handoff::CONTEXT_MAX_SECONDS,
        "context_deadline_checked_between_files": true,
        "context_authentication": false,
        "context_includes_files_omitted_from_snapshot": false,
        "plan_id_binds_copied_context_scope": true,
        "plan_id_binds_copied_context_contents": false,
        "plan_id_binds_eligible_copied_context_contents_within_limits": true,
        "context_fingerprint_max_files": recode_agent::swarm::handoff::CONTEXT_MAX_FILES,
        "context_fingerprint_max_bytes": recode_agent::swarm::handoff::CONTEXT_MAX_BYTES,
        "unbound_context_refused_by_strict_policy": true,
        "require_context_match_flag": "--swarm-require-context-match",
        "context_match_required_by_default": false,
        "context_rechecked_before_apply": true,
        "unknown_or_empty_context_refused": true
    })
}

fn json_input() -> Value {
    json!({
        "flag": "--stream-input",
        "max_total_bytes": MAX_INPUT_BYTES,
        "max_messages": MAX_INPUT_PROMPTS,
        "text_only": true,
        "max_text_blocks_per_message": 1,
        "multiple_message_delivery": "line_up",
        "requires_eof": true,
        "interactive_controls": false,
        "duplicate_keys": "rejected"
    })
}

fn json_output() -> Value {
    json!({
        "flag": "--stream-json",
        "max_line_bytes": MAX_LINE_BYTES,
        "max_queued_bytes": MAX_QUEUED_BYTES,
        "saved_takes": true,
        "resumed_takes": true,
        "live_token_deltas": false,
        "content_free_response_progress": true,
        "per_request_usage_meters": true,
        "context_window_when_known": true,
        "context_used_requires_all_input_counts": true,
        "final_usage_reconciled": true,
        "result_may_be_missing_on_output_failure": true,
        "resumed_lifetime_usage": "unknown",
        "cost": "from_known_prices_or_null",
        "resumed_cost": "whole_take",
        "actual_cost": "unknown"
    })
}

fn live_json_input() -> Value {
    json!({
        "flag": "--live-input",
        "requires": "--stream-json",
        "max_total_bytes": MAX_INPUT_BYTES,
        "max_queued_messages": MAX_INPUT_PROMPTS,
        "requires_eof": false,
        "cut": true,
        "stop_turn": true,
        "stop_turn_keeps_session": true,
        "reread_memory": true,
        "additional_prompts": true,
        "unsend": true,
        "shutdown_when_idle": true,
        "shutdown_after_turn_command": "shutdown_after_turn",
        "shutdown_after_turn_discards_queued": true,
        "shutdown_after_turn_cancels_active": false,
        "shutdown_after_turn_accepts_answers_and_cut": true,
        "punch_in_while_running": true,
        "punch_in_after_tool_results": true,
        "punch_in_cancels_running_tools": false,
        "punch_in_max_messages_per_boundary": recode_agent::MAX_STEERING_MESSAGES,
        "punch_in_max_bytes_per_boundary": recode_agent::MAX_STEERING_BYTES,
        "bounce": false,
        "answer": true,
        "answer_choices_only": false,
        "permission_answer": true,
        "permission_scope": "one_call",
        "permission_review_max_bytes": MAX_APPROVAL_REVIEW_BYTES,
        "resume_started_cut_turn": false
    })
}

fn delegation() -> Value {
    json!({
        "flag": "--delegate-readonly",
        "scope": "read_only_helpers",
        "editable_proposals": "editable_delegation",
        "project_access": "filtered_read_only_snapshot",
        "same_machine": true,
        "os_sandbox": false,
        "parallel_batches": true,
        "editable": false,
        "background": false
    })
}

fn local_workers() -> Value {
    json!({
        "cli_flag": "--worker-batch",
        "agent_flag": "--local-workers",
        "agent_tool": "batch_read",
        "agent_opt_in_required": true,
        "batch_formats": [
            recode_agent::swarm::workers::BATCH_FORMAT,
            recode_agent::swarm::workers::BATCH_FORMAT_V2,
            recode_agent::swarm::workers::BATCH_FORMAT_V3
        ],
        "report_formats": [
            recode_agent::swarm::workers::REPORT_FORMAT,
            recode_agent::swarm::workers::REPORT_FORMAT_V2,
            recode_agent::swarm::workers::REPORT_FORMAT_V3
        ],
        "fuzzy_query_batch_format": recode_agent::swarm::workers::BATCH_FORMAT_V3,
        "fuzzy_query_capability": "find_files_fuzzy",
        "worker_kind": "local_snapshot",
        "snapshots_filtered": true,
        "network_transport": false,
        "runs_commands": false
    })
}

fn questions() -> Value {
    json!({
        "tool": "ask_choice",
        "interactive_terminal": true,
        "min_options": 2,
        "max_options": 5,
        "unavailable_answer_stops_turn": true,
        "live_json_answer": true,
        "live_json_permission_answer": true
    })
}

fn skills() -> Value {
    json!({
        "flag": "--skill",
        "discovery_command": "recode skills list",
        "discovery_format": crate::skill_inventory::FORMAT,
        "discovery_project_only": true,
        "inspection_command": "recode skills inspect",
        "inspection_format": recode_agent::SKILL_REVIEW_FORMAT,
        "review_id_flag": "--skill-review-id",
        "review_id_required": false,
        "review_scope": "project_and_redacted_snapshots",
        "max_selected": 8,
        "max_file_bytes": 64 * 1024,
        "max_total_bytes": 256 * 1024,
        "unix_only": true,
        "project_relative_only": true,
        "requires_explicit_selection": false,
        "automatic_discovery": true,
        "discovery_requires_opt_in": true,
        "discovery_flag": "--discover-skills",
        "discovery_selects_all_candidates": true,
        "reselect_on_resume": false,
        "automatic_program_start": false
    })
}

fn conversation_handoff() -> Value {
    json!({
        "flag": "--context-take",
        "format": crate::context_take::FORMAT,
        "scope": "same_canonical_project_path",
        "max_messages": crate::context_take::MAX_MESSAGES,
        "max_stored_bytes": crate::context_take::MAX_STORED_BYTES,
        "max_encoded_bytes": crate::context_take::MAX_ENCODED_BYTES,
        "recent_suffix": true,
        "text_only": true,
        "source_authenticated": false,
        "save_new_take_required": false,
        "supports_resume": false,
        "supports_swarm": true,
        "swarm_max_task_bytes": recode_agent::swarm::MAX_TASK_BYTES
    })
}

fn history_search() -> Value {
    json!({
        "flag": "--allow-history-search",
        "tool": "find_takes",
        "format": recode_agent::HISTORY_SEARCH_FORMAT,
        "project_scope": "exact_stored_project_path",
        "default_enabled": false,
        "max_query_bytes": recode_agent::HISTORY_SEARCH_MAX_QUERY_BYTES,
        "max_query_terms": recode_store::MAX_QUERY_TERMS,
        "default_results": recode_agent::HISTORY_SEARCH_DEFAULT_RESULTS,
        "max_results": recode_agent::HISTORY_SEARCH_MAX_RESULTS,
        "max_document_bytes": recode_agent::HISTORY_SEARCH_MAX_DOCUMENT_BYTES,
        "max_preview_bytes": recode_agent::HISTORY_SEARCH_MAX_PREVIEW_BYTES,
        "hidden_takes_included": false,
        "guidance_index_rows_included": false,
        "tool_result_index_rows_included": false,
        "source_authenticated": false,
        "requires_existing_database": true,
        "save_new_take_required": false,
        "gate_receives_database_path": false,
        "supports_resume": true,
        "supports_swarm": false
    })
}

fn history_read() -> Value {
    json!({
        "flag": "--allow-history-read",
        "requires_flag": "--allow-history-search",
        "tool": "playback_take",
        "format": recode_agent::HISTORY_READ_FORMAT,
        "project_scope": "exact_stored_project_path",
        "default_enabled": false,
        "default_messages": recode_agent::HISTORY_READ_DEFAULT_MESSAGES,
        "max_messages": recode_agent::HISTORY_READ_MAX_MESSAGES,
        "max_stored_bytes": recode_agent::HISTORY_READ_MAX_STORED_BYTES,
        "max_output_bytes": recode_agent::HISTORY_READ_MAX_OUTPUT_BYTES,
        "full_take_id_required": true,
        "pagination": true,
        "hidden_takes_included": false,
        "guidance_records_included": false,
        "tool_traffic_blocks_included": false,
        "source_authenticated": false,
        "save_new_take_required": false,
        "gate_receives_database_path": false,
        "supports_resume": true,
        "supports_swarm": false
    })
}

fn manual_compaction() -> Value {
    json!({
        "inspect_command": "recode compact inspect",
        "apply_command": "recode compact apply",
        "draft_command": "recode compact draft",
        "source_command": "recode compact source",
        "page": compact_page(),
        "review_format": crate::compaction::REVIEW_FORMAT,
        "result_format": crate::compaction::RESULT_FORMAT,
        "draft_format": crate::compact_draft::FORMAT,
        "source_format": crate::compact_draft::SOURCE_FORMAT,
        "source_review_id_flag": "--source-review-id",
        "source_review_id_required": false,
        "source_review_calls_model": false,
        "max_source_review_bytes": crate::compact_draft::MAX_SOURCE_REVIEW_BYTES,
        "max_source_report_bytes": crate::compact_draft::MAX_SOURCE_REPORT_BYTES,
        "review_id_required": true,
        "summary_project_relative": true,
        "max_summary_bytes": recode_store::MAX_COMPACTION_SUMMARY_BYTES,
        "max_guidance_messages": recode_store::MAX_COMPACTION_GUIDANCE_MESSAGES,
        "max_guidance_bytes": recode_store::MAX_COMPACTION_GUIDANCE_BYTES,
        "max_review_bytes": crate::compaction::MAX_REVIEW_BYTES,
        "unix_only": true,
        "inspect_apply_model_called": false,
        "draft_model_called": true,
        "draft_modifies_history": false,
        "draft_max_source_messages": crate::compact_draft::MAX_SOURCE_MESSAGES,
        "draft_max_source_stored_bytes": crate::compact_draft::MAX_SOURCE_STORED_BYTES,
        "draft_max_prompt_bytes": crate::compact_draft::MAX_PROMPT_BYTES,
        "draft_max_requested_output_tokens": crate::compact_draft::MAX_OUTPUT_TOKENS,
        "draft_includes_tool_text": true,
        "draft_includes_guidance_records": false,
        "draft_includes_reasoning_or_attachment_blocks": false,
        "draft_request_journaled": false,
        "automatic": false,
        "source_history_authenticated": false,
        "original_history_preserved": true,
        "paged_draft": paged_draft()
    })
}

fn compact_page() -> Value {
    json!({
        "command": "recode compact page",
        "format": crate::compact_page::FORMAT,
        "context_revision_format": crate::compaction::CONTEXT_REVISION_FORMAT,
        "context_revision_id_flag": "--context-revision-id",
        "default_messages": crate::compact_page::DEFAULT_MESSAGES,
        "max_messages": crate::compact_page::MAX_MESSAGES,
        "max_stored_bytes": crate::compact_page::MAX_STORED_BYTES,
        "max_encoded_bytes": crate::compact_page::MAX_ENCODED_BYTES,
        "max_report_bytes": crate::compact_page::MAX_REPORT_BYTES,
        "max_cursor_bytes": crate::compact_page::MAX_CURSOR_BYTES,
        "source_is_serialized_text": true,
        "calls_model": false
    })
}

fn paged_draft() -> Value {
    json!({
        "command": "recode compact draft-paged",
        "format": crate::compact_batch::FORMAT,
        "plan_command": "recode compact plan-paged",
        "plan_format": crate::compact_batch::PLAN_FORMAT,
        "plan_id_flag": "--plan-id",
        "plan_id_required": false,
        "plan_calls_model": false,
        "max_plan_identity_bytes": crate::compact_batch::MAX_PLAN_IDENTITY_BYTES,
        "max_plan_report_bytes": crate::compact_batch::MAX_PLAN_REPORT_BYTES,
        "plan_binds_provider_or_model": false,
        "plan_authenticates_source": false,
        "max_pages": crate::compact_batch::MAX_PAGES,
        "default_page_size": crate::compact_page::MAX_MESSAGES,
        "max_page_size": crate::compact_page::MAX_MESSAGES,
        "max_page_stored_bytes": crate::compact_page::MAX_STORED_BYTES,
        "max_total_prompt_bytes": crate::compact_batch::MAX_TOTAL_PROMPT_BYTES,
        "max_page_prompt_bytes": crate::compact_batch::MAX_PAGE_PROMPT_BYTES,
        "max_chunk_summary_encoded_bytes": crate::compact_batch::MAX_CHUNK_SUMMARY_BYTES,
        "max_merge_prompt_bytes": crate::compact_batch::MAX_MERGE_PROMPT_BYTES,
        "max_report_bytes": crate::compact_batch::MAX_REPORT_BYTES,
        "chunk_max_requested_output_tokens": crate::compact_batch::CHUNK_OUTPUT_TOKENS,
        "merge_max_requested_output_tokens": crate::compact_batch::MERGE_OUTPUT_TOKENS,
        "max_requests_required": true,
        "min_requests": 2,
        "max_requests": 33,
        "context_revision_id_flag": "--context-revision-id",
        "context_revision_id_required": false,
        "provider_reported_model_change_accepted": false,
        "modifies_history": false,
        "request_journaled": false
    })
}

fn fixture_comparison() -> Value {
    json!({
        "command": "recode evaluate compare",
        "prepare_command": "recode evaluate prepare",
        "prepare_requires_new_directory": true,
        "prepare_creates_separate_fixture_directories": true,
        "prepare_initial_run_state": "not_run",
        "prepare_runs_agents": false,
        "prepare_cases": 1,
        "prepare_repetitions": 1,
        "record_command": "recode evaluate record",
        "record_requires_new_output": true,
        "record_source_unchanged": true,
        "record_requires_prepared_layout": true,
        "record_filename_only": true,
        "record_runs_agents": false,
        "record_updates_metrics": true,
        "record_collects_metrics": false,
        "record_metric_unknown_value": "unknown",
        "record_omitted_metrics_preserved": true,
        "record_metric_flags": {
            "first": {"elapsed_ms":"--first-elapsed-ms", "input_tokens":"--first-input-tokens",
                "output_tokens":"--first-output-tokens", "cost_micro_usd":"--first-cost-micro-usd"},
            "second": {"elapsed_ms":"--second-elapsed-ms", "input_tokens":"--second-input-tokens",
                "output_tokens":"--second-output-tokens", "cost_micro_usd":"--second-cost-micro-usd"}
        },
        "text_flag": "--text",
        "text_omits_fixture_paths": true,
        "text_exits_nonzero_on_unscored": true,
        "input_format": crate::evaluation::INPUT_FORMAT,
        "report_format": crate::evaluation::REPORT_FORMAT,
        "fixture_suite": recode_agent::eval::PROJECT_FORMAT,
        "max_manifest_bytes": crate::evaluation::MAX_MANIFEST_BYTES,
        "max_report_bytes": crate::evaluation::MAX_REPORT_BYTES,
        "arms": 2,
        "max_cases": 3,
        "max_repetitions": 5,
        "calls_model": false,
        "runs_agents": false,
        "regrades_completed_fixtures": true,
        "rejects_overlapping_resolved_fixture_paths": true,
        "observed_hardlinked_project_files_unscored": true,
        "per_pair_metric_differences": true,
        "metric_differences_require_scored_pair": true,
        "metric_differences_use_self_reported_values": true,
        "metric_difference_encoding": "unsigned_decimal_string",
        "authenticates_run_conditions": false,
        "unix_only": true
    })
}

fn editable_delegation() -> Value {
    json!({
        "flag": "--delegate-edit",
        "tool": "delegate_edit",
        "format": recode_agent::EDIT_PROPOSAL_FORMAT,
        "max_task_bytes": recode_agent::EDIT_PROPOSAL_MAX_TASK_BYTES,
        "max_diff_bytes": recode_agent::EDIT_PROPOSAL_MAX_DIFF_BYTES,
        "max_changed_paths": recode_agent::EDIT_PROPOSAL_MAX_PATHS,
        "shared_helper_attempts_per_turn": 3,
        "requires_flag": "--max-requests",
        "shared_model_and_budget": true,
        "per_helper_request_counts": true,
        "per_helper_reported_token_totals": true,
        "per_helper_actual_cost_known": false,
        "source_comparison": "listed_changed_paths",
        "source_compare_max_bytes": recode_agent::EDIT_SOURCE_COMPARE_MAX_BYTES,
        "source_compare_max_seconds": recode_agent::EDIT_SOURCE_COMPARE_MAX_SECONDS,
        "source_comparison_authenticated": false,
        "source_mode_comparison": "unix_permission_bits",
        "source_mode_comparison_available": cfg!(unix),
        "source_mode_comparison_atomic": false,
        "source_mode_comparison_checks_owner_or_acl": false,
        "parallel_flag": "--delegate-edit-parallel",
        "parallel_tool": "delegate_edits",
        "parallel_format": recode_agent::EDIT_BATCH_FORMAT,
        "parallel_min_helpers": 2,
        "parallel_max_helpers": recode_agent::EDIT_BATCH_MAX_HELPERS,
        "parallel_max_json_bytes": recode_agent::EDIT_BATCH_MAX_JSON_BYTES,
        "parallel_shared_baseline": true,
        "parallel_automatic_merge": false,
        "parallel_exact_path_overlap": true,
        "parallel_max_overlap_paths": recode_agent::EDIT_BATCH_MAX_OVERLAPS,
        "parallel_overlap_content_comparison": true,
        "parallel_overlap_compare_max_bytes": recode_agent::EDIT_BATCH_COMPARE_MAX_BYTES,
        "parallel_overlap_compare_max_seconds": recode_agent::EDIT_BATCH_COMPARE_MAX_SECONDS,
        "parallel_overlap_comparison_authenticated": false,
        "copy_is_os_sandbox": false,
        "can_run_shell": false,
        "automatically_applies_changes": false,
        "retains_workspace_on_success": false,
        "source_authenticated": false,
        "swarm_roles_supported": false
    })
}

fn mcp() -> Value {
    json!({
        "inventory_command": "recode mcp list",
        "inspection_command": "recode mcp inspect",
        "approval_command": "recode mcp approve",
        "revocation_command": "recode mcp revoke",
        "approval_requires_review_id": true,
        "approval_writes_local_file": true,
        "revocation_writes_local_file": true,
        "revocation_stops_running_servers": false,
        "max_servers": crate::mcp::MAX_SERVERS,
        "max_name_bytes": crate::mcp::MAX_NAME_BYTES,
        "max_inspection_bytes": crate::mcp::MAX_INSPECTION_BYTES,
        "inventory_preflight_only": true,
        "inspection_preflight_only": true,
        "real_server_environment_checked": false,
        "servers_started": false,
        "agent_integration": true,
        "personal_server_flag": "--mcp-server",
        "personal_list_flag": "--personal",
        "personal_inspection_flag": "--personal",
        "personal_review_id_flag": "--mcp-review-id",
        "personal_review_ids_required": false,
        "project_trust_inspection_command": "recode mcp project-trust inspect",
        "project_trust_grant_command": "recode mcp project-trust grant",
        "project_trust_revocation_command": "recode mcp project-trust revoke",
        "project_trust_scope": "project_mcp_settings",
        "project_file_trust_grant_flag": "--file-review-id",
        "project_file_trust_kinds": ["toolbox_script", "sandbox_preset"],
        "project_trust_unix_only": true,
        "max_selected_servers": crate::mcp::MAX_SELECTED_SERVERS,
        "project_servers_supported": true,
        "project_server_flag": "--project-mcp-server",
        "project_trust_required": true,
        "project_server_approval_required": true,
        "project_root_required": true,
        "mix_personal_and_project_supported": false,
        "deferred_tools_supported": false,
        "server_questions_supported": false,
        "oauth_login_command_supported": false,
        "swarm_tools_supported": false,
        "booth_required_compatible": false,
        "server_processes_sandboxed": false
    })
}

fn project_settings() -> Value {
    let policy: serde_json::Map<String, Value> = recode_ext::settings::project_settings_policy()
        .into_iter()
        .map(|(key, treatment)| (key, Value::from(treatment)))
        .collect();
    json!({
        "file": ".recode/settings.json",
        "trust_inspection_command": "recode mcp project-trust inspect",
        "trust_grant_command": "recode mcp project-trust grant",
        "trust_grant_flag": "--settings-review-id",
        "trust_separate_from_mcp_trust": true,
        "trust_revocation_command": "recode mcp project-trust revoke",
        "trust_binds_file_contents": true,
        "trust_unix_only": true,
        "untrusted_items_reported": true,
        "dashboard_gate_editor_save_records_trust": "after_acknowledgement_of_the_file_shown",
        "untrusted_treatment": policy
    })
}
