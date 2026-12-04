//! Preview the dashboard as the desktop app shows it, in any browser, without building the desktop app.
//!
//! Serves a hub in desktop mode on a temporary database, with a stand-in for the desktop app's operating-system
//! actions (Tailscale reads as "Serve off"; other actions only log). Open the printed address to land signed in on
//! the setup page:
//!
//! ```text
//! cargo run -p relay-hub --example desktop_preview -- [port]
//! ```

use std::sync::Arc;

use relay_hub::{DesktopBackend, DesktopMode, Hub, Settings, Store};
use serde_json::{Map, Value, json};

struct Preview;

impl DesktopBackend for Preview {
    fn info(&self) -> Value {
        json!({
            "version": relay_hub::VERSION,
            "platform": std::env::consts::OS,
            "data_dir": "/home/you/.local/share/io.github.bselleslagh.relayhub",
            "database": "/home/you/.local/share/io.github.bselleslagh.relayhub/relay-hub.sqlite3",
            "time_zone": "Europe/Brussels",
            "system_time_zone": "Europe/Brussels",
            "time_zones": relay_hub::time::zone_names(),
            "mcp_stdio": ["/Applications/Relay Hub.app/Contents/MacOS/relay-desktop", "mcp-stdio"],
        })
    }

    fn tailscale(&self) -> Value {
        json!({
            "installed": true,
            "running": true,
            "logged_in": true,
            "login": "you@example.com",
            "dns_name": "laptop.tail1234.ts.net",
            "https_enabled": true,
            "serve": {"active": false, "https_port": null, "url": null, "target": "http://127.0.0.1:8787", "funnel": false},
            "preferred_port": 8443,
            "conflict": null,
            "suggested_port": 8443,
            "download_url": "https://tailscale.com/download",
        })
    }

    fn enable_serve(&self, https_port: Option<u16>, replace: bool) -> Value {
        println!("enable Serve on {https_port:?} (replace: {replace})");
        json!({
            "ok": false,
            "action": "operator",
            "error": "Tailscale needs your permission before Relay Hub can set up Serve. Run this once in a terminal, then try again.",
            "command": "sudo tailscale set --operator=you",
        })
    }

    fn open_data_folder(&self) -> Result<(), String> {
        println!("open the data folder");
        Ok(())
    }

    fn backup_database(&self) -> Result<String, String> {
        Ok("/home/you/.local/share/io.github.bselleslagh.relayhub/backups/relay-hub.sqlite3".into())
    }

    fn set_timezone(&self, time_zone: &str) -> Result<(), String> {
        println!("time zone {time_zone}");
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        println!("open {url}");
        Ok(())
    }

    fn copy_text(&self, text: &str) -> Result<(), String> {
        println!("copy {text}");
        Ok(())
    }

    fn restart(&self) -> Result<(), String> {
        println!("restart");
        Ok(())
    }

    fn mcp_clients(&self) -> Result<Value, String> {
        Ok(json!({
            "clients": [
                {
                    "id": "claude_desktop",
                    "name": "Claude Desktop",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/Library/Application Support/Claude/claude_desktop_config.json",
                    "auth": "local",
                    "note": "Quit and reopen Claude Desktop after installing. No sign-in or expiry.",
                },
                {
                    "id": "claude_code",
                    "name": "Claude Code",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.claude.json",
                    "auth": "token",
                    "note": "Ready in new Claude Code sessions. Stays authenticated for 1+ year.",
                },
                {
                    "id": "codex",
                    "name": "Codex",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.codex/config.toml",
                    "auth": "token",
                    "note": "Ready in Codex CLI and Codex app. Stays authenticated for 1+ year.",
                },
                {
                    "id": "antigravity",
                    "name": "AntiGravity",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.gemini/config/mcp_config.json",
                    "auth": "token",
                    "note": "Open MCP Servers in AntiGravity to see Relay Hub. Stays authenticated for 1+ year.",
                },
                {
                    "id": "grok_cli",
                    "name": "Grok CLI",
                    "detected": true,
                    "installed": false,
                    "up_to_date": false,
                    "config_path": "~/.grok/config.toml",
                    "auth": "token",
                    "note": "Ready in Grok CLI (~/.grok/config.toml). Stays authenticated for 1+ year.",
                },
            ]
        }))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|port| port.parse().ok())
        .unwrap_or(8799);
    let folder = std::env::temp_dir().join(format!("relay-hub-desktop-preview-{port}"));
    let database = folder.join("hub.sqlite3");
    let mut settings = Settings::new(&database, relay_hub::secrets::token_hex32()?, "Europe/Brussels")?
        .with_public_url(Some(&format!("http://127.0.0.1:{port}")))?;
    settings.port = port;
    let secret = "preview";
    let store = Arc::new(Store::open(&database)?);
    seed_preview(&store, &settings)?;
    let router = Hub::new(settings, store)
        .desktop(
            DesktopMode::new(secret, Arc::new(Preview))
                .with_stdio_command(vec!["relay-desktop".into(), "mcp-stdio".into()]),
        )
        .router();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!(
        "Open http://127.0.0.1:{port}{}",
        DesktopMode::bootstrap_path(secret, Some("#/dashboards"))
    );
    relay_hub::serve(listener, router, relay_hub::cli::shutdown_signal()).await?;
    Ok(())
}

