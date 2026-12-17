//! Bounded JSON input and output for saved or unsaved conversations.

use super::InterruptState;
use super::live_input::{InputLines, LiveEvent, LiveInput};
use anyhow::{Context, Result, bail};
use recode_agent::budget::{RunBudget, RunUsage};
use recode_agent::{
    Agent, ApprovalRequest, ChoiceRequest, MAX_APPROVAL_REVIEW_BYTES, TurnObservation,
    TurnProgress, Update, valid_approval_answer, valid_choice_answer,
};
use recode_core::{
    AgentCommand, AgentEvent, Answer, Block, CancellationToken, Coded, Delivery, Gain, GateVerdict,
    NoticeLevel, RunId, StopReason, ToolOutput, Usage,
};
use recode_line::{
    Encoder, EncoderOptions, Failure, McpServerInfo, OutMessage, SessionInfo, SystemMessage,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::time::Instant;
use tokio::io::BufReader;
use tokio::sync::mpsc;

// Bound both queued lines and individual lines. Rejection cancels rather than dropping output.
const QUEUED_LINES: usize = 32;
const MAX_LINE_BYTES: usize = 1024 * 1024;
pub(super) const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_INPUT_PROMPTS: usize = 16;

/// Describe built-in capabilities without reading a project or contacting a provider.
pub(super) fn print_capabilities() -> Result<()> {
    use std::io::Write;

    let mcp = serde_json::json!({
        "inventory_command": "recode mcp list",
        "inspection_command": "recode mcp inspect",
        "approval_command": "recode mcp approve",
        "revocation_command": "recode mcp revoke",
        "approval_requires_review_id": true,
        "approval_writes_local_file": true,
        "revocation_writes_local_file": true,
        "revocation_stops_running_servers": false,
        "max_servers": super::mcp::MAX_SERVERS,
        "max_name_bytes": super::mcp::MAX_NAME_BYTES,
        "max_inspection_bytes": super::mcp::MAX_INSPECTION_BYTES,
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
        "max_selected_servers": super::mcp::MAX_SELECTED_SERVERS,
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
    });
    let compact_page = serde_json::json!({
        "command": "recode compact page",
        "format": super::compact_page::FORMAT,
        "context_revision_format": super::compaction::CONTEXT_REVISION_FORMAT,
        "context_revision_id_flag": "--context-revision-id",
        "default_messages": super::compact_page::DEFAULT_MESSAGES,
        "max_messages": super::compact_page::MAX_MESSAGES,
        "max_stored_bytes": super::compact_page::MAX_STORED_BYTES,
        "max_encoded_bytes": super::compact_page::MAX_ENCODED_BYTES,
        "max_report_bytes": super::compact_page::MAX_REPORT_BYTES,
        "max_cursor_bytes": super::compact_page::MAX_CURSOR_BYTES,
        "source_is_serialized_text": true,
        "calls_model": false
    });
    let paged_draft = serde_json::json!({
        "command": "recode compact draft-paged",
        "format": super::compact_batch::FORMAT,
        "plan_command": "recode compact plan-paged",
        "plan_format": super::compact_batch::PLAN_FORMAT,
        "plan_id_flag": "--plan-id",
        "plan_id_required": false,
        "plan_calls_model": false,
        "max_plan_identity_bytes": super::compact_batch::MAX_PLAN_IDENTITY_BYTES,
        "max_plan_report_bytes": super::compact_batch::MAX_PLAN_REPORT_BYTES,
        "plan_binds_provider_or_model": false,
        "plan_authenticates_source": false,
        "max_pages": super::compact_batch::MAX_PAGES,
        "default_page_size": super::compact_page::MAX_MESSAGES,
        "max_page_size": super::compact_page::MAX_MESSAGES,
        "max_page_stored_bytes": super::compact_page::MAX_STORED_BYTES,
        "max_total_prompt_bytes": super::compact_batch::MAX_TOTAL_PROMPT_BYTES,
        "max_page_prompt_bytes": super::compact_batch::MAX_PAGE_PROMPT_BYTES,
        "max_chunk_summary_encoded_bytes": super::compact_batch::MAX_CHUNK_SUMMARY_BYTES,
        "max_merge_prompt_bytes": super::compact_batch::MAX_MERGE_PROMPT_BYTES,
        "max_report_bytes": super::compact_batch::MAX_REPORT_BYTES,
        "chunk_max_requested_output_tokens": super::compact_batch::CHUNK_OUTPUT_TOKENS,
        "merge_max_requested_output_tokens": super::compact_batch::MERGE_OUTPUT_TOKENS,
        "max_requests_required": true,
        "min_requests": 2,
        "max_requests": 33,
        "context_revision_id_flag": "--context-revision-id",
        "context_revision_id_required": false,
        "provider_reported_model_change_accepted": false,
        "modifies_history": false,
        "request_journaled": false
    });
    let mut manual_compaction = serde_json::json!({
        "inspect_command": "recode compact inspect",
        "apply_command": "recode compact apply",
        "draft_command": "recode compact draft",
        "source_command": "recode compact source",
        "page": compact_page,
        "review_format": super::compaction::REVIEW_FORMAT,
        "result_format": super::compaction::RESULT_FORMAT,
        "draft_format": super::compact_draft::FORMAT,
        "source_format": super::compact_draft::SOURCE_FORMAT,
        "source_review_id_flag": "--source-review-id",
        "source_review_id_required": false,
        "source_review_calls_model": false,
        "max_source_review_bytes": super::compact_draft::MAX_SOURCE_REVIEW_BYTES,
        "max_source_report_bytes": super::compact_draft::MAX_SOURCE_REPORT_BYTES,
        "review_id_required": true,
        "summary_project_relative": true,
        "max_summary_bytes": recode_store::MAX_COMPACTION_SUMMARY_BYTES,
        "max_guidance_messages": recode_store::MAX_COMPACTION_GUIDANCE_MESSAGES,
        "max_guidance_bytes": recode_store::MAX_COMPACTION_GUIDANCE_BYTES,
        "max_review_bytes": super::compaction::MAX_REVIEW_BYTES,
        "unix_only": true,
        "inspect_apply_model_called": false,
        "draft_model_called": true,
        "draft_modifies_history": false,
        "draft_max_source_messages": super::compact_draft::MAX_SOURCE_MESSAGES,
        "draft_max_source_stored_bytes": super::compact_draft::MAX_SOURCE_STORED_BYTES,
        "draft_max_prompt_bytes": super::compact_draft::MAX_PROMPT_BYTES,
        "draft_max_requested_output_tokens": super::compact_draft::MAX_OUTPUT_TOKENS,
        "draft_includes_tool_text": true,
        "draft_includes_guidance_records": false,
        "draft_includes_reasoning_or_attachment_blocks": false,
        "draft_request_journaled": false,
        "automatic": false,
        "source_history_authenticated": false,
        "original_history_preserved": true
    });
    manual_compaction
        .as_object_mut()
        .context("invalid compaction capability object")?
        .insert("paged_draft".into(), paged_draft);
    let editable_delegation = serde_json::json!({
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
    });
    let fixture_comparison = serde_json::json!({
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
        "input_format": super::evaluation::INPUT_FORMAT,
        "report_format": super::evaluation::REPORT_FORMAT,
        "fixture_suite": recode_agent::eval::PROJECT_FORMAT,
        "max_manifest_bytes": super::evaluation::MAX_MANIFEST_BYTES,
        "max_report_bytes": super::evaluation::MAX_REPORT_BYTES,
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
    });
    let mut file_edits = serde_json::json!({
            "tool": "patch",
            "multi_file_tool": "patch",
            "preview_tool": "patch",
            "direct_preview_command": "recode patch preview",
            "direct_preview_format": super::patch_review::FORMAT,
            "direct_preview_max_input_bytes": super::patch_review::MAX_INPUT_BYTES,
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
            "preview_page_max_bytes": recode_tools::PATCH_MAX_DIFF_BYTES,
    });
    if let (Some(dst), Some(extra)) = (
        file_edits.as_object_mut(),
        serde_json::json!({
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
        .as_object(),
    ) {
        dst.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let capabilities = serde_json::json!({
        "format": "recode-cli-capabilities@v56",
        "version": env!("CARGO_PKG_VERSION"),
        "line_protocol": recode_line::PROTOCOL,
        "dashboard": {
            "command": "recode dashboard",
            "event_format": "recode-dashboard@v2",
            "loopback_only": true,
            "single_session": true,
            "private_link_required": true,
            "gate": "workspace",
            "command_sandbox": "required",
            "startup_details_before_first_prompt": true,
            "provider_verified_at_startup": false,
            "offline_demo_flag": "--demo",
            "editor_context_flag": "--editor-context-stdin",
            "editor_context_format": "recode-editor-context@v1",
            "editor_context_max_input_bytes": crate::dashboard::EDITOR_INPUT_MAX_BYTES,
            "editor_selection_max_bytes": crate::dashboard::SELECTION_MAX_BYTES,
            "editor_selection_automatically_sent": false,
            "work_receipt_complete_audit": false,
            "browser_unload_warning_guaranteed": false,
            "saves_conversation": false,
            "local_swarm_supported": false,
            "imorb_goals_supported": false
        },
        "model_providers": {
            "choices": ["anthropic", "openai", "local", "openrouter"],
            "chat_replies_buffered": true,
            "local_url_env": "RECODE_LOCAL_CHAT_URL",
            "local_url_loopback_only": true,
            "local_requires_key": false,
            "openrouter_key_env": "OPENROUTER_API_KEY",
            "local_and_openrouter_require_model": true,
            "reported_model_substitution_stops_before_reply": true,
            "unreported_routing_changes_are_detectable": false
        },
        "file_edits": file_edits,
        "swarm_handoff": {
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
        },
        "json_input": {
            "flag": "--stream-input",
            "max_total_bytes": MAX_INPUT_BYTES,
            "max_messages": MAX_INPUT_PROMPTS,
            "text_only": true,
            "max_text_blocks_per_message": 1,
            "multiple_message_delivery": "line_up",
            "requires_eof": true,
            "interactive_controls": false,
            "duplicate_keys": "rejected"
        },
        "json_output": {
            "flag": "--stream-json",
            "max_line_bytes": MAX_LINE_BYTES,
            "max_queued_lines": QUEUED_LINES,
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
            "actual_cost": "unknown"
        },
        "live_json_input": {
            "flag": "--live-input",
            "requires": "--stream-json",
            "max_total_bytes": MAX_INPUT_BYTES,
            "max_queued_messages": MAX_INPUT_PROMPTS,
            "requires_eof": false,
            "cut": true,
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
        },
        "delegation": {
            "flag": "--delegate-readonly",
            "scope": "read_only_helpers",
            "editable_proposals": "editable_delegation",
            "project_access": "filtered_read_only_snapshot",
            "same_machine": true,
            "os_sandbox": false,
            "parallel_batches": true,
            "editable": false,
            "background": false
        },
        "local_workers": {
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
        },
        "questions": {
            "tool": "ask_choice",
            "interactive_terminal": true,
            "min_options": 2,
            "max_options": 5,
            "unavailable_answer_stops_turn": true,
            "live_json_answer": true,
            "live_json_permission_answer": true
        },
        "skills": {
            "flag": "--skill",
            "discovery_command": "recode skills list",
            "discovery_format": super::skill_inventory::FORMAT,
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
        },
        "conversation_handoff": {
            "flag": "--context-take",
            "format": super::context_take::FORMAT,
            "scope": "same_canonical_project_path",
            "max_messages": super::context_take::MAX_MESSAGES,
            "max_stored_bytes": super::context_take::MAX_STORED_BYTES,
            "max_encoded_bytes": super::context_take::MAX_ENCODED_BYTES,
            "recent_suffix": true,
            "text_only": true,
            "source_authenticated": false,
            "save_new_take_required": false,
            "supports_resume": false,
            "supports_swarm": true,
            "swarm_max_task_bytes": recode_agent::swarm::MAX_TASK_BYTES
        },
        "history_search": {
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
        },
        "history_read": {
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
        },
        "manual_compaction": manual_compaction,
        "fixture_comparison": fixture_comparison,
        "editable_delegation": editable_delegation,
        "mcp": mcp,
        "project_settings": project_settings_capabilities()
    });
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &capabilities)?;
    writeln!(stdout)?;
    stdout.flush()?;
    Ok(())
}

/// How a project's own `.recode/settings.json` is treated, without reading any project.
fn project_settings_capabilities() -> serde_json::Value {
    let policy: serde_json::Map<String, serde_json::Value> =
        recode_ext::settings::project_settings_policy()
            .into_iter()
            .map(|(key, treatment)| (key, serde_json::Value::from(treatment)))
            .collect();
    serde_json::json!({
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

/// Validate every queued prompt before opening a conversation or a model connection.
fn validate_send_blocks(blocks: Vec<Block>) -> std::result::Result<Vec<Block>, &'static str> {
    if blocks.is_empty() {
        return Err("must contain at least one content block");
    }
    if blocks.iter().any(|block| {
        !matches!(
            block,
            Block::Text { .. } | Block::Image { .. } | Block::Document { .. }
        )
    }) {
        return Err("must contain only text, image, or document blocks");
    }
    Ok(blocks)
}

pub(super) async fn read_prompts() -> Result<Vec<(Vec<Block>, Delivery)>> {
    let mut lines = InputLines::new(BufReader::new(tokio::io::stdin()), MAX_INPUT_BYTES);
    let mut prompts = Vec::new();
    let mut number = 0u64;
    while let Some(bytes) = lines.next().await? {
        number = number.saturating_add(1);
        let command = parse_command(&bytes, number).map_err(|error| {
            anyhow::anyhow!("invalid JSON input on line {number} ({})", error.code())
        })?;
        match command {
            None => continue,
            Some(AgentCommand::Send {
                mut blocks,
                delivery,
            }) if blocks.len() == 1 => match blocks.pop() {
                Some(Block::Text { text }) => prompts.push((vec![Block::Text { text }], delivery)),
                _ => bail!("JSON input must contain text-only user messages"),
            },
            _ => bail!("JSON input must contain text-only user messages"),
        }
        if prompts.len() > MAX_INPUT_PROMPTS {
            bail!("JSON input exceeds 16 user messages");
        }
    }
    if prompts.is_empty() {
        bail!("JSON input must contain at least one user message");
    }
    if prompts.len() > 1
        && prompts
            .iter()
            .any(|(_, delivery)| *delivery != Delivery::LineUp)
    {
        bail!("multiple JSON messages require line_up delivery");
    }
    Ok(prompts)
}

fn parse_command(
    bytes: &[u8],
    number: u64,
) -> Result<Option<AgentCommand>, recode_line::LineError> {
    use recode_line::LineError;
    let line = std::str::from_utf8(bytes).map_err(|_| LineError::BadUtf8 { line: number })?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.contains('\r') {
        return Err(LineError::BadJson {
            line: number,
            message: "invalid line ending".into(),
        });
    }
    recode_line::decode_line(line, number, &recode_line::DecoderOptions::default()).map_err(
        |error| match error {
            LineError::BadJson { line, .. } => LineError::BadJson {
                line,
                message: "invalid JSON or duplicate key".into(),
            },
            LineError::NotAnObject { line, .. } => LineError::NotAnObject {
                line,
                found: "non-object",
            },
            LineError::MissingField { line, .. } => LineError::MissingField {
                line,
                field: "required field".into(),
            },
            LineError::BadField { line, .. } => LineError::BadField {
                line,
                field: "message".into(),
                problem: "is invalid".into(),
            },
            LineError::UnknownType { line, .. } => LineError::UnknownType {
                line,
                found: "omitted".into(),
            },
            LineError::UnknownBlock { line, index, .. } => LineError::UnknownBlock {
                line,
                index,
                found: "omitted".into(),
            },
            LineError::EmptyMessage { line } => LineError::EmptyMessage { line },
            _ => LineError::BadJson {
                line: number,
                message: "invalid JSON input message".into(),
            },
        },
    )
}

pub(super) async fn read_live_first(input: &mut LiveInput) -> Result<(Vec<Block>, Delivery)> {
    loop {
        match input.next().await {
            Some(LiveEvent::Line { number, bytes }) => {
                match parse_command(&bytes, number).map_err(|error| {
                    anyhow::anyhow!("invalid JSON input on line {number} ({})", error.code())
                })? {
                    None => continue,
                    Some(AgentCommand::Send { blocks, delivery }) => {
                        let blocks = validate_send_blocks(blocks).map_err(|problem| {
                            anyhow::anyhow!("live input user message {problem}")
                        })?;
                        return Ok((blocks, delivery));
                    }
                    _ => bail!("live input requires a user message first"),
                }
            }
            Some(LiveEvent::Limit { .. }) => bail!("JSON input exceeds 256 KiB"),
            Some(LiveEvent::ReadError { .. }) => bail!("could not read JSON input"),
            Some(LiveEvent::End) | None => bail!("live input ended before a user message"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputFailure {
    LineTooLarge { bytes: usize },
    SerializeFailed,
    QueueFull,
}

struct Emitter {
    encoder: Encoder,
    sender: mpsc::Sender<String>,
    cancel: CancellationToken,
    failed: bool,
    output_failure: Option<OutputFailure>,
}

pub(super) struct SavedTake {
    pub record: recode_store::Take,
    pub resumed: bool,
}

pub(super) struct Options<'a> {
    pub cwd: &'a Path,
    pub saved: Option<SavedTake>,
    pub model: Option<&'a str>,
    pub budget: &'a RunBudget,
    pub live_input: Option<LiveInput>,
    pub mcp_hub: Option<&'a recode_mcp::Hub>,
    pub partial_messages: bool,
    pub thinking: bool,
    /// Present when the run cannot ask and asks only by default: refusals are counted, and the
    /// run ends with a coded failure if there were any.
    pub unasked: Option<&'a super::permissions::UnaskedRefusals>,
}

fn reported_total(usage: &RunUsage, complete_take: bool) -> Usage {
    if !complete_take {
        return Usage::default();
    }
    Usage {
        input: usage.input_tokens,
        output: usage.output_tokens,
        cache_read: usage.cache_read_tokens,
        cache_write: usage.cache_write_tokens,
        reasoning: usage.reasoning_tokens,
        // The run's usage counts tokens; what searches cost is in its cost.
        web_searches: None,
    }
}

fn exact_context_used(usage: &Usage) -> Option<u64> {
    usage
        .input?
        .checked_add(usage.cache_read?)?
        .checked_add(usage.cache_write?)
}

fn mcp_server_snapshot(hub: Option<&recode_mcp::Hub>) -> Vec<McpServerInfo> {
    hub.map(|hub| {
        hub.status()
            .into_iter()
            .map(|server| {
                let status = match server.state {
                    recode_mcp::ServerState::Ready => "connected",
                    recode_mcp::ServerState::Starting => "connecting",
                    _ => server.state.as_str(),
                };
                McpServerInfo {
                    name: recode_tape::redact::redact_string(&server.name).0,
                    status: status.to_string(),
                }
            })
            .collect()
    })
    .unwrap_or_default()
}

impl Emitter {
    fn record_output_failure(&mut self, failure: OutputFailure) {
        self.failed = true;
        self.output_failure.get_or_insert(failure);
        self.cancel.cancel();
    }

    fn send(&mut self, messages: Vec<OutMessage>) {
        if self.failed {
            return;
        }
        for message in messages {
            let line = match recode_line::to_line(&message) {
                Ok(line) => super::json_terminal_safe(&line),
                _ => {
                    self.record_output_failure(OutputFailure::SerializeFailed);
                    return;
                }
            };
            if line.len() > MAX_LINE_BYTES {
                self.record_output_failure(OutputFailure::LineTooLarge { bytes: line.len() });
                return;
            }
            if self.sender.try_send(format!("{line}\n")).is_err() {
                self.record_output_failure(OutputFailure::QueueFull);
                return;
            }
        }
    }

    fn output_failure_lines(&mut self, elapsed: u64) -> Vec<String> {
        let failure = match self.output_failure {
            Some(OutputFailure::LineTooLarge { bytes }) => Failure::execution(
                "output_too_large",
                format!(
                    "JSON output line exceeded {MAX_LINE_BYTES} bytes ({bytes} bytes); the turn was stopped"
                ),
            ),
            Some(OutputFailure::SerializeFailed) => Failure::execution(
                "output_serialize_failed",
                "could not serialize JSON output line; the turn was stopped",
            ),
            Some(OutputFailure::QueueFull) | None => return Vec::new(),
        };

        let mut encoded = Vec::new();
        for message in self.encoder.fail(failure, elapsed) {
            let line = match message {
                init @ OutMessage::System(SystemMessage::Init(_)) => recode_line::to_line(&init),
                OutMessage::Result(mut res) => {
                    let serialized = recode_line::to_line(&OutMessage::Result(res.clone()));
                    match serialized {
                        Ok(s) if s.len() <= MAX_LINE_BYTES => Ok(s),
                        Ok(_) => {
                            res.result = None;
                            recode_line::to_line(&OutMessage::Result(res))
                        }
                        Err(e) => Err(e),
                    }
                }
                _ => continue,
            };
            if let Ok(raw) = line {
                let safe = super::json_terminal_safe(&raw);
                if safe.len() <= MAX_LINE_BYTES {
                    encoded.push(format!("{safe}\n"));
                }
            }
        }
        encoded
    }

    #[cfg(test)]
    fn finish_with_output_failure(&mut self, elapsed: u64) {
        for line in self.output_failure_lines(elapsed) {
            let _ = self.sender.try_send(line);
        }
    }

    fn event(&mut self, event: AgentEvent) {
        let lines = self.encoder.encode(&event);
        self.send(lines);
    }

    fn input_error(&mut self, error: recode_line::LineError) {
        let lines = self.encoder.input_error(&error);
        self.send(lines);
    }
}

enum QuestionRequest {
    Choice(ChoiceRequest),
    Approval(ApprovalRequest),
}

impl QuestionRequest {
    fn question(&self) -> &recode_core::Question {
        match self {
            Self::Choice(request) => &request.question,
            Self::Approval(request) => &request.question,
        }
    }

    fn accepts(&self, value: &str) -> bool {
        match self {
            Self::Choice(request) => valid_choice_answer(&request.question, value),
            Self::Approval(request) => valid_approval_answer(&request.question, value),
        }
    }

    fn answer(self, answer: Answer) -> bool {
        match self {
            Self::Choice(request) => request.answer(answer).is_ok(),
            Self::Approval(request) => request.answer(answer).is_ok(),
        }
    }
}

struct PendingQuestion {
    id: String,
    request: QuestionRequest,
}

fn close_question(
    emitter: &mut Emitter,
    pending: &mut Option<PendingQuestion>,
    answer: Answer,
) -> bool {
    let Some(question) = pending.take() else {
        return false;
    };
    let delivered = question.request.answer(answer);
    emitter.event(AgentEvent::AskClosed { id: question.id });
    delivered
}

fn offer_question(
    emitter: &mut Emitter,
    pending: &mut Option<PendingQuestion>,
    request: QuestionRequest,
    run: &RunId,
    next_question: &mut u64,
    input_available: bool,
    cancel: &CancellationToken,
) {
    if !input_available || cancel.is_cancelled() {
        request.answer(Answer::Unavailable);
    } else if pending.is_some() {
        request.answer(Answer::Unavailable);
        cancel.cancel();
    } else if let Some(next) = next_question.checked_add(1) {
        *next_question = next;
        let id = format!("ask_{}_{}", run.as_str(), next);
        let question = request.question().clone();
        *pending = Some(PendingQuestion {
            id: id.clone(),
            request,
        });
        emitter.event(AgentEvent::Asked { id, question });
    } else {
        request.answer(Answer::Unavailable);
        cancel.cancel();
    }
}

// False means input is closed or cut; any active turn must settle before returning.
fn handle_live(
    event: Option<LiveEvent>,
    emitter: &mut Emitter,
    cancel: &CancellationToken,
    pending: &mut VecDeque<(Vec<Block>, Delivery)>,
    question: &mut Option<PendingQuestion>,
    running: bool,
    shutdown_after_turn: &mut bool,
) -> bool {
    match event {
        Some(LiveEvent::Line { number, bytes }) => match parse_command(&bytes, number) {
            Ok(None) => true,
            Ok(Some(AgentCommand::Cut)) if running => {
                let discarded = pending.len();
                pending.clear();
                emitter.event(AgentEvent::Pending { count: 0 });
                if discarded > 0 {
                    emitter.event(AgentEvent::Notice {
                        level: NoticeLevel::Warn,
                        text: format!("{discarded} queued messages were not run after cut"),
                    });
                }
                cancel.cancel();
                close_question(emitter, question, Answer::Unavailable);
                false
            }
            Ok(Some(AgentCommand::Cut)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "cannot cut while no turn is running".into(),
                });
                true
            }
            Ok(Some(AgentCommand::Send { .. })) if *shutdown_after_turn => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "new messages are unavailable after shutdown was requested".into(),
                });
                true
            }
            Ok(Some(AgentCommand::Send { blocks, delivery })) => {
                let blocks = match validate_send_blocks(blocks) {
                    Ok(blocks) => blocks,
                    Err(problem) => {
                        emitter.input_error(recode_line::LineError::BadField {
                            line: number,
                            field: "message".into(),
                            problem: problem.into(),
                        });
                        return true;
                    }
                };
                let problem = if pending.len() >= MAX_INPUT_PROMPTS {
                    Some("live queue is full")
                } else {
                    None
                };
                if let Some(problem) = problem {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "message".into(),
                        problem: problem.into(),
                    });
                } else {
                    pending.push_back((blocks, delivery));
                    emitter.event(AgentEvent::Pending {
                        count: u32::try_from(pending.len()).unwrap_or(u32::MAX),
                    });
                }
                true
            }
            Ok(Some(AgentCommand::Unsend { index })) => {
                if let Ok(index) = usize::try_from(index)
                    && pending.remove(index).is_some()
                {
                    emitter.event(AgentEvent::Pending {
                        count: u32::try_from(pending.len()).unwrap_or(u32::MAX),
                    });
                } else {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "index".into(),
                        problem: "does not identify a queued message".into(),
                    });
                }
                true
            }
            Ok(Some(AgentCommand::Answer { id, answer })) => {
                let Some(choice) = question.as_ref().filter(|choice| choice.id == id) else {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "id".into(),
                        problem: "does not identify an open question".into(),
                    });
                    return true;
                };
                let valid = match &answer {
                    Answer::Chose { value } => choice.request.accepts(value),
                    Answer::Dismissed => true,
                    Answer::Unavailable => false,
                };
                if !valid {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "value".into(),
                        problem: "is not a valid answer to the open question".into(),
                    });
                } else if !close_question(emitter, question, answer) {
                    emitter.input_error(recode_line::LineError::BadField {
                        line: number,
                        field: "id".into(),
                        problem: "no longer accepts an answer".into(),
                    });
                }
                true
            }
            Ok(Some(AgentCommand::ShutdownAfterTurn)) if !running => false,
            Ok(Some(AgentCommand::ShutdownAfterTurn)) => {
                if !*shutdown_after_turn {
                    *shutdown_after_turn = true;
                    let discarded = pending.len();
                    pending.clear();
                    emitter.event(AgentEvent::Pending { count: 0 });
                    let text = if discarded == 0 {
                        "Shutdown requested; finishing the current turn.".to_owned()
                    } else {
                        format!(
                            "Shutdown requested; finishing the current turn. {discarded} queued messages were not run."
                        )
                    };
                    emitter.event(AgentEvent::Notice {
                        level: NoticeLevel::Info,
                        text,
                    });
                }
                true
            }
            Ok(Some(AgentCommand::Shutdown)) if !running => false,
            Ok(Some(AgentCommand::Shutdown)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "shutdown is supported only while idle".into(),
                });
                true
            }
            Ok(Some(_)) => {
                emitter.input_error(recode_line::LineError::BadField {
                    line: number,
                    field: "type".into(),
                    problem: "is not supported by live input".into(),
                });
                true
            }
            Err(error) => {
                emitter.input_error(error);
                true
            }
        },
        Some(LiveEvent::Limit { number }) => {
            emitter.input_error(recode_line::LineError::BadField {
                line: number,
                field: "input".into(),
                problem: "exceeds the total byte limit".into(),
            });
            pending.clear();
            emitter.event(AgentEvent::Pending { count: 0 });
            cancel.cancel();
            close_question(emitter, question, Answer::Unavailable);
            false
        }
        Some(LiveEvent::ReadError { number }) => {
            emitter.input_error(recode_line::LineError::Read {
                line: number,
                message: "could not read live input".into(),
            });
            pending.clear();
            emitter.event(AgentEvent::Pending { count: 0 });
            cancel.cancel();
            close_question(emitter, question, Answer::Unavailable);
            false
        }
        Some(LiveEvent::End) | None => {
            close_question(emitter, question, Answer::Unavailable);
            false
        }
    }
}

