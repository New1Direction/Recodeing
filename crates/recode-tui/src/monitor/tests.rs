use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn sample_view(active_runs: u64, failures: u64) -> MonitorView {
    MonitorView {
        generated_ms: 1000,
        theme_id: "omarchy".into(),
        telemetry: "off (none built in)".into(),
        active_runs,
        active_bots: Some(0),
        open_tool_calls: usize::from(active_runs > 0) as u64,
        total_tool_failures: failures,
        agents: vec![MonitorAgentRow {
            take_id: "tk_1".into(),
            title: "Refactor parser".into(),
            project: "/tmp/repo".into(),
            model: "claude-sonnet-5-5".into(),
            state: if active_runs > 0 {
                "running".into()
            } else {
                "idle".into()
            },
            updated_ms: 999,
            tokens_label: "—".into(),
            cost_label: "—".into(),
            cache_hit_label: "—".into(),
        }],
        bots: Vec::new(),
        recent_tools: vec![MonitorToolRow {
            tool: "shell".into(),
            outcome: if failures > 0 {
                "error".into()
            } else {
                "ok".into()
            },
            duration_ms: Some(120),
            take_id: "tk_1".into(),
            intent_ms: 900,
        }],
        failure_hotspots: if failures > 0 {
            vec![MonitorFailureRow {
                tool: "shell".into(),
                failures,
                total_calls: failures + 1,
                last_failed_ms: 900,
            }]
        } else {
            Vec::new()
        },
        storage: vec![MonitorStorageBucket {
            label: "Worktrees".into(),
            path: "/tmp/repo/.recode/worktrees".into(),
            bytes: 2 * 1024 * 1024,
            truncated: false,
            note: "1 worktree".into(),
        }],
        worktrees: vec![MonitorWorktreeRow {
            name: "thr-1".into(),
            project: "repo".into(),
            branch: "recode/thr-1".into(),
            bytes: 2 * 1024 * 1024,
            truncated: false,
            age_days: Some(3),
            dirty: false,
            merged: true,
        }],
        total_storage_bytes: 2 * 1024 * 1024,
        cost: MonitorCostSummary::default(),
    }
}

#[test]
fn format_bytes_formats_binary_units() {
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.0 KiB");
    assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MiB");
    assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");
}

#[test]
fn waybar_json_reports_idle_active_and_error_states() {
    let idle = render_waybar_json(&sample_view(0, 0));
    assert_eq!(idle["alt"], "idle");
    assert_eq!(idle["class"], json!(["idle"]));
    assert!(idle["text"].as_str().unwrap().contains("idle"));

    let active = render_waybar_json(&sample_view(2, 0));
    assert_eq!(active["alt"], "active");
    assert_eq!(active["class"], json!(["active"]));
    assert!(active["text"].as_str().unwrap().contains("2 active"));

    let err = render_waybar_json(&sample_view(0, 3));
    assert_eq!(err["alt"], "error");
    assert_eq!(err["class"], json!(["idle", "error"]));
    assert!(err["tooltip"].as_str().unwrap().contains("Telemetry: off"));
}

#[test]
fn plain_text_and_tui_backend_render_cleanly() {
    let view = sample_view(1, 2);
    let text = render_plain_text(&view);
    assert!(text.contains("Telemetry: OFF"));
    assert!(text.contains("tok=—"));
    assert!(text.contains("2/3 failed"));
    assert!(text.contains("2.0 MiB"));

    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = ThemePack::builtin_default();
    terminal
        .draw(|frame| draw_monitor(frame, &view, &theme, 0))
        .unwrap();
}

#[test]
fn a_status_bar_gets_a_tiny_cost_without_markup() {
    let mut view = sample_view(1, 0);
    view.cost.total_cost_label = "<$0.0001".into();
    view.cost.recent_1h_cost_label = "<$0.0001".into();
    let bar = render_waybar_json(&view);
    let text = bar["text"].as_str().unwrap();
    assert!(text.ends_with("· under $0.0001"), "{text}");
    assert!(!bar.to_string().contains('<'), "{bar}");
}

#[test]
fn waybar_json_and_tui_surface_spend_and_cache_hit_metrics() {
    let mut view = sample_view(1, 0);
    view.agents[0].cost_label = "$0.1234".into();
    view.agents[0].cache_hit_label = "80%".into();
    view.cost = MonitorCostSummary {
        total_cost_label: "$0.4200".into(),
        recent_1h_cost_label: "$0.1500".into(),
        cache_hit_pct: Some(82),
        cache_hit_label: "82%".into(),
        by_channel: vec![MonitorChannelSpendRow {
            channel: "main".into(),
            calls: 6,
            cost_label: "$0.4000".into(),
            cache_hit_label: "84%".into(),
        }],
    };

    let bar = render_waybar_json(&view);
    let text = bar["text"].as_str().unwrap();
    assert!(text.contains("$0.4200"));
    assert!(text.contains("82% cache"));
    assert!(
        bar["tooltip"]
            .as_str()
            .unwrap()
            .contains("Spend: $0.4200 (1h: $0.1500) | Cache hit: 82%")
    );

    let plain = render_plain_text(&view);
    assert!(plain.contains("Spend: $0.4200 (1h: $0.1500)"));
    assert!(plain.contains("Cache: 82%"));
    assert!(plain.contains("Spend by Channel:"));
    assert!(plain.contains("main"));

    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = ThemePack::builtin_default();
    terminal
        .draw(|frame| draw_monitor(frame, &view, &theme, 0))
        .unwrap();
}

#[test]
fn bots_that_could_not_be_read_are_unknown_and_not_none() {
    let mut view = sample_view(0, 0);
    assert!(render_plain_text(&view).contains("0 agents, 0 bots"));
    view.active_bots = None;
    assert!(render_plain_text(&view).contains("0 agents, unknown bots"));
    let status = render_waybar_json(&view);
    let tooltip = status["tooltip"].as_str().unwrap();
    assert!(tooltip.contains("Bots: unknown active"), "{tooltip}");
}