fn call_tool(ctx: &relay_hub::tools::ToolContext, name: &str, args: Value) {
    let map: Map<String, Value> = match args {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if let Err(err) = relay_hub::tools::call(ctx, name, &map) {
        eprintln!("seed {name}: {err}");
    }
}

fn seed_preview(store: &Arc<Store>, settings: &Settings) -> Result<(), Box<dyn std::error::Error>> {
    if !relay_hub::dashboards::list_dashboards(store, true)?.is_empty() {
        return Ok(());
    }
    let (code, _) = store.create_pairing_code("Preview iPhone", 10, relay_hub::store::CodeKind::Device)?;
    let paired = store.redeem_pairing_code(&code, Some("Preview iPhone"))?;
    let (types, _) = relay_hub::ingest::parse_types(&json!({"types": [
        {"id": "HKQuantityTypeIdentifierHeartRateVariabilitySDNN", "kind": "quantity", "title": "HRV", "group": "vitals", "unit": "ms", "aggregation": "discrete"},
        {"id": "HKQuantityTypeIdentifierRestingHeartRate", "kind": "quantity", "title": "Resting Heart Rate", "group": "vitals", "unit": "count/min", "aggregation": "discrete"},
        {"id": "HKQuantityTypeIdentifierBodyMass", "kind": "quantity", "title": "Body Mass", "group": "body", "unit": "kg", "aggregation": "discrete"},
        {"id": "HKCategoryTypeIdentifierSleepAnalysis", "kind": "category", "title": "Sleep", "group": "sleep"},
        {"id": "HKWorkoutTypeIdentifier", "kind": "workout", "title": "Workouts", "group": "workouts"}
    ]}))
    .map_err(|e| e.0)?;
    store.register_types(&types)?;

    let ctx = relay_hub::tools::ToolContext {
        store: store.clone(),
        settings: Arc::new(settings.clone()),
        actor: Some("Claude (Desktop preview)".into()),
    };
    let today = ctx.today();
    let mut daily = Vec::new();
    let mut categories = Vec::new();
    let mut workouts = Vec::new();
    let mut uuid_seq = 1u64;
    let make_uuid = |n: &mut u64| {
        *n += 1;
        format!("00000000-0000-4000-8000-{:012x}", *n)
    };
    for offset in (0..42).rev() {
        let Some(day) = relay_hub::time::add_days(today, -offset) else {
            continue;
        };
        let d = relay_hub::time::format_date(day);
        let hrv = 48.0 + ((offset * 7) % 15) as f64 - 5.0;
        let rhr = 58.0 + ((offset * 3) % 7) as f64 - 2.0;
        daily.push(json!({"type": "HKQuantityTypeIdentifierHeartRateVariabilitySDNN", "date": d, "average": hrv, "minimum": hrv - 8.0, "maximum": hrv + 9.0}));
        daily.push(json!({"type": "HKQuantityTypeIdentifierRestingHeartRate", "date": d, "average": rhr, "minimum": rhr - 2.0, "maximum": rhr + 3.0}));
        if offset % 3 == 0 {
            let wt = 78.6 + (offset as f64) * 0.02 + ((offset % 5) as f64 - 2.0) * 0.15;
            daily.push(json!({"type": "HKQuantityTypeIdentifierBodyMass", "date": d, "average": wt, "minimum": wt, "maximum": wt}));
        }
        if let Some(prev) = relay_hub::time::add_days(day, -1) {
            let pd = relay_hub::time::format_date(prev);
            let bed_h = if offset % 7 == 0 { 23 } else { 22 };
            let bed_m = 15 + (offset * 11) % 40;
            categories.push(json!({"uuid": make_uuid(&mut uuid_seq), "type": "HKCategoryTypeIdentifierSleepAnalysis", "value": 4, "label": "deep", "start": format!("{pd}T{bed_h:02}:{bed_m:02}:00+01:00"), "end": format!("{d}T00:05:00+01:00")}));
            categories.push(json!({"uuid": make_uuid(&mut uuid_seq), "type": "HKCategoryTypeIdentifierSleepAnalysis", "value": 5, "label": "rem", "start": format!("{d}T00:05:00+01:00"), "end": format!("{d}T01:55:00+01:00")}));
            categories.push(json!({"uuid": make_uuid(&mut uuid_seq), "type": "HKCategoryTypeIdentifierSleepAnalysis", "value": 3, "label": "core", "start": format!("{d}T01:55:00+01:00"), "end": format!("{d}T06:00:00+01:00")}));
        }
        if offset % 2 == 0 {
            let km = if offset % 6 == 0 { 16.0 } else { 9.5 };
            let dur = km * 305.0;
            workouts.push(json!({"uuid": make_uuid(&mut uuid_seq), "activity": "running", "start": format!("{d}T07:30:00+01:00"), "end": format!("{d}T08:25:00+01:00"), "duration_s": dur, "distance_m": km * 1000.0, "avg_heart_rate": 149.0}));
        }
    }
    let batch = relay_hub::ingest::parse_batch(
        &json!({"batch_id": "preview-seed", "complete": true, "daily": daily, "categories": categories, "workouts": workouts}),
        settings.zone(),
        &store.types()?,
    )
    .map_err(|e| e.0)?;
    store.ingest(
        &paired.device_id,
        &batch.batch_id,
        &batch.records,
        &batch.deleted,
        &batch.daily,
        0,
        true,
    )?;

    // 1. Sleep & Recovery dashboard
    call_tool(
        &ctx,
        "save_dashboard",
        json!({
            "id": "sleep",
            "position": 0,
            "spec": {
                "schema_version": 1,
                "title": "Sleep & Recovery",
                "subtitle": "Nightly stages, HRV personal range and resting heart rate",
                "icon": "moon",
                "queries": {
                    "stages": {"source": "sleep", "field": "stages", "stacked": true, "window": {"days": 30}},
                    "bedtime": {"source": "sleep", "field": "bedtime_hour", "window": {"days": 30}},
                    "debt": {"source": "sleep", "field": "asleep_min", "window": {"days": 30}, "transforms": [{"kind": "rolling_shortfall", "window": 7, "target": 450}]},
                    "hrv": {"source": "daily_stats", "metric": "heart_rate_variability_sdnn", "window": {"days": 30}},
                    "hrv_band": {"source": "daily_stats", "metric": "heart_rate_variability_sdnn", "window": {"days": 30}, "transforms": [{"kind": "rolling_band", "window": 21}, {"kind": "rolling_avg", "window": 7}]},
                    "rhr_raw": {"source": "daily_stats", "metric": "resting_heart_rate", "window": {"days": 30}, "transforms": [{"kind": "baseline"}]},
                    "rhr_7d": {"source": "daily_stats", "metric": "resting_heart_rate", "window": {"days": 30}, "transforms": [{"kind": "rolling_avg", "window": 7}]}
                },
                "widgets": [
                    {"id": "sleep_brief", "kind": "brief", "title": "AI analysis · Sleep & recovery", "dataset": "sleep_brief", "span": "full"},
                    {"id": "stages_card", "kind": "series_chart", "title": "Sleep stages", "subtitle": "Deep, REM & Light · 7h30 target", "y_axis": {"format": "duration_min", "min": 0, "max": 540}, "layers": [{"kind": "stacked_bars", "query": "stages"}, {"kind": "reference_line", "value": 450, "label": "7h30 target"}]},
                    {"id": "debt_card", "kind": "series_chart", "title": "Sleep debt", "subtitle": "Rolling 7 nights vs 7h30 target", "y_axis": {"format": "duration_min"}, "layers": [{"kind": "bars", "query": "debt", "tone": "good", "thresholds": [{"above": 180, "tone": "alert"}, {"above": 90, "tone": "warn"}]}, {"kind": "reference_line", "value": 180, "label": "3h"}]},
                    {"id": "hrv_card", "kind": "series_chart", "title": "HRV normal range", "subtitle": "ms · 7-day average & personal band", "layers": [{"kind": "band", "query": "hrv_band", "label": "Normal range", "tone": "good"}, {"kind": "scatter", "query": "hrv", "label": "Night", "tone": "muted"}, {"kind": "line", "query": "hrv_band", "label": "7-day avg", "tone": "blue"}]},
                    {"id": "rhr_card", "kind": "series_chart", "title": "Resting heart rate", "subtitle": "bpm · lower is better", "layers": [{"kind": "deviation", "query": "rhr_raw", "label": "Night vs avg", "tone": "blue"}, {"kind": "line", "query": "rhr_7d", "label": "7-day avg", "tone": "accent"}, {"kind": "reference_line", "query": "rhr_raw", "label": "Baseline"}]},
                    {"id": "bedtime_card", "kind": "series_chart", "title": "Lights-out time", "subtitle": "Target 22:30", "y_axis": {"format": "clock_hour", "min": 21, "max": 26}, "layers": [{"kind": "scatter", "query": "bedtime", "label": "Night", "tone": "blue"}, {"kind": "reference_line", "value": 22.5, "label": "22:30 target"}]},
                    {"id": "journal_tbl", "kind": "table", "title": "What your journal says", "subtitle": "Morning-after impact, yes vs no days", "dataset": "journal_corr", "span": "full"}
                ]
            }
        }),
    );
    call_tool(
        &ctx,
        "publish_dashboard_data",
        json!({
            "dashboard_id": "sleep",
            "key": "sleep_brief",
            "kind": "brief",
            "payload": {
                "status": "good",
                "headline": "HRV sits solidly inside your personal band; holding bedtime before 22:30 keeps sleep debt low.",
                "bullets": [
                    "7-day HRV averages 51 ms with resting HR steady around 59 bpm.",
                    "Deep + REM sleep stays consistent on weeknights when lights-out is before 22:30."
                ],
                "next_step": "Keep weeknight lights-out at 22:20 to stay under 1h rolling sleep debt.",
                "links": [
                    {"label": "Sleep stages", "widget_id": "stages_card"},
                    {"label": "HRV range", "widget_id": "hrv_card"},
                    {"label": "Journal", "widget_id": "journal_tbl"}
                ]
            }
        }),
    );
    call_tool(
        &ctx,
        "publish_dashboard_data",
        json!({
            "dashboard_id": "sleep",
            "key": "journal_corr",
            "kind": "table",
            "payload": {
                "columns": [
                    {"key": "habit", "label": "Behaviour", "align": "left"},
                    {"key": "days", "label": "Days Yes / No", "align": "right"},
                    {"key": "hrv", "label": "HRV", "align": "right"},
                    {"key": "rhr", "label": "Resting HR", "align": "right"},
                    {"key": "sleep", "label": "Sleep", "align": "right"}
                ],
                "rows": [
                    {"cells": [{"text": "Used a sauna?"}, {"text": "18 / 24"}, {"text": "+6 ms", "tone": "good"}, {"text": "-4.1 bpm", "tone": "good"}, {"text": "+22 min", "tone": "good"}]},
                    {"cells": [{"text": "Alcoholic drinks?"}, {"text": "9 / 33"}, {"text": "-11 ms", "tone": "alert"}, {"text": "+7.8 bpm", "tone": "alert"}, {"text": "-46 min", "tone": "alert"}]},
                    {"cells": [{"text": "Late meal before bed?"}, {"text": "11 / 31"}, {"text": "-8 ms", "tone": "alert"}, {"text": "+5.4 bpm", "tone": "alert"}, {"text": "-24 min", "tone": "alert"}]}
                ]
            }
        }),
    );

    // 2. Strength Training dashboard + custom lift_sets tracker
    call_tool(
        &ctx,
        "save_tracker",
        json!({
            "id": "lift_sets",
            "title": "Lifting Sets",
            "description": "Working sets by exercise and muscle group",
            "fields": [
                {"name": "exercise", "type": "text", "required": true},
                {"name": "muscle_group", "type": "text"},
                {"name": "split", "type": "text"},
                {"name": "load_kg", "type": "number", "unit": "kg", "required": true},
                {"name": "reps", "type": "integer", "required": true},
                {"name": "is_warmup", "type": "boolean"}
            ]
        }),
    );
    let mut set_records = Vec::new();
    for week in 0..6 {
        let Some(day) = relay_hub::time::add_days(today, -(week * 7 + 1)) else {
            continue;
        };
        let d = relay_hub::time::format_date(day);
        let prog = (5 - week) as f64;
        set_records.push(json!({"date": d, "values": {"exercise": "Iso-Lateral Low Row", "muscle_group": "lats", "split": "Pull", "load_kg": 95.0 + prog * 2.5, "reps": 10, "is_warmup": false}}));
        set_records.push(json!({"date": d, "values": {"exercise": "Leg Press", "muscle_group": "quads", "split": "Legs", "load_kg": 130.0 + prog * 4.0, "reps": 12, "is_warmup": false}}));
        set_records.push(json!({"date": d, "values": {"exercise": "Incline DB Press", "muscle_group": "chest", "split": "Push", "load_kg": 34.0 + prog * 1.5, "reps": 10, "is_warmup": false}}));
        set_records.push(json!({"date": d, "values": {"exercise": "Bulgarian Split Squat", "muscle_group": "glutes", "split": "Legs", "load_kg": 18.0 + prog * 1.0, "reps": 10, "is_warmup": false}}));
    }
    call_tool(
        &ctx,
        "write_tracker_records",
        json!({"tracker_id": "lift_sets", "records": set_records}),
    );
    call_tool(
        &ctx,
        "save_dashboard",
        json!({
            "id": "training",
            "position": 1,
            "spec": {
                "schema_version": 1,
                "title": "Strength Training",
                "subtitle": "Weekly sets, volume load and estimated 1RM progressions",
                "icon": "dumbbell",
                "queries": {
                    "push_sets": {"source": "tracker", "tracker": "lift_sets", "where": {"split": "Push", "is_warmup": false}, "field": "count", "reduce": "sum", "window": {"days": 7}},
                    "pull_sets": {"source": "tracker", "tracker": "lift_sets", "where": {"split": "Pull", "is_warmup": false}, "field": "count", "reduce": "sum", "window": {"days": 7}},
                    "legs_sets": {"source": "tracker", "tracker": "lift_sets", "where": {"split": "Legs", "is_warmup": false}, "field": "count", "reduce": "sum", "window": {"days": 7}},
                    "weekly_vol": {"source": "tracker", "tracker": "lift_sets", "where": {"is_warmup": false}, "field": "volume", "reduce": "sum", "bucket": "week", "window": {"calendar": "week", "count": 8}},
                    "by_muscle": {"source": "tracker", "tracker": "lift_sets", "where": {"is_warmup": false}, "field": "count", "reduce": "sum", "group_by": "muscle_group", "group_category_field": "split", "window": {"days": 42}},
                    "main_lifts": {"source": "tracker", "tracker": "lift_sets", "where": {"is_warmup": false}, "field": "e1rm", "reduce": "max", "group_by": "exercise", "bucket": "day", "window": {"days": 56}}
                },
                "widgets": [
                    {"id": "push_p", "kind": "progress", "title": "Push", "query": "push_sets", "target": {"value": 6, "unit": "sets"}, "span": "third"},
                    {"id": "pull_p", "kind": "progress", "title": "Pull", "query": "pull_sets", "target": {"value": 6, "unit": "sets"}, "span": "third"},
                    {"id": "legs_p", "kind": "progress", "title": "Legs", "query": "legs_sets", "target": {"value": 6, "unit": "sets"}, "span": "third"},
                    {"id": "vol_chart", "kind": "series_chart", "title": "Weekly volume", "subtitle": "kg × reps, warm-ups excluded", "layers": [{"kind": "bars", "query": "weekly_vol", "label": "Volume", "tone": "blue"}]},
                    {"id": "muscle_bars", "kind": "horizontal_bar", "title": "Hard sets by muscle", "subtitle": "Last 6 weeks", "query": "by_muscle", "target": 6, "target_label": "6 set target", "group_tones": {"Push": "blue", "Pull": "coral", "Legs": "good"}},
                    {"id": "lifts_spark", "kind": "sparkline_grid", "title": "Main lifts", "subtitle": "Estimated 1RM per session (kg)", "query": "main_lifts", "span": "full"}
                ]
            }
        }),
    );

    // 3. Marathon Build dashboard
    call_tool(
        &ctx,
        "save_dashboard",
        json!({
            "id": "marathon",
            "position": 2,
            "spec": {
                "schema_version": 1,
                "title": "Marathon Build",
                "subtitle": "Weekly mileage, training load ACWR and race countdown",
                "icon": "run",
                "queries": {
                    "this_week_km": {"source": "workouts", "where": {"activity": "running"}, "field": "distance_m", "reduce": "sum", "window": {"calendar": "week", "count": 1}, "display_unit": "km"},
                    "weekly_km": {"source": "workouts", "where": {"activity": "running"}, "field": "distance_m", "reduce": "sum", "bucket": "week", "window": {"calendar": "week", "count": 8}, "display_unit": "km"},
                    "run_load": {"source": "workouts", "where": {"activity": "running"}, "field": "distance_m", "reduce": "sum", "bucket": "day", "window": {"days": 42}, "transforms": [{"kind": "acwr", "acute": 7, "chronic": 28}]},
                    "recent_runs": {"source": "workouts", "where": {"activity": "running"}, "mode": "rows", "window": {"days": 21}, "limit": 8}
                },
                "widgets": [
                    {"id": "wk_goal", "kind": "progress", "title": "Running this week", "query": "this_week_km", "target": {"value": 45, "unit": "km"}, "display_unit": "km"},
                    {"id": "race_cd", "kind": "countdown", "title": "Spring Marathon", "date": "2027-04-18", "caption": "Target: sub-3:20 · aerobic base phase"},
                    {"id": "wk_chart", "kind": "series_chart", "title": "Weekly running distance", "layers": [{"kind": "bars", "query": "weekly_km", "label": "km", "tone": "accent"}, {"kind": "reference_line", "value": 45, "label": "45 km target"}]},
                    {"id": "acwr_chart", "kind": "series_chart", "title": "Training load (ACWR)", "subtitle": "7-day vs 28-day ratio · sweet spot 0.8–1.3", "y_axis": {"min": 0, "max": 2}, "layers": [{"kind": "static_band", "min": 0.8, "max": 1.3, "label": "Sweet spot 0.8–1.3", "tone": "good"}, {"kind": "line", "query": "run_load", "label": "Run load", "tone": "blue"}]},
                    {"id": "runs_tbl", "kind": "table", "title": "Recent runs", "query": "recent_runs", "span": "full", "columns": [
                        {"key": "date", "label": "Day", "align": "left"},
                        {"key": "distance_km", "label": "Distance (km)", "align": "right"},
                        {"key": "duration_min", "label": "Minutes", "align": "right"},
                        {"key": "pace_min_per_km", "label": "Pace", "align": "right"},
                        {"key": "avg_heart_rate", "label": "Avg HR", "align": "right"}
                    ]}
                ]
            }
        }),
    );

    Ok(())
}