fn parse_handoff_command(blocks: &[Block]) -> Option<Option<String>> {
    let [Block::Text { text }] = blocks else {
        return None;
    };
    let trimmed = text.trim();
    if trimmed == "/handoff" {
        return Some(None);
    }
    trimmed.strip_prefix("/handoff ").map(|rest| {
        let goal = rest.trim();
        (!goal.is_empty()).then(|| goal.to_owned())
    })
}

/// Emit complete-message output for queued or live text sessions. Token deltas are not available.
pub(super) async fn run(
    agent: &mut Agent,
    prompts: &[(Vec<Block>, Delivery)],
    interrupts: &InterruptState,
    options: Options<'_>,
) -> Result<()> {
    if prompts.is_empty() {
        bail!("at least one prompt is required");
    }
    let Options {
        cwd,
        saved,
        model,
        budget,
        mut live_input,
        mcp_hub,
        partial_messages,
        thinking,
        unasked,
    } = options;
    if live_input.is_some() && prompts.len() != 1 {
        bail!("live input requires exactly one initial prompt");
    }
    // A resumed take can contain older untracked helper usage, so its lifetime total is unknown.
    let complete_take_usage = saved.as_ref().is_none_or(|take| !take.resumed);
    let last_meter_total = Cell::new(None::<Usage>);
    let cancel = CancellationToken::new();
    *interrupts
        .active
        .lock()
        .map_err(|_| anyhow::anyhow!("interrupt controller unavailable"))? = Some(cancel.clone());
    let (sender, mut receiver) = mpsc::channel::<String>(QUEUED_LINES);
    let writer_cancel = cancel.clone();
    let writer = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::io::Write;
        let mut stdout = std::io::stdout().lock();
        while let Some(first) = receiver.blocking_recv() {
            let mut batch = first;
            while let Ok(next) = receiver.try_recv() {
                batch.push_str(&next);
            }
            if let Err(error) = stdout
                .write_all(batch.as_bytes())
                .and_then(|()| stdout.flush())
            {
                writer_cancel.cancel();
                return Err(error);
            }
        }
        Ok(())
    });
    let safe_cwd = recode_tape::redact::redact_string(&cwd.to_string_lossy()).0;
    let encoder = Encoder::new(
        EncoderOptions {
            thinking,
            partial_messages,
            ..EncoderOptions::default()
        },
        SessionInfo {
            cwd: Some(safe_cwd.clone()),
            tools: agent.offered_tool_names_with_cancel(&cancel).await?,
            mcp_servers: mcp_server_snapshot(mcp_hub),
            ..SessionInfo::default()
        },
    );
    let emitter = RefCell::new(Emitter {
        encoder,
        sender,
        cancel: cancel.clone(),
        failed: false,
        output_failure: None,
    });
    let started = Instant::now();
    {
        let mut emitter = emitter.borrow_mut();
        let lines = if let Some(saved) = saved {
            emitter.encoder.encode(&AgentEvent::TakeOpened {
                take: saved.record.id,
                gain: saved.record.gain,
                model: recode_tape::redact::redact_string(&saved.record.model.to_string()).0,
                cwd: safe_cwd.clone(),
                title: saved
                    .record
                    .title
                    .map(|title| recode_tape::redact::redact_string(&title).0),
                resumed: saved.resumed,
            })
        } else if let Some(model) = model {
            emitter
                .encoder
                .start_without_take_with_model(recode_tape::redact::redact_string(model).0)
        } else {
            emitter.encoder.start_without_take()
        };
        emitter.send(lines);
    }
    let live_mode = live_input.is_some();
    let pending: RefCell<VecDeque<_>> = RefCell::new(prompts.iter().cloned().collect());
    let (choice_sender, mut choice_receiver) = mpsc::channel::<ChoiceRequest>(1);
    let (approval_sender, mut approval_receiver) = mpsc::channel::<ApprovalRequest>(1);
    let mut pending_question = None;
    let mut next_question = 0u64;
    let mut idle_announced = false;
    let mut shutdown_after_turn = false;
    let mut run = RunId::new();
    let mut result = Ok(());
    loop {
        if cancel.is_cancelled() {
            break;
        }
        let next = pending.borrow_mut().pop_front();
        let Some((prompt, delivery)) = next else {
            if let Some(input) = &mut live_input {
                if !idle_announced {
                    emitter.borrow_mut().event(AgentEvent::Idle);
                    idle_announced = true;
                }
                tokio::select! {
                    event = input.next() => {
                        if !handle_live(event, &mut emitter.borrow_mut(), &cancel, &mut pending.borrow_mut(), &mut pending_question, false, &mut shutdown_after_turn) {
                            live_input = None;
                        }
                    }
                    _ = cancel.cancelled() => {}
                }
                continue;
            }
            break;
        };
        idle_announced = false;
        if live_mode {
            emitter.borrow_mut().event(AgentEvent::Pending {
                count: u32::try_from(pending.borrow().len()).unwrap_or(u32::MAX),
            });
        }
        if live_mode && let Some(goal) = parse_handoff_command(&prompt) {
            match agent.handoff(goal.as_deref(), &cancel).await {
                Ok(outcome) => {
                    let (take, gain, model_name, title) = match outcome.take {
                        Some(take) => (
                            take.id,
                            take.gain,
                            recode_tape::redact::redact_string(&take.model.to_string()).0,
                            take.title
                                .map(|title| recode_tape::redact::redact_string(&title).0),
                        ),
                        None => (
                            agent.current_take_id(),
                            Gain::Hot,
                            model
                                .map(|m| recode_tape::redact::redact_string(m).0)
                                .unwrap_or_default(),
                            None,
                        ),
                    };
                    emitter.borrow_mut().event(AgentEvent::TakeOpened {
                        take,
                        gain,
                        model: model_name,
                        cwd: safe_cwd.clone(),
                        title,
                        resumed: false,
                    });
                }
                Err(error) => {
                    let safe = recode_tape::redact::redact_string(&error.to_string()).0;
                    emitter.borrow_mut().event(AgentEvent::Notice {
                        level: NoticeLevel::Error,
                        text: format!("Handoff failed: {safe}"),
                    });
                }
            }
            if shutdown_after_turn {
                break;
            }
            continue;
        }
        run = RunId::new();
        emitter
            .borrow_mut()
            .event(AgentEvent::TurnStarted { run: run.clone() });
        let turn = agent.turn_blocks_observed_with_steering(
            prompt,
            (
                |update| match update {
                    // The meter line keeps its `[meter]` tag, so front ends can show it as one.
                    Update::Notice(text) | Update::Meter(text) => {
                        emitter.borrow_mut().event(AgentEvent::Notice {
                            level: NoticeLevel::Info,
                            text: text.to_owned(),
                        });
                    }
                    Update::HelperReport { id, tool, output } => {
                        let mut emitter = emitter.borrow_mut();
                        let Some(output) = redacted_output(output) else {
                            emitter.failed = true;
                            emitter.cancel.cancel();
                            return;
                        };
                        emitter.event(AgentEvent::HelperReport {
                            run: run.clone(),
                            id: id.to_owned(),
                            tool: tool.to_owned(),
                            output,
                        });
                    }
                    _ => {}
                },
                |observation| {
                    let event = match observation {
                        TurnObservation::UserMessage(message) => AgentEvent::UserMessage {
                            message: message.id.clone(),
                            text: message.text(),
                            delivery,
                        },
                        TurnObservation::SteeringMessage(message) => AgentEvent::UserMessage {
                            message: message.id.clone(),
                            text: message.text(),
                            delivery: Delivery::PunchIn,
                        },
                        TurnObservation::TextDelta(delta) => AgentEvent::TextDelta {
                            run: run.clone(),
                            delta: delta.to_owned(),
                        },
                        TurnObservation::ThinkingDelta(delta) => AgentEvent::ThinkingDelta {
                            run: run.clone(),
                            delta: delta.to_owned(),
                        },
                        TurnObservation::ToolCallDraft { call_id, name } => {
                            AgentEvent::ToolCallDraft {
                                run: run.clone(),
                                call_id: call_id.to_owned(),
                                name: name.to_owned(),
                            }
                        }
                        TurnObservation::RequestStarted { step } => AgentEvent::StepStarted {
                            run: run.clone(),
                            step,
                        },
                        TurnObservation::ModelCompleted {
                            usage,
                            context_window,
                            ..
                        } => {
                            let total = match budget.usage() {
                                Ok(total) => reported_total(&total, complete_take_usage),
                                Err(_) => {
                                    let mut emitter = emitter.borrow_mut();
                                    emitter.failed = true;
                                    emitter.cancel.cancel();
                                    return;
                                }
                            };
                            last_meter_total.set(Some(total));
                            AgentEvent::Meter {
                                run: run.clone(),
                                last: usage,
                                total,
                                cost_micro_usd: None,
                                context_used: exact_context_used(&usage),
                                context_window,
                            }
                        }
                        TurnObservation::AssistantMessage(message) => {
                            AgentEvent::AssistantMessage {
                                run: run.clone(),
                                message: message.clone(),
                            }
                        }
                        TurnObservation::ToolStarted { call, effect } => AgentEvent::ToolStarted {
                            run: run.clone(),
                            call: call.clone(),
                            effect,
                        },
                        TurnObservation::ToolFinished {
                            call,
                            output,
                            duration_ms,
                        } => {
                            let Some(mut output) = redacted_output(output) else {
                                let mut emitter = emitter.borrow_mut();
                                emitter.failed = true;
                                emitter.cancel.cancel();
                                return;
                            };
                            if let Some(denial) = output.data.get("_recode_gate_denial_v1") {
                                let details = denial
                                    .get("code")
                                    .and_then(|v| v.as_str())
                                    .zip(denial.get("message").and_then(|v| v.as_str()))
                                    .zip(denial.get("by").and_then(|v| v.as_str()));
                                let Some(((code, message), by)) = details else {
                                    let mut emitter = emitter.borrow_mut();
                                    emitter.failed = true;
                                    emitter.cancel.cancel();
                                    return;
                                };
                                if let Some(unasked) = unasked {
                                    unasked.observe_code(code);
                                }
                                emitter.borrow_mut().event(AgentEvent::Gate {
                                    run: run.clone(),
                                    call_id: call.id.clone(),
                                    verdict: GateVerdict::Blocked {
                                        code: code.to_owned(),
                                        message: message.to_owned(),
                                        by: by.to_owned(),
                                    },
                                });
                                if let Some(data) = output.data.as_object_mut() {
                                    data.remove("_recode_gate_denial_v1");
                                    if data.is_empty() {
                                        output.data = serde_json::Value::Null;
                                    }
                                }
                            }
                            AgentEvent::ToolFinished {
                                run: run.clone(),
                                call_id: call.id.clone(),
                                name: call.name.clone(),
                                output,
                                duration_ms,
                            }
                        }
                        TurnObservation::Bounced {
                            before_tokens,
                            after_tokens,
                        } => AgentEvent::Bounced {
                            before_tokens,
                            after_tokens,
                        },
                        // Written from `Update::HelperReport`, which carries the helper's output.
                        TurnObservation::HelperReport(_) => return,
                    };
                    emitter.borrow_mut().event(event);
                },
                |progress| match progress {
                    TurnProgress::ResponseStarted { step } => {
                        emitter.borrow_mut().event(AgentEvent::Notice {
                            level: NoticeLevel::Info,
                            text: format!("Model response for step {step} is arriving."),
                        });
                    }
                },
            ),
            (
                choice_sender.clone(),
                live_mode.then(|| approval_sender.clone()),
            ),
            || {
                let mut pending = pending.borrow_mut();
                let index = pending
                    .iter()
                    .position(|(_, delivery)| *delivery == Delivery::PunchIn)?;
                let (blocks, _) = pending.remove(index)?;
                emitter.borrow_mut().event(AgentEvent::Pending {
                    count: u32::try_from(pending.len()).unwrap_or(u32::MAX),
                });
                Some(blocks)
            },
            cancel.clone(),
        );
        tokio::pin!(turn);
        let mut cancellation_handled = false;
        result = loop {
            let input_available = live_input.is_some();
            tokio::select! {
                result = &mut turn => break result,
                request = choice_receiver.recv() => {
                    if let Some(request) = request {
                        offer_question(&mut emitter.borrow_mut(), &mut pending_question,
                            QuestionRequest::Choice(request), &run, &mut next_question,
                            input_available, &cancel);
                    }
                }
                request = approval_receiver.recv() => {
                    if let Some(request) = request {
                        offer_question(&mut emitter.borrow_mut(), &mut pending_question,
                            QuestionRequest::Approval(request), &run, &mut next_question,
                            input_available, &cancel);
                    }
                }
                event = async {
                    match &mut live_input {
                        Some(input) => input.next().await,
                        None => std::future::pending().await,
                    }
                }, if input_available => {
                    if !handle_live(event, &mut emitter.borrow_mut(), &cancel, &mut pending.borrow_mut(), &mut pending_question, true, &mut shutdown_after_turn) {
                        live_input = None;
                    }
                }
                _ = cancel.cancelled(), if !cancellation_handled => {
                    cancellation_handled = true;
                    close_question(&mut emitter.borrow_mut(), &mut pending_question, Answer::Unavailable);
                }
            }
        };
        close_question(
            &mut emitter.borrow_mut(),
            &mut pending_question,
            Answer::Unavailable,
        );
        if result.is_err() || cancel.is_cancelled() {
            if live_mode && !pending.borrow().is_empty() {
                let discarded = pending.borrow().len();
                pending.borrow_mut().clear();
                emitter.borrow_mut().event(AgentEvent::Pending { count: 0 });
                emitter.borrow_mut().event(AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: format!(
                        "{discarded} queued messages were not run after the turn stopped"
                    ),
                });
            }
            break;
        }
        emitter.borrow_mut().event(AgentEvent::TurnFinished {
            run: run.clone(),
            stop: StopReason::EndTurn,
        });
        if shutdown_after_turn {
            break;
        }
    }
    *interrupts
        .active
        .lock()
        .map_err(|_| anyhow::anyhow!("interrupt controller unavailable"))? = None;
    let interrupted = cancel.is_cancelled();
    let usage = budget.usage();
    let refused = unasked.and_then(super::permissions::UnaskedRefusals::failure);
    {
        let mut emitter = emitter.borrow_mut();
        if let Ok(usage) = &usage {
            let total = reported_total(usage, complete_take_usage);
            if usage.admitted_requests > 0 && last_meter_total.get() != Some(total) {
                emitter.event(AgentEvent::Meter {
                    run: run.clone(),
                    last: Usage::default(),
                    total,
                    cost_micro_usd: None,
                    context_used: None,
                    context_window: None,
                });
            }
        }
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if emitter.output_failure.is_none() {
            match (&result, &usage, interrupted) {
                (Ok(()), Ok(_), false) => {
                    if let Some(failure) = &refused {
                        emitter.event(AgentEvent::Failed {
                            run: Some(run),
                            code: super::permissions::APPROVAL_UNAVAILABLE.into(),
                            message: failure.clone(),
                            retryable: false,
                        });
                    }
                }
                (Ok(()), Err(error), false) => emitter.event(AgentEvent::Failed {
                    run: Some(run),
                    code: error.code().into(),
                    message: error.to_string(),
                    retryable: false,
                }),
                (Ok(()), _, true) => emitter.event(AgentEvent::Failed {
                    run: Some(run),
                    code: "cancelled".into(),
                    message: "turn interrupted; review any changes before continuing".into(),
                    retryable: false,
                }),
                (Err(error), _, _) => emitter.event(AgentEvent::Failed {
                    run: Some(run),
                    code: if interrupted {
                        "cancelled"
                    } else {
                        error.code()
                    }
                    .into(),
                    message: recode_tape::redact::redact_string(&error.to_string()).0,
                    retryable: false,
                }),
            }
            let lines = emitter.encoder.finish(elapsed);
            emitter.send(lines);
        }
    }
    let mut emitter = emitter.into_inner();
    if emitter.output_failure.is_some() {
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        for line in emitter.output_failure_lines(elapsed) {
            let _ = emitter.sender.send(line).await;
        }
    }
    let output_failed = emitter.failed;
    let exit_code = emitter.encoder.exit_code();
    drop(emitter);
    writer
        .await
        .context("JSON output writer stopped")?
        .context("could not write JSON output")?;
    if output_failed {
        bail!("JSON output was too large, unavailable, or could not keep up; the turn was stopped");
    }
    if exit_code == Some(recode_line::EXIT_USAGE) {
        if let Err(error) = result {
            let safe = recode_tape::redact::redact_string(&error.to_string()).0;
            eprintln!("{}", super::terminal_safe(&safe));
        }
        // The result and writer have completed; this preserves the protocol's usage exit code.
        std::process::exit(recode_line::EXIT_USAGE);
    }
    if interrupted && result.is_ok() {
        bail!("turn interrupted; review any changes before continuing");
    }
    if let Err(error) = result {
        let safe = recode_tape::redact::redact_string(&error.to_string()).0;
        bail!("{}", super::terminal_safe(&safe));
    }
    usage?;
    if let Some(failure) = refused {
        bail!(failure);
    }
    Ok(())
}

