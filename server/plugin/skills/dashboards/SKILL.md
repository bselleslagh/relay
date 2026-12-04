---
name: dashboards
description: Use when the user asks to create, edit, organize, or refresh custom health, fitness, sleep, strength, marathon, or coaching dashboards in Relay Hub, or wants to track custom data (lifting sets, training plans, race goals, daily habits) that synced health data does not store. Builds declarative dashboards that render automatically in both the Relay Desktop app and the Relay iPhone app.
---

# Creating custom dashboards in Relay Hub

Relay Hub evaluates declarative JSON dashboard specs into live snapshots rendered identically in the **Relay Desktop app / web UI** and the **Relay iPhone app** (native SwiftUI + Swift Charts). Once saved, live-query widgets refresh automatically whenever the iPhone syncs—even when no AI agent is running.

## Authoring workflow (always follow this order)

1. **Discover before drafting:**
   - Call `get_sync_status` and `list_data_types` to see which health data types exist, their units, and their date spans.
   - Call `get_dashboard_capabilities` to see supported widget kinds, query sources, transforms, observed workout activities, and existing custom trackers.
   - Call `list_dashboards` so you extend or refine existing boards instead of creating duplicates.
2. **Choose the right data layer:**
   - **Live Hub Queries (`queries`):** Use for any metric that should stay fresh automatically on iPhone sync (`daily_stats`, `samples`, `workouts`, `sleep`, `nutrition`, `tracker`).
   - **Custom Trackers (`save_tracker` + `write_tracker_records`):** Use when the user wants to track structured data synced health metrics do not hold—such as gym sets/reps/weights (`lift_sets`), weekly running plans (`running_plan`), race milestones, or daily habits/journal entries (`daily_journal`). Never fabricate historical sets, targets, or race dates; ask the user or import from their logs.
   - **Published Datasets & AI Briefs (`publish_dashboard_data`):** Use for narrative coaching briefs (`brief` widget), lagged journal yes/no correlations (`table`), cohort levers (`comparison_bar`), or complex cross-source analytics (such as fractional secondary-muscle credit or readiness adherence). These carry `computed_at` and your authenticated actor name and can be refreshed anytime or via a scheduled task.
3. **Preview before saving:**
   - Always call `preview_dashboard` with your draft `spec` (or `id` + `operations`) first.
   - Inspect per-widget `status`, `coverage`, and `warnings` (for example, runs missing distance or empty date ranges). Fix field-path validation errors or narrow sparse queries before saving.
4. **Save & share the link:**
   - Call `save_dashboard` (or `patch_dashboard` for incremental edits using `expected_revision` from `get_dashboard`).
   - Return the dashboard `url` returned by `save_dashboard` and summarize what each card shows plus any data gaps.

## Widget & chart craft

Keep each dashboard focused on **one clear theme** (e.g., `sleep`, `training`, `marathon`, `coach`, `activity`) with **1 optional AI brief + 4–7 well-chosen cards**. Use semantic tones (`accent`, `good`, `warn`, `alert`, `muted`, `blue`, `purple`, `coral`) rather than raw hex colors so boards look native in Relay’s smoky-teal glass interface on both Desktop and iPhone.

