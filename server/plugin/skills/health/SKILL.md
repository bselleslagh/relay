---
name: health
description: Use when the user asks about their own health or fitness data (steps, activity, exercise, workouts, sleep, heart rate, weight, body measurements, nutrition) or wants to log a meal or drink. Reads what the Relay iPhone app uploads to the user's own Relay Hub and logs meals that Relay saves on their iPhone.
---

# Health data and meal logging with Relay Hub

The `relay-hub` MCP server is the user's own, self-hosted Relay Hub. The Relay app on their iPhone uploads the health
data they chose to share and saves the meals you log. Treat everything it returns as private health information.

## Answering questions

1. Call `get_sync_status` first when freshness matters. `synced_at` is when Relay last finished an upload; say how old
   the data is instead of calling it current, and mention when the iPhone has not synced for a day or more.
2. Call `list_data_types` to see which types exist, their units and their date ranges. Do not assume a type exists.
3. Prefer `get_daily_summary` for totals and trends. It returns the iPhone's own daily statistics, which already merge
   overlapping sources such as the iPhone and a watch. Never add up raw samples to get a daily total.
4. Use `get_samples` for individual readings such as weight, blood pressure or heart rate variability, `get_sleep` for
   nights, `get_workouts` for sessions, and `get_nutrition_totals` or `list_food_log` for food and drink.
5. Keep the units the hub returns and convert only when the user asks. Missing data is not zero: say "no data" when a
   day has no value. Dates are in the hub's time zone. A request can cover at most 92 days.

## Logging meals

- Use `log_meal` once per meal or portion, with totals for the whole portion. Estimate nutrients from what the user
  describes, and ask about the portion size when it changes the numbers a lot instead of guessing.
- Give `consumed_at` in the user's local time with its UTC offset, for example `2026-10-27T12:30:00+01:00`. Leave it
  out for "just now".
- Send an `idempotency_key`. After a timeout or an error, call `list_recent` before logging again, or retry with the
  same key, so nothing is logged twice.
- A logged meal is pending until Relay saves it on the next sync; `get_nutrition_totals` lists those under
  `not_in_totals_yet`. To correct an entry, `cancel_entry` it and log a new one. `list_pending` shows the queue.

## Privacy

- Only fetch what the question needs, and summarise rather than dumping raw records.
- Do not write health data into code, commits, issues, logs or other tools unless the user asks for exactly that.

## When the tools are missing or refused

The user signs the agent in once. In Claude Code they run `/mcp`, choose `relay-hub` and Authenticate; in Codex they
run `codex mcp login relay-hub`. Either way their browser opens the Relay Hub, where they approve the agent. They can
disconnect it there at any time, under Hub, Connect an AI app.