/// A tool's output with everything in it redacted, metadata included, since that can hold outside
/// content too. `None` if it could not be redacted safely.
fn redacted_output(output: &ToolOutput) -> Option<ToolOutput> {
    serde_json::to_value(output)
        .map(|value| recode_tape::redact::redact(&value).0)
        .and_then(serde_json::from_value::<ToolOutput>)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_context_requires_every_input_count_without_overflow() {
        let mut usage = Usage {
            input: Some(10),
            cache_read: Some(2),
            cache_write: Some(3),
            ..Usage::default()
        };
        assert_eq!(exact_context_used(&usage), Some(15));
        usage.cache_write = None;
        assert_eq!(exact_context_used(&usage), None);
        usage.input = Some(u64::MAX);
        usage.cache_write = Some(0);
        assert_eq!(exact_context_used(&usage), None);
        usage.input = Some(0);
        usage.cache_read = Some(0);
        assert_eq!(exact_context_used(&usage), Some(0));
    }

    #[test]
    fn a_full_output_queue_stops_the_turn() {
        let cancel = CancellationToken::new();
        let (sender, _receiver) = mpsc::channel(1);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "another line".into(),
        });
        assert!(emitter.failed);
        assert_eq!(emitter.output_failure, Some(OutputFailure::QueueFull));
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn an_oversized_line_stops_the_turn() {
        let cancel = CancellationToken::new();
        let (sender, _receiver) = mpsc::channel(2);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "x".repeat(MAX_LINE_BYTES),
        });
        assert!(emitter.failed);
        assert!(matches!(
            emitter.output_failure,
            Some(OutputFailure::LineTooLarge { .. })
        ));
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn an_oversized_line_still_emits_a_final_result_line() {
        let cancel = CancellationToken::new();
        let (sender, mut receiver) = mpsc::channel(8);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        emitter.event(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "x".repeat(MAX_LINE_BYTES),
        });
        assert!(matches!(
            emitter.output_failure,
            Some(OutputFailure::LineTooLarge { .. })
        ));
        assert!(cancel.is_cancelled());
        emitter.finish_with_output_failure(12);

        let mut drained = Vec::new();
        while let Ok(raw) = receiver.try_recv() {
            drained.push(raw);
        }
        let last = drained.last().expect("expected final result line");
        assert!(last.trim_end_matches('\n').len() <= MAX_LINE_BYTES);
        let value: serde_json::Value = serde_json::from_str(last).expect("valid result JSON");
        assert_eq!(value["type"], "result");
        assert_eq!(value["subtype"], "error_during_execution");
        assert_eq!(value["is_error"], true);
        assert_eq!(value["error_code"], "output_too_large");
        assert_eq!(emitter.encoder.exit_code(), Some(recode_line::EXIT_ERROR));
    }

    #[test]
    fn an_oversized_result_text_is_dropped_on_output_failure() {
        let cancel = CancellationToken::new();
        let (sender, mut receiver) = mpsc::channel(8);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        let run = RunId::new();
        emitter.event(AgentEvent::TurnStarted { run: run.clone() });
        emitter.event(AgentEvent::AssistantMessage {
            run,
            message: recode_core::Message::assistant(vec![Block::text(
                "y".repeat(MAX_LINE_BYTES - 128),
            )]),
        });
        assert!(matches!(
            emitter.output_failure,
            Some(OutputFailure::LineTooLarge { .. })
        ));
        emitter.finish_with_output_failure(25);
        let mut drained = Vec::new();
        while let Ok(raw) = receiver.try_recv() {
            drained.push(raw);
        }
        let last = drained.last().expect("expected final result line");
        assert!(last.trim_end_matches('\n').len() <= MAX_LINE_BYTES);
        let value: serde_json::Value = serde_json::from_str(last).expect("valid result JSON");
        assert_eq!(value["type"], "result");
        assert_eq!(value["error_code"], "output_too_large");
        assert!(value["result"].is_null());
    }

    #[test]
    fn live_read_failure_reports_an_error_and_requests_cancellation() {
        let cancel = CancellationToken::new();
        let (sender, mut receiver) = mpsc::channel(4);
        let mut emitter = Emitter {
            encoder: Encoder::new(EncoderOptions::default(), SessionInfo::default()),
            sender,
            cancel: cancel.clone(),
            failed: false,
            output_failure: None,
        };
        let init = emitter.encoder.start_without_take();
        emitter.send(init);
        let mut pending = VecDeque::new();
        let mut question = None;
        let mut shutdown_after_turn = false;
        assert!(!handle_live(
            Some(LiveEvent::ReadError { number: 2 }),
            &mut emitter,
            &cancel,
            &mut pending,
            &mut question,
            true,
            &mut shutdown_after_turn,
        ));
        assert!(cancel.is_cancelled());
        let _init = receiver.try_recv().unwrap();
        let line = receiver.try_recv().unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["subtype"], "input_error");
        assert_eq!(value["error_code"], "read_failed");
    }
}