| Goal / metric | Recommended widget & layers |
|---|---|
| Weekly AI coaching summary | `brief` (`span: "full"`, `dataset: "<key>"`) — `status` (`good`/`watch`/`alert`), `headline`, 3–5 concise `bullets` with real numbers, `next_step` callout, optional `links` to widget IDs on the board |
| Sleep stages vs. target | `series_chart` with `source: "sleep"`, `field: "stages"`, `stacked: true`, layer `kind: "stacked_bars"` (`deep`, `rem`, `light`) + `reference_line` (e.g. `450` min for `7h30 target`), `y_axis.format: "duration_min"` |
| Sleep debt (rolling shortfall) | `series_chart` with `source: "sleep"`, `field: "asleep_min"`, transform `{"kind": "rolling_shortfall", "window": 7, "target": 450}`, `bars` with `thresholds` + `reference_line` |
| Bedtime / lights-out consistency | `series_chart` with `source: "sleep"`, `field: "bedtime_hour"`, layer `kind: "scatter"` + `reference_line` (e.g. `22.5` for `22:30`), `y_axis.format: "clock_hour"` |
| HRV / RHR / walking speed vs. baseline | `series_chart` combining `rolling_avg` (7d line) + `deviation` stems from `baseline` + dashed `reference_line`, or `rolling_band` (30d personal normal range) + nightly `scatter` dots |
| Training load (ACWR 7d vs. 28d) | `series_chart` with transform `{"kind": "acwr", "acute": 7, "chronic": 28}`, `line` layer + `static_band` (`min: 0.8, max: 1.3, label: "Sweet spot 0.8–1.3"`) |
| Body weight trend | `series_chart` combining raw `daily_stats` / `samples` `line` (`points: true`) + `ewma` (`alpha: 0.25`) dashed `line` |
| Weekly mileage or muscle-group set goals | `progress` (`span: "third"` or `"half"`) binding a weekly query to a literal or tracker `target` |
| Hard sets by muscle / category breakdown | `horizontal_bar` bound to a `group_by` tracker query (or published dataset) with optional vertical `target` |
| Main lift 1RM progressions | `sparkline_grid` (`span: "full"`) bound to a `tracker` query with `field: "e1rm"`, `group_by: "exercise"` |
| Daily readiness / habit adherence | `status_strip` (14–28 daily tiles with optional `marker: true` for hard/event days) |
| Behavioural lever / cohort diff | `comparison_bar` (two-point dumbbell comparison, e.g. low vs. high prior strain) |
| PRs, recent sessions, or journal impact | `table` (`span: "full"` or `"half"`) with `mode: "rows"` query or published dataset (supports signed/tone-colored delta cells) |
| Race day or block milestone | `countdown` (`date: "YYYY-MM-DD"`) |

## Domain recipes

### 1. Sleep & Recovery (works out of the box with synced health data)
- Queries: `sleep_stages` (`source: "sleep"`, `field: "stages"`, 60d), `sleep_debt` (`source: "sleep"`, `field: "asleep_min"`, `rolling_shortfall` 7d vs 450 min), `bedtime` (`source: "sleep"`, `field: "bedtime_hour"`, 60d), `hrv_raw` + `hrv_7d` (`rolling_avg` 7 + `rolling_band` 30), `rhr_raw` + `rhr_7d` (`rolling_avg` 7 + `baseline`), `awake_min`.
- Widgets: `brief` (`sleep_brief`), `series_chart` (Sleep stages), `series_chart` (Lights-out time), `series_chart` (Sleep debt), `series_chart` (HRV normal range), `series_chart` (Resting heart rate), `series_chart` (Restless nights).

### 2. Strength & Hypertrophy (Health data + `lift_sets` tracker)
- Define tracker `lift_sets` via `save_tracker`:
  `fields: [{name: "exercise", type: "text", required: true}, {name: "muscle_group", type: "text"}, {name: "split", type: "text"}, {name: "load_kg", type: "number", unit: "kg", required: true}, {name: "reps", type: "integer", required: true}, {name: "rpe", type: "number"}, {name: "is_warmup", type: "boolean"}]`.
- Queries: weekly working sets per `split` (`Push`, `Pull`, `Legs`), weekly `volume` (`bucket: "week"`), `e1rm` grouped by `exercise` (for `sparkline_grid`), `count` grouped by `muscle_group` (for `horizontal_bar`), plus synced `body_mass` and `protein_g`.
- Optional published datasets: PR comparison table vs. 6-week best and weekly Training `brief`.

### 3. Marathon / Endurance Build (Running workouts + race goal)
- Queries: `this_week_km` (`source: "workouts"`, `where: {"activity": "running"}`, `field: "distance_m"`, `reduce: "sum"`, `window: {"calendar": "week", "count": 1}`, `display_unit: "km"`), `weekly_km` (16 weeks, `bucket: "week"`), `long_run` (`reduce: "max"`, `bucket: "week"`), `run_pace` (`field: "pace_s_per_km"`, `display_unit: "min/km"`), `recent_runs` (`mode: "rows"`), plus HRV/RHR recovery.
- Widgets: `progress` (Weekly running goal), `countdown` (Race day), `series_chart` (Weekly km + long run), `series_chart` (Pace trend), `table` (Recent runs).

## Honesty & safety rules

- Never invent workout sets, personal records, targets, or journal entries. Ask the user or label missing data clearly.
- Missing days are `null`, never zero; respect coverage notes when some workouts lack distance or heart rate.
- Keep `brief` text plain and concise—no raw HTML or external URLs.
- For scheduled coaching updates, call `publish_dashboard_data` for the relevant `brief` and correlation dataset keys; do not overwrite the user’s dashboard layout unless they asked to change it.
