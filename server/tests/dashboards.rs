mod common;

use axum::http::StatusCode;
use common::{Env, TestResult, uid, upload};
use relay_hub::ingest::parse_types;
use relay_hub::store::{AGENT_SCHEMA, HEALTH_SCHEMA, SCHEMA, SCHEMA_VERSION, Store, WEB_SCHEMA};
use serde_json::json;

#[test]
fn schema_v4_migrates_cleanly_to_v5() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("v4.sqlite3");
    {
        let conn = rusqlite::Connection::open(&db)?;
        conn.execute_batch(&format!(
            "{SCHEMA} {HEALTH_SCHEMA} {WEB_SCHEMA} {AGENT_SCHEMA} PRAGMA user_version = 4;"
        ))?;
    }
    let store = Store::open(&db)?;
    let version: i64 = store.read(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
    assert_eq!(version, SCHEMA_VERSION);
    let tables: i64 = store.read(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('dashboards','dashboard_revisions','trackers','tracker_records','dashboard_datasets')",
            [],
            |r| r.get(0),
        )
    })?;
    assert_eq!(tables, 5);
    Ok(())
}

#[test]
fn marathon_dashboard_aggregates_live_workouts_and_reports_missing_distance() -> TestResult {
    let env = Env::new();
    let (device_id, _) = env.pair(Some("iPhone"));
    let (types, _) = parse_types(&json!({"types": [{
        "id": "HKWorkoutTypeIdentifier",
        "kind": "workout",
        "title": "Workouts",
        "group": "workouts"
    }]}))
    .map_err(|e| e.0)?;
    env.store.register_types(&types)?;
    // Env clock starts on 2026-10-21 (Wednesday). Upload 4 runs this week, one missing distance.
    upload(
        &env.store,
        &device_id,
        json!({
            "batch_id": "runs-1",
            "complete": true,
            "workouts": [
                {"uuid": uid(1), "activity": "running", "start": "2026-10-19T07:00:00+02:00", "end": "2026-10-19T07:50:00+02:00", "duration_s": 3000.0, "distance_m": 10000.0, "avg_heart_rate": 148.0},
                {"uuid": uid(2), "activity": "running", "start": "2026-10-20T07:00:00+02:00", "end": "2026-10-20T08:00:00+02:00", "duration_s": 3600.0, "distance_m": 12000.0, "avg_heart_rate": 152.0},
                {"uuid": uid(3), "activity": "running", "start": "2026-10-21T07:00:00+02:00", "end": "2026-10-21T07:45:00+02:00", "duration_s": 2700.0, "distance_m": 10000.0, "avg_heart_rate": 156.0},
                {"uuid": uid(4), "activity": "running", "start": "2026-10-21T17:00:00+02:00", "end": "2026-10-21T17:30:00+02:00", "duration_s": 1800.0, "distance_m": null, "avg_heart_rate": 140.0}
            ]
        }),
    );

    let spec = json!({
        "schema_version": 1,
        "title": "Marathon Build",
        "subtitle": "Weekly volume & pace",
        "icon": "run",
        "week_starts_on": "monday",
        "queries": {
            "this_week_km": {
                "source": "workouts",
                "where": {"activity": "running"},
                "field": "distance_m",
                "reduce": "sum",
                "window": {"calendar": "week", "count": 1},
                "display_unit": "km"
            },
            "pace": {
                "source": "workouts",
                "where": {"activity": "running"},
                "field": "pace_s_per_km",
                "window": {"calendar": "week", "count": 1},
                "display_unit": "min/km"
            },
            "weekly_km": {
                "source": "workouts",
                "where": {"activity": "running"},
                "field": "distance_m",
                "reduce": "sum",
                "bucket": "week",
                "window": {"calendar": "week", "count": 8},
                "display_unit": "km"
            }
        },
        "widgets": [
            {
                "id": "weekly_goal",
                "kind": "progress",
                "title": "Running this week",
                "query": "this_week_km",
                "target": {"value": 45, "unit": "km", "direction": "at_least"},
                "display_unit": "km"
            },
            {
                "id": "pace_kpi",
                "kind": "kpi_grid",
                "title": "Average pace",
                "items": [{"label": "Distance-weighted pace", "query": "pace", "format": "pace_min_per_km"}]
            },
            {
                "id": "volume_chart",
                "kind": "series_chart",
                "title": "Weekly distance",
                "layers": [{"kind": "bars", "query": "weekly_km", "label": "km", "tone": "accent"}]
            },
            {
                "id": "race_day",
                "kind": "countdown",
                "title": "Spring Marathon",
                "date": "2026-11-20"
            }
        ]
    });

    // Dry-run preview must not persist anything.
    let preview = env.call("preview_dashboard", json!({"spec": spec, "include_snapshot": true}))?;
    assert_eq!(preview["valid"], true);
    assert_eq!(env.call("list_dashboards", json!({}))?["dashboards"], json!([]));

    let snap = &preview["snapshot"];
    let goal = &snap["widgets"][0];
    assert_eq!(goal["data"]["value"], json!(32.0));
    assert_eq!(goal["coverage"], json!("3 of 4 records"));
    let pace = &snap["widgets"][1];
    // (3000 + 3600 + 2700) / 32 km = 9300 / 32 = 290.625 s/km = 4:51 /km
    assert_eq!(pace["data"]["items"][0]["formatted"], json!("4:51 /km"));
    let countdown = &snap["widgets"][3];
    assert_eq!(countdown["data"]["days_remaining"], json!(30));
    Ok(())
}

#[test]
fn strength_tracker_and_dashboard_crud_with_revisions() -> TestResult {
    let env = Env::new();

    // 1. Define a custom lift_sets tracker.
    let tracker = env.call(
        "save_tracker",
        json!({
            "id": "lift_sets",
            "title": "Lifting Sets",
            "description": "Working sets imported from Hevy or logged by assistant",
            "fields": [
                {"name": "exercise", "type": "text", "required": true},
                {"name": "muscle_group", "type": "text"},
                {"name": "split", "type": "text"},
                {"name": "load_kg", "type": "number", "unit": "kg", "required": true},
                {"name": "reps", "type": "integer", "required": true},
                {"name": "is_warmup", "type": "boolean"}
            ]
        }),
    )?;
    assert_eq!(tracker["id"], "lift_sets");

    // 2. Write sets with idempotency key.
    let write1 = env.call(
        "write_tracker_records",
        json!({
            "tracker_id": "lift_sets",
            "records": [
                {"date": "2026-10-14", "idempotency_key": "s1", "values": {"exercise": "Iso-Lateral Low Row", "muscle_group": "lats", "split": "Pull", "load_kg": 100.0, "reps": 10, "is_warmup": false}},
                {"date": "2026-10-21", "idempotency_key": "s2", "values": {"exercise": "Iso-Lateral Low Row", "muscle_group": "lats", "split": "Pull", "load_kg": 105.0, "reps": 10, "is_warmup": false}},
                {"date": "2026-10-21", "idempotency_key": "s3", "values": {"exercise": "Leg Press", "muscle_group": "quads", "split": "Legs", "load_kg": 140.0, "reps": 12, "is_warmup": false}}
            ]
        }),
    )?;
    assert_eq!(write1["written"], 3);

    // Retry with same idempotency key succeeds without duplicating.
    let write_retry = env.call(
        "write_tracker_records",
        json!({
            "tracker_id": "lift_sets",
            "records": [
                {"date": "2026-10-14", "idempotency_key": "s1", "values": {"exercise": "Iso-Lateral Low Row", "muscle_group": "lats", "split": "Pull", "load_kg": 100.0, "reps": 10, "is_warmup": false}}
            ]
        }),
    )?;
    assert_eq!(write_retry["ids"][0], write1["ids"][0]);

    // 3. Save dashboard + publish AI coaching brief.
    let spec = json!({
        "schema_version": 1,
        "title": "Strength Training",
        "icon": "dumbbell",
        "queries": {
            "pull_sets": {"source": "tracker", "tracker": "lift_sets", "where": {"split": "Pull", "is_warmup": false}, "field": "count", "reduce": "sum", "window": {"days": 7}},
            "by_muscle": {"source": "tracker", "tracker": "lift_sets", "where": {"is_warmup": false}, "field": "count", "reduce": "sum", "group_by": "muscle_group", "group_category_field": "split", "window": {"days": 28}},
            "main_lifts": {"source": "tracker", "tracker": "lift_sets", "where": {"is_warmup": false}, "field": "e1rm", "reduce": "max", "group_by": "exercise", "bucket": "day", "window": {"days": 60}}
        },
        "widgets": [
            {"id": "brief", "kind": "brief", "title": "AI analysis · Training", "dataset": "training_brief"},
            {"id": "pull_goal", "kind": "progress", "title": "Pull", "query": "pull_sets", "target": {"value": 12, "unit": "sets"}, "span": "third"},
            {"id": "muscles", "kind": "horizontal_bar", "title": "Hard sets by muscle", "query": "by_muscle", "target": 6, "group_tones": {"Pull": "coral", "Legs": "good"}},
            {"id": "lifts", "kind": "sparkline_grid", "title": "Main lifts", "query": "main_lifts"}
        ]
    });
    let saved = env.call(
        "save_dashboard",
        json!({"id": "training", "spec": spec, "idempotency_key": "dash-1"}),
    )?;
    assert_eq!(saved["revision"], 1);

    env.call(
        "publish_dashboard_data",
        json!({
            "dashboard_id": "training",
            "key": "training_brief",
            "kind": "brief",
            "payload": {
                "status": "watch",
                "headline": "Strength is climbing on rows (+5% e1RM).",
                "bullets": ["Iso-Lateral Low Row hit 140.0 kg estimated 1RM."],
                "next_step": "Hit 4 sessions this week."
            }
        }),
    )?;

    let evaluated = env.call("evaluate_dashboard", json!({"id": "training"}))?;
    assert_eq!(
        evaluated["widgets"][0]["data"]["headline"],
        "Strength is climbing on rows (+5% e1RM)."
    );
    assert_eq!(evaluated["widgets"][0]["data"]["actor"], "Test agent");
    assert_eq!(evaluated["widgets"][1]["data"]["value"], json!(1.0));
    assert_eq!(
        evaluated["widgets"][2]["data"]["items"].as_array().map(Vec::len),
        Some(2)
    );
    // Iso-Lateral Low Row: 100*(1+10/30)=133.33 -> 105*(1+10/30)=140.0 (+5.0%)
    let lift_items = evaluated["widgets"][3]["data"]["items"]
        .as_array()
        .ok_or("missing lift items")?;
    let low_row = lift_items
        .iter()
        .find(|i| i["title"] == "Iso-Lateral Low Row")
        .ok_or("missing low row")?;
    assert_eq!(low_row["latest"], json!(140.0));

    // 4. Patch with optimistic locking, delete & restore.
    let patched = env.call(
        "patch_dashboard",
        json!({
            "id": "training",
            "expected_revision": 1,
            "operations": [{"op": "set_title", "title": "Hypertrophy Block"}]
        }),
    )?;
    assert_eq!(patched["revision"], 2);
    assert_eq!(patched["title"], "Hypertrophy Block");

    // Stale expected_revision fails.
    assert!(
        env.call(
            "patch_dashboard",
            json!({"id": "training", "expected_revision": 1, "operations": [{"op": "set_title", "title": "Stale"}]})
        )
        .is_err()
    );

    let deleted = env.call("delete_dashboard", json!({"id": "training", "expected_revision": 2}))?;
    assert_eq!(deleted["archived"], true);
    assert_eq!(env.call("list_dashboards", json!({}))?["dashboards"], json!([]));

    let restored = env.call("restore_dashboard", json!({"id": "training", "from_revision": 1}))?;
    assert_eq!(restored["title"], "Strength Training");
    assert_eq!(
        env.call("list_dashboards", json!({}))?["dashboards"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    Ok(())
}

#[tokio::test]
async fn device_api_serves_dashboards_with_etag_and_web_serves_dashboards_js() -> TestResult {
    let env = Env::new();
    let (_, token) = env.pair(Some("iPhone"));
    env.call(
        "save_dashboard",
        json!({
            "id": "overview",
            "spec": {
                "schema_version": 1,
                "title": "Overview",
                "widgets": [{"id": "cd", "kind": "countdown", "title": "Race", "date": "2026-12-01"}]
            }
        }),
    )?;

    let mut client = env.client("http://127.0.0.1:8787");
    let auth = format!("Bearer {token}");

    // Unauthenticated device dashboard access is refused.
    let unauth = client.get("/v1/dashboards").await;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    // /v1/device advertises capabilities & dashboards_revision.
    let status = client.get_with("/v1/device", &[("authorization", &auth)]).await;
    assert_eq!(status.status, StatusCode::OK);
    let status_json = status.json();
    assert_eq!(status_json["capabilities"], json!(["dashboards"]));
    assert!(
        status_json["dashboards_revision"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    // /v1/dashboards lists active dashboards.
    let list = client.get_with("/v1/dashboards", &[("authorization", &auth)]).await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.json()["dashboards"][0]["id"], "overview");

    // /v1/dashboards/{id} returns snapshot + ETag, and honours If-None-Match -> 304.
    let first = client
        .get_with("/v1/dashboards/overview", &[("authorization", &auth)])
        .await;
    assert_eq!(first.status, StatusCode::OK);
    let etag = first.header("etag");
    assert!(!etag.is_empty());
    let snap = first.json();
    assert_eq!(snap["title"], "Overview");
    assert_eq!(snap["widgets"][0]["data"]["days_remaining"], json!(41));

    let cached = client
        .get_with(
            "/v1/dashboards/overview",
            &[("authorization", &auth), ("if-none-match", &etag)],
        )
        .await;
    assert_eq!(cached.status, StatusCode::NOT_MODIFIED);

    // Web UI serves dashboards.js with strict CSP.
    let js = client.get("/web/dashboards.js").await;
    assert_eq!(js.status, StatusCode::OK);
    assert!(js.header("content-type").contains("javascript"));
    assert!(js.header("content-security-policy").contains("script-src 'self'"));
    Ok(())
}

#[test]
fn sleep_transforms_and_hrv_bands_evaluate_cleanly() -> TestResult {
    let env = Env::new();
    let (device_id, _) = env.pair(Some("iPhone"));
    let (types, _) = parse_types(&json!({"types": [
        {"id": "HKQuantityTypeIdentifierHeartRateVariabilitySDNN", "kind": "quantity", "title": "HRV", "group": "vitals", "unit": "ms", "aggregation": "discrete"},
        {"id": "HKCategoryTypeIdentifierSleepAnalysis", "kind": "category", "title": "Sleep", "group": "sleep"}
    ]}))
    .map_err(|e| e.0)?;
    env.store.register_types(&types)?;

    let mut daily = Vec::new();
    for day in 1..=21 {
        let d = format!("2026-10-{day:02}");
        daily.push(json!({
            "type": "HKQuantityTypeIdentifierHeartRateVariabilitySDNN",
            "date": d,
            "average": 45.0 + (day % 5) as f64 * 3.0,
            "minimum": 38.0,
            "maximum": 62.0
        }));
    }
    upload(
        &env.store,
        &device_id,
        json!({
            "batch_id": "hrv-sleep-1",
            "complete": true,
            "daily": daily,
            "categories": [
                {"uuid": uid(11), "type": "HKCategoryTypeIdentifierSleepAnalysis", "value": 4, "label": "deep", "start": "2026-10-20T23:00:00+02:00", "end": "2026-10-21T00:30:00+02:00"},
                {"uuid": uid(12), "type": "HKCategoryTypeIdentifierSleepAnalysis", "value": 5, "label": "rem", "start": "2026-10-21T00:30:00+02:00", "end": "2026-10-21T02:15:00+02:00"},
                {"uuid": uid(13), "type": "HKCategoryTypeIdentifierSleepAnalysis", "value": 3, "label": "core", "start": "2026-10-21T02:15:00+02:00", "end": "2026-10-21T06:15:00+02:00"}
            ]
        }),
    );

    let spec = json!({
        "schema_version": 1,
        "title": "Sleep & Recovery",
        "icon": "moon",
        "queries": {
            "sleep_stages": {"source": "sleep", "field": "stages", "stacked": true, "window": {"days": 7}},
            "bedtime": {"source": "sleep", "field": "bedtime_hour", "window": {"days": 7}},
            "sleep_debt": {"source": "sleep", "field": "asleep_min", "window": {"days": 7}, "transforms": [{"kind": "rolling_shortfall", "window": 7, "target": 450}]},
            "hrv_avg": {"source": "daily_stats", "metric": "heart_rate_variability_sdnn", "window": {"days": 21}, "transforms": [{"kind": "rolling_band", "window": 14}, {"kind": "rolling_avg", "window": 7}]}
        },
        "widgets": [
            {"id": "stages", "kind": "series_chart", "title": "Sleep", "layers": [{"kind": "stacked_bars", "query": "sleep_stages"}, {"kind": "reference_line", "value": 450, "label": "7h30"}]},
            {"id": "bed", "kind": "series_chart", "title": "Lights-out", "y_axis": {"format": "clock_hour"}, "layers": [{"kind": "scatter", "query": "bedtime"}]},
            {"id": "debt", "kind": "series_chart", "title": "Sleep debt", "layers": [{"kind": "bars", "query": "sleep_debt"}]},
            {"id": "hrv", "kind": "series_chart", "title": "HRV range", "layers": [{"kind": "band", "query": "hrv_avg", "tone": "good"}, {"kind": "line", "query": "hrv_avg", "tone": "blue"}]}
        ]
    });
    let res = env.call("preview_dashboard", json!({"spec": spec, "include_snapshot": true}))?;
    let widgets = res["snapshot"]["widgets"].as_array().ok_or("missing widgets")?;
    assert_eq!(widgets[0]["status"], "ok");
    // 23:00 bedtime -> 23.0
    let bed_pts = widgets[1]["data"]["layers"][0]["points"].as_array().ok_or("bed pts")?;
    assert_eq!(bed_pts.last().and_then(|p| p["value"].as_f64()), Some(23.0));
    // 435 min asleep vs 450 target -> 15 min shortfall
    let debt_pts = widgets[2]["data"]["layers"][0]["points"].as_array().ok_or("debt pts")?;
    assert_eq!(debt_pts.last().and_then(|p| p["value"].as_f64()), Some(15.0));
    // HRV rolling band populated on latest point
    let hrv_pts = widgets[3]["data"]["layers"][0]["points"].as_array().ok_or("hrv pts")?;
    assert!(hrv_pts.last().and_then(|p| p["low"].as_f64()).is_some());
    assert!(hrv_pts.last().and_then(|p| p["high"].as_f64()).is_some());
    Ok(())
}
