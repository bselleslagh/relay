// Relay Hub web UI: browse what Relay uploaded, log meals that Relay saves on the iPhone and connect AI apps.
// Every number comes from the same tools an MCP client uses (POST /web/api/tools/<name>).
// In the Relay Hub desktop app the session says so (desktop: true), which adds the guided setup at #/hub/setup;
// in a browser everything stays as it is.

import {
  h, icon, number, auto, measure, measureText, duration, clock, dayLabel, weekday, shortDate, dateLabel, addDays,
  todayIn, instant, ago, sentence, formatBytes, formatUptime,
} from "./ui.js";
import { columnChart, rangeChart, tableView, showTooltip, hideTooltip } from "./charts.js";
import { buildDashboardsPage } from "./dashboards.js";
import { animateSports, drawHeart } from "./pixel.js";

const view = document.getElementById("view");
const scroller = document.getElementById("scroller");
const tabs = document.getElementById("tabs");
const topbar = document.getElementById("topbar");
const refreshButton = document.getElementById("refresh");
const updateButton = document.getElementById("update");
const windowControls = document.getElementById("window-controls");
const minimizeButton = document.getElementById("window-minimize");
const closeButton = document.getElementById("window-close");
const state = { session: null, types: null, path: null, tab: null, depth: 0, renderedAt: 0, update: null, onUpdate: null };

class SignedOut extends Error {}

async function request(path, body) {
  const options = { credentials: "same-origin", cache: "no-store" };
  if (body !== undefined) {
    Object.assign(options, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Relay-Hub": "web" },
      body: JSON.stringify(body),
    });
  }
  let response;
  try {
    response = await fetch(path, options);
  } catch {
    throw new Error("Your Relay Hub can't be reached. Check your tailnet connection.");
  }
  const data = await response.json().catch(() => null);
  if (response.status === 401) throw new SignedOut();
  if (!response.ok) throw new Error(data?.error || `Relay Hub answered with status ${response.status}.`);
  return data;
}

const tool = (name, args = {}) => request(`/web/api/tools/${name}`, args);
const timeZone = () => state.session.time_zone;
const today = () => todayIn(timeZone());
const isDesktop = () => Boolean(state.session?.desktop);
// Desktop-only endpoints: they answer the desktop app's own window, never a browser.
const desktopApi = (path, body) => request(`/web/api/desktop${path}`, body);

async function dataTypes() {
  state.types ??= tool("list_data_types").then((result) => result.types);
  try {
    return await state.types;
  } catch (error) {
    state.types = null;
    throw error;
  }
}

// Building blocks, matching the app's components

const page = (...children) => h("div", { class: "page" }, children);

function hero(title, subtitle, back) {
  return h("header", { class: "hero" },
    back ? h("a", { class: "back", href: back[0] }, icon("back"), back[1]) : null,
    h("h1", { text: title }),
    subtitle ? h("p", { text: subtitle }) : null);
}

function tile({ title, symbol, value, unit, caption, dot, href, label }) {
  const shown = String(value ?? "—");
  return h(href ? "a" : "div", {
    class: "tile smoked", href, role: href ? null : "group",
    "aria-label": label || `${title.replace("\n", " ")}: ${shown}${unit ? ` ${unit}` : ""}${caption ? `, ${caption}` : ""}`,
  },
  h("div", { class: "tile-head", "aria-hidden": "true" }, h("span", { class: "symbol" }, icon(symbol)), h("span", { text: title })),
  h("div", { "aria-hidden": "true" },
    h("div", { class: "tile-value" },
      dot ? h("span", { class: dot === "stale" ? "dot stale" : "dot" }) : null,
      h("strong", { class: shown.length + (unit ? unit.length : 0) + (dot ? 1 : 0) > 7 ? "long" : null }, shown,
        unit ? h("small", { text: unit }) : null)),
    h("div", { class: "tile-caption", text: caption || "" })));
}

const tiles = (items, four) => h("div", { class: four ? "tiles four" : "tiles" }, items);
const rows = (...items) => h("div", { class: "rows smoked" }, items);
const sectionCaption = (text) => h("h2", { class: "section-caption", text });
const caption = (text) => h("p", { class: "caption", text });

function row({ title, sub, detail, symbol, href, onClick, chevron, value, trailing }) {
  const tag = href ? "a" : onClick ? "button" : "div";
  return h(tag, { class: "row", href, type: onClick ? "button" : null, onClick },
    symbol ? h("span", { class: "row-icon" }, icon(symbol)) : null,
    h("span", { class: "row-main" },
      h("span", { class: "row-title", text: title }),
      [sub].flat().filter(Boolean).map((line) => h("span", { class: "row-sub", text: line }))),
    detail ? h("span", { class: value ? "row-detail value" : "row-detail", text: detail }) : null,
    trailing || null,
    chevron ?? href ? h("span", { class: "chevron" }, icon("chevron")) : null);
}

function segmented(label, options, current, onSelect) {
  return h("div", { class: "segmented", role: "group", "aria-label": label },
    options.map(([value, text]) => h("button", {
      type: "button", "aria-pressed": String(value === current), onClick: () => onSelect(value),
    }, text)));
}

function rangeControl(params, choices, fallback) {
  const days = choices.includes(Number(params.get("days"))) ? Number(params.get("days")) : fallback;
  const control = segmented("Date range", choices.map((count) => [count, `${count} days`]), days, (count) => {
    params.set("days", count);
    navigate(`#${state.path}?${params}`, true);
  });
  const end = today();
  return { days, start: addDays(end, -(days - 1)), end, control };
}

const pixel = (kind, className) => h("canvas", { class: className, dataset: { pixel: kind }, "aria-hidden": "true" });

function athlete() {
  return h("div", { class: "athlete" }, pixel("sports"), h("p", { text: "You move.\nRelay keeps up." }));
}

function emptyState(message, action) {
  return h("div", { class: "empty-state smoked" }, pixel("heart", "pixel-mark"), h("p", { text: message }), action || null);
}

function notice(kind, text) {
  return h("div", { class: `notice smoked ${kind}`, role: kind === "warning" ? "alert" : "status" },
    icon(kind === "warning" ? "alert" : "check"), h("span", { text }));
}

function toast(text) {
  document.querySelector(".toast")?.remove();
  const element = h("div", { class: "toast", role: "status", text });
  document.body.append(element);
  setTimeout(() => element.remove(), 6000);
}

function chartCard(title, subtitle, build, extra = []) {
  const chart = h("div");
  const card = h("section", { class: "card smoked", "aria-label": title },
    h("div", { class: "card-head" }, h("h2", { text: title }), subtitle ? h("p", { text: subtitle }) : null),
    chart, extra);
  build(chart);
  return card;
}

const GROUPS = {
  activity: ["Activity", "walk"],
  vitals: ["Heart & vitals", "heart"],
  sleep: ["Sleep", "moon"],
  workouts: ["Workouts", "run"],
  nutrition: ["Nutrition", "fork"],
  body: ["Body", "body"],
  environment: ["Environment", "sun"],
  other: ["Other measurements", "wave"],
};
const groupInfo = (group) => GROUPS[group] || [sentence(group), "wave"];
// Catalog titles such as "Apple Exercise Time" are shown without the vendor prefix.
const typeTitle = (type) => type.title.replace(/^Apple\s+/, "");

function typeLink(type) {
  if (type.id === "HKCategoryTypeIdentifierSleepAnalysis") return "#/sleep";
  if (type.id === "HKWorkoutTypeIdentifier") return "#/workouts";
  if (type.id === "HKCorrelationTypeIdentifierFood") return "#/meals";
  return `#/data/type/${encodeURIComponent(type.key)}`;
}

function activitySymbol(activity) {
  if (/cycl|bik/.test(activity)) return "bike";
  if (/walk|hik/.test(activity)) return "walk";
  if (/swim|water|paddl|row|surf/.test(activity)) return "swim";
  if (/strength|core|cross|weight|hiit|interval/.test(activity)) return "dumbbell";
  return "run";
}

const daily = (day, key, field = "sum") => day?.values?.[key]?.[field] ?? null;
const mean = (values) => (values.length ? values.reduce((sum, value) => sum + value, 0) / values.length : null);

// Today

async function todayView() {
  const [summary, sleep, workouts, status] = await Promise.all([
    tool("get_daily_summary"),
    tool("get_sleep"),
    tool("get_workouts", { limit: 3 }),
    tool("get_sync_status"),
  ]);
  const days = summary.days;
  const now = days.at(-1);
  const latest = (key, field) => {
    const day = [...days].reverse().find((item) => daily(item, key, field) !== null);
    return day ? { value: daily(day, key, field), date: day.date } : null;
  };
  const stepsWeek = mean(days.map((day) => daily(day, "step_count")).filter((value) => value !== null));
  const resting = latest("resting_heart_rate", "average");
  const night = sleep.nights.at(-1);
  const synced = status.synced_at;
  const fresh = synced && Date.now() - new Date(synced).getTime() < 6 * 3600 * 1000;
  const device = status.devices[0];

  const heading = !synced ? "Waiting for Relay." : fresh ? "In sync." : "Catching up.";
  const subtitle = !synced
    ? "Pair your iPhone and sync to bring your health data home."
    : fresh ? "Your health data, safely home." : `Last full sync ${ago(synced)}. Open Relay on your iPhone to catch up.`;

  const metrics = [
    ["step_count", "Steps", (value) => `${number(value)} steps`],
    ["active_energy_burned", "Active energy", (value) => `${number(value)} kcal`],
    ["apple_exercise_time", "Exercise", (value) => `${number(value)} min`],
  ];
  const week = h("div");
  const showMetric = (key, chosen) => {
    const [, label, describe] = metrics.find(([name]) => name === key);
    const points = days.map((day) => ({ label: weekday(day.date), title: dayLabel(day.date), value: daily(day, key) }));
    week.replaceChildren(chartCard("This week", `${label} per day`, (chart) =>
      columnChart(chart, { points, format: (value) => number(value), describe, name: `${label} per day, last 7 days` }),
    [
      segmented("Metric", metrics.map(([name, text]) => [name, text]), key, (next) => showMetric(next, true)),
      tableView("Show as table", ["Day", label], points.map((point) =>
        [point.title, point.value === null ? "—" : describe(point.value)])),
    ]));
    if (chosen) week.querySelector('[aria-pressed="true"]')?.focus();
  };
  showMetric("step_count");

  const recent = workouts.workouts.length
    ? h("div", { class: "page" },
      sectionCaption("Recent workouts"),
      rows(
        workouts.workouts.map((workout) => row({
          symbol: activitySymbol(workout.activity),
          title: sentence(workout.activity),
          sub: `${dayLabel(workout.start)} · ${clock(workout.start)}`,
          detail: duration(workout.duration_min),
        })),
        row({ title: "All workouts", symbol: "list", href: "#/workouts" }),
      ))
    : null;

  const metricTiles = tiles([
    tile({
      title: "Steps\ntoday", symbol: "walk", value: number(daily(now, "step_count")),
      caption: stepsWeek === null ? "steps" : `steps · avg ${number(stepsWeek)}`, href: "#/data/type/step_count",
    }),
    tile({
      title: "Active\nenergy", symbol: "flame", value: number(daily(now, "active_energy_burned")), unit: "kcal",
      caption: "today", href: "#/data/type/active_energy_burned",
    }),
    tile({
      title: "Exercise\ntoday", symbol: "run", value: number(daily(now, "apple_exercise_time")), unit: "min",
      caption: "exercise minutes", href: "#/data/type/apple_exercise_time",
    }),
    tile({
      title: "Resting\nheart rate", symbol: "heart", value: resting ? number(resting.value) : "—", unit: resting ? "bpm" : "",
      caption: resting ? (resting.date === now.date ? "today" : weekday(resting.date)) : "no recent data",
      href: "#/data/type/resting_heart_rate",
    }),
    tile({
      title: night && night.date !== now.date ? `Night to\n${weekday(night.date)}` : "Last\nnight", symbol: "moon",
      value: night ? duration(night.asleep_min) : "—",
      caption: night ? `asleep · ${clock(night.bedtime)}–${clock(night.wake_time)}` : "no recent data",
      href: "#/sleep",
    }),
    tile({
      title: "Last\nsync", symbol: "clock", value: synced ? instant(synced, timeZone()) : "—",
      dot: synced ? (fresh ? "fresh" : "stale") : null,
      caption: device ? device.name : "No iPhone paired", href: "#/hub",
    }),
  ]);

  if (isDesktop()) {
    const switcher = h("div");
    const panel = h("div", { class: "stack" });
    const showTab = (section, chosen) => {
      switcher.replaceChildren(segmented("Today section", [
        ["overview", "Overview"],
        ["week", "This week"],
      ], section, (next) => showTab(next, true)));
      const body = section === "overview"
        ? h("div", { class: "stack section-panel" },
          !status.devices.length ? setupBanner() : null,
          metricTiles,
          h("div", { class: "toolbar" },
            athlete(),
            caption(`Daily totals come from your iPhone · “today” is ${timeZone()}.`)))
        : h("div", { class: "split section-panel" },
          week,
          recent || athlete());
      panel.replaceChildren(body);
      mount(panel);
      if (chosen) switcher.querySelector('[aria-pressed="true"]')?.focus();
    };
    showTab("overview", false);
    return page(
      h("div", { class: "hero-bar" }, hero(heading, subtitle), switcher),
      panel,
    );
  }

  return page(
    hero(heading, subtitle),
    metricTiles,
    h("div", { class: "split" }, week, recent || athlete()),
    recent ? athlete() : null,
    caption(`Daily totals are the statistics your iPhone calculates. Times are shown as recorded; “today” is ${timeZone()}.`),
  );
}

// Health data

async function dataView() {
  const types = await dataTypes();
  if (!types.length) {
    return page(hero("Health data", "A little more of the whole picture."),
      emptyState("Nothing has arrived yet. In Relay on your iPhone, choose Health access and sync."));
  }
  const groups = new Map();
  for (const type of types) {
    const entry = groups.get(type.group) || { records: 0, types: [] };
    entry.records += type.records;
    entry.types.push(type);
    groups.set(type.group, entry);
  }
  const order = [...Object.keys(GROUPS), ...[...groups.keys()].filter((group) => !(group in GROUPS))];
  const list = h("div", { class: isDesktop() ? "page panel-scroll" : "page" });
  const showList = (query) => {
    const wanted = query.trim().toLowerCase();
    list.replaceChildren(...order.filter((group) => groups.has(group)).flatMap((group) => {
      const matches = groups.get(group).types.filter((type) => !wanted || typeTitle(type).toLowerCase().includes(wanted));
      if (!matches.length) return [];
      return [sectionCaption(groupInfo(group)[0]), rows(matches.map((type) => typeRow(type)))];
    }));
    if (!list.children.length) list.append(caption("No data type matches your search."));
  };
  showList("");
  const categoryTiles = tiles(order.filter((group) => groups.has(group)).map((group) => {
    const [title, symbol] = groupInfo(group);
    const href = group === "sleep" ? "#/sleep" : group === "workouts" ? "#/workouts" : `#/data/group/${group}`;
    return tile({ title, symbol, value: number(groups.get(group).records), caption: "records stored", href });
  }), true);
  const searchInput = h("input", {
    class: "search", type: "search", placeholder: "Search data types", "aria-label": "Search data types",
    onInput: (event) => showList(event.target.value),
  });
  if (isDesktop()) {
    const switcher = h("div");
    const panel = h("div", { class: "stack" });
    const showSection = (section, chosen) => {
      switcher.replaceChildren(segmented("Data section", [
        ["categories", "Categories"],
        ["types", "All types"],
      ], section, (next) => showSection(next, true)));
      panel.replaceChildren(section === "categories"
        ? h("div", { class: "stack section-panel" },
          categoryTiles,
          caption("Only data you allow on your iPhone is shared, and only with your own Relay Hub."))
        : h("div", { class: "stack section-panel" }, searchInput, list));
      if (chosen) switcher.querySelector('[aria-pressed="true"]')?.focus();
    };
    showSection("categories", false);
    return page(
      h("div", { class: "hero-bar" }, hero("Health data", "A little more of the whole picture."), switcher),
      panel,
    );
  }
  return page(
    hero("Health data", "A little more of the whole picture."),
    categoryTiles,
    searchInput,
    list,
    caption("Only data you allow on your iPhone is shared, and only with your own Relay Hub."),
  );
}

function typeRow(type) {
  return row({
    title: typeTitle(type),
    sub: `${number(type.records)} records · latest ${instant(type.last_at, timeZone())}`,
    href: typeLink(type),
  });
}

async function groupView(group) {
  const types = (await dataTypes()).filter((type) => type.group === group);
  const [title] = groupInfo(group);
  const records = types.reduce((sum, type) => sum + type.records, 0);
  return page(
    hero(title, `${types.length} ${types.length === 1 ? "type" : "types"} · ${number(records)} records`, ["#/data", "Health data"]),
    types.length ? rows(types.map(typeRow)) : emptyState("No records in this group yet."),
  );
}

async function typeView(key, params) {
  const type = (await dataTypes()).find((item) => item.key === key);
  if (!type) {
    return page(hero("No data yet", null, ["#/data", "Health data"]),
      emptyState("Relay hasn't uploaded records of this type. It appears here after your next sync if your iPhone has any."));
  }
  if (typeLink(type) !== `#/data/type/${encodeURIComponent(type.key)}`) {
    navigate(typeLink(type), true);
    return page();
  }
  const range = rangeControl(params, [7, 30, 90], 30);
  const [summary, readings] = await Promise.all([
    type.daily_stats_through
      ? tool("get_daily_summary", { types: [type.key], start_date: range.start, end_date: range.end })
      : null,
    tool("get_samples", { type: type.key, start_date: range.start, end_date: range.end, limit: 20 }),
  ]);
  const points = (summary?.days || []).map((day) => {
    const value = day.values[type.key] || {};
    return {
      date: day.date, label: range.days <= 7 ? weekday(day.date) : shortDate(day.date), title: dayLabel(day.date),
      value: value.sum ?? null, average: value.average ?? null, min: value.min ?? null, max: value.max ?? null,
    };
  });
  const cumulative = points.some((point) => point.value !== null);
  // Chart long distances in kilometres so the axis, labels and table agree.
  const largest = Math.max(0, ...points.map((point) => Math.abs(point.value ?? point.max ?? point.average ?? 0)));
  const kilometres = type.unit === "m" && largest >= 1000;
  const chartUnit = kilometres ? "km" : type.unit;
  const chartPoints = points.map((point) => (kilometres
    ? { ...point, ...Object.fromEntries(["value", "average", "min", "max"].map((field) => [field, point[field] === null ? null : point[field] / 1000])) }
    : point));
  const describeChart = (value) => measureText(value, chartUnit);
  const describe = (value) => measureText(value, type.unit);
  const show = (value) => measure(value, type.unit);
  const latest = readings.samples[0];
  const latestText = latest ? (latest.label ? sentence(latest.label) : describe(latest.value)) : "—";
  let statTiles;
  if (cumulative) {
    const withData = points.filter((point) => point.value !== null);
    const best = withData.reduce((top, point) => (point.value > top.value ? point : top), withData[0]);
    const average = show(mean(withData.map((point) => point.value)));
    const total = show(withData.reduce((sum, point) => sum + point.value, 0));
    const bestShown = show(best.value);
    statTiles = [
      tile({ title: "Daily\naverage", symbol: "list", value: average.value, unit: average.unit, caption: `${withData.length} of ${range.days} days` }),
      tile({ title: "Total", symbol: "up", value: total.value, unit: total.unit, caption: `last ${range.days} days` }),
      tile({ title: "Best\nday", symbol: "check", value: bestShown.value, unit: bestShown.unit, caption: dayLabel(best.date) }),
      tile({ title: "Latest\nreading", symbol: "clock", value: latestText, caption: latest ? `${dayLabel(latest.start)} ${clock(latest.start)}` : "none in range" }),
    ];
  } else if (points.some((point) => point.average !== null)) {
    const withData = points.filter((point) => point.average !== null);
    const lowest = withData.reduce((low, point) => ((point.min ?? point.average) < (low.min ?? low.average) ? point : low), withData[0]);
    const highest = withData.reduce((high, point) => ((point.max ?? point.average) > (high.max ?? high.average) ? point : high), withData[0]);
    const average = show(mean(withData.map((point) => point.average)));
    const low = show(lowest.min ?? lowest.average);
    const high = show(highest.max ?? highest.average);
    statTiles = [
      tile({ title: "Average", symbol: "list", value: average.value, unit: average.unit, caption: `${withData.length} of ${range.days} days` }),
      tile({ title: "Lowest", symbol: "back", value: low.value, unit: low.unit, caption: dayLabel(lowest.date) }),
      tile({ title: "Highest", symbol: "up", value: high.value, unit: high.unit, caption: dayLabel(highest.date) }),
      tile({ title: "Latest\nreading", symbol: "clock", value: latestText, caption: latest ? `${dayLabel(latest.start)} ${clock(latest.start)}` : "none in range" }),
    ];
  } else {
    statTiles = [
      tile({ title: "Readings", symbol: "list", value: readings.truncated ? "20+" : number(readings.samples.length), caption: `last ${range.days} days` }),
      tile({ title: "Latest\nreading", symbol: "clock", value: latestText, caption: latest ? `${dayLabel(latest.start)} ${clock(latest.start)}` : "none in range" }),
    ];
  }
  const [groupTitle] = groupInfo(type.group);
  const name = `${typeTitle(type)}, ${cumulative ? "daily total" : "daily average and range"}, last ${range.days} days`;
  const unitLabel = measure(1, chartUnit).unit;
  const chartTitle = `${cumulative ? "Daily total" : "Daily average and range"}${unitLabel ? ` · ${unitLabel}` : ""}`;
  const chart = points.length ? chartCard(typeTitle(type), chartTitle, (element) =>
    (cumulative ? columnChart : rangeChart)(element, { points: chartPoints, format: auto, describe: describeChart, name }),
  [tableView("Show as table", cumulative ? ["Day", "Total"] : ["Day", "Average", "Lowest", "Highest"],
    chartPoints.map((point) => cumulative
      ? [point.title, point.value === null ? "—" : describeChart(point.value)]
      : [point.title, ...[point.average, point.min, point.max].map((value) => (value === null ? "—" : describeChart(value)))]))])
    : null;

  return page(
    hero(typeTitle(type), `${groupTitle} · ${number(type.records)} records since ${dateLabel(type.first_at)}`, ["#/data", "Health data"]),
    h("div", { class: "toolbar" }, range.control),
    tiles(statTiles, statTiles.length === 4),
    chart,
    sectionCaption("Latest readings"),
    readings.samples.length
      ? rows(readings.samples.map((sample) => row({
        title: sample.label ? sentence(sample.label) : describe(sample.value),
        sub: sample.source || null,
        detail: `${dayLabel(sample.start)} · ${clock(sample.start)}${sample.end ? `–${clock(sample.end)}` : ""}`,
      })))
      : emptyState(`No readings in the last ${range.days} days. The latest arrived ${instant(type.last_at, timeZone())}.`),
    readings.truncated ? caption("Showing the 20 most recent readings in this range.") : null,
  );
}

// Sleep

const STAGES = [
  ["deep", "Deep", "#3f5bb8"],
  ["core", "Core", "#36a980"],
  ["rem", "REM", "#a681d0"],
  ["awake", "Awake", "#cb7229"],
];
const UNSTAGED = ["asleep", "Asleep, no stages", "#8fa3a3"];

const minutesOfDay = (iso) => Number(iso.slice(11, 13)) * 60 + Number(iso.slice(14, 16));
const timeOfDay = (minutes) => {
  const total = ((Math.round(minutes) % 1440) + 1440) % 1440;
  return `${String(Math.floor(total / 60)).padStart(2, "0")}:${String(total % 60).padStart(2, "0")}`;
};

async function sleepView(params) {
  const range = rangeControl(params, [7, 30, 90], 7);
  const { nights } = await tool("get_sleep", { start_date: range.start, end_date: range.end });
  const head = [hero("Sleep", "Every night, dated by the morning you woke up.", ["#/data", "Health data"]), h("div", { class: "toolbar" }, range.control)];
  if (!nights.length) return page(...head, emptyState(`No sleep recorded in the last ${range.days} days.`));

  const isStaged = (night) => STAGES.some(([key]) => key !== "awake" && night.stages_min[key]);
  // Minutes without a stage (an iPhone, or an older watch) get their own neutral segment.
  const unstaged = (night) => night.stages_min.asleep || (isStaged(night) ? 0 : night.asleep_min);
  const segments = (night) => {
    const parts = STAGES.filter(([key]) => key !== "awake" && night.stages_min[key])
      .map(([key, label, color]) => [night.stages_min[key], label, color]);
    parts.push([unstaged(night), UNSTAGED[1], UNSTAGED[2]]);
    parts.push([night.awake_min, "Awake", STAGES[3][2]]);
    return parts.filter(([minutes]) => minutes > 0);
  };
  const longest = Math.max(1, ...nights.map((night) => segments(night).reduce((sum, [minutes]) => sum + minutes, 0)));
  const usesUnstaged = nights.some((night) => unstaged(night) > 0);
  // Bedtimes straddle midnight, so average them around noon.
  const bedtime = mean(nights.map((night) => (minutesOfDay(night.bedtime) + 720) % 1440)) - 720;
  const wake = mean(nights.map((night) => minutesOfDay(night.wake_time)));
  const deepRem = mean(nights.filter((night) => night.asleep_min).map((night) =>
    ((night.stages_min.deep || 0) + (night.stages_min.rem || 0)) / night.asleep_min * 100));

  const list = h("div", { class: "nights" }, [...nights].reverse().map((night) => {
    const bar = h("div", { class: "night-bar" });
    for (const [minutes, label, color] of segments(night)) {
      const part = h("span", { tabindex: 0, role: "img", "aria-label": `${label}: ${duration(minutes)}` });
      part.style.background = color;
      part.style.flex = `0 1 ${(minutes / longest) * 100}%`;
      const show = () => showTooltip(part, dayLabel(night.date), [[duration(minutes), label, color]]);
      part.addEventListener("pointerenter", show);
      part.addEventListener("focus", show);
      part.addEventListener("pointerleave", hideTooltip);
      part.addEventListener("blur", hideTooltip);
      bar.append(part);
    }
    const naps = night.naps.length ? ` · ${night.naps.length} ${night.naps.length === 1 ? "nap" : "naps"}` : "";
    return h("div", { class: "night" },
      h("span", { class: "night-date", text: `${weekday(night.date)} ${shortDate(night.date)}` }),
      bar,
      h("span", { class: "night-total", text: duration(night.asleep_min) }),
      h("span", {
        class: "night-sub",
        text: `${clock(night.bedtime)}–${clock(night.wake_time)}${night.in_bed_min ? ` · in bed ${duration(night.in_bed_min)}` : ""}${naps}`,
      }));
  }));

  const legend = h("div", { class: "legend", "aria-label": "Legend" },
    [...STAGES.slice(0, 3), ...(usesUnstaged ? [UNSTAGED] : []), STAGES[3]].map(([, label, color]) => {
      const swatch = h("i", { class: "swatch" });
      swatch.style.background = color;
      return h("span", {}, swatch, label);
    }));

  return page(
    ...head,
    tiles([
      tile({ title: "Average\nasleep", symbol: "moon", value: duration(mean(nights.map((night) => night.asleep_min))), caption: `${nights.length} nights` }),
      tile({ title: "Usual\nbedtime", symbol: "clock", value: timeOfDay(bedtime), caption: "average" }),
      tile({ title: "Usual\nwake time", symbol: "sun", value: timeOfDay(wake), caption: "average" }),
      tile({ title: "Deep and\nREM", symbol: "wave", value: deepRem === null ? "—" : `${number(deepRem)}%`, caption: "of time asleep" }),
    ], true),
    h("section", { class: "card smoked", "aria-label": "Sleep stages per night" },
      h("div", { class: "card-head" }, h("h2", { text: "Nights" }), h("p", { text: "Time asleep per stage, and time awake" })),
      legend, list,
      tableView("Show as table", ["Night", "Asleep", "Deep", "Core", "REM", "Awake", "In bed", "Bedtime", "Wake"],
        [...nights].reverse().map((night) => [
          dayLabel(night.date), duration(night.asleep_min),
          ...["deep", "core", "rem"].map((key) => (night.stages_min[key] ? duration(night.stages_min[key]) : "—")),
          duration(night.awake_min), duration(night.in_bed_min), clock(night.bedtime), clock(night.wake_time),
        ]))),
    caption("When an iPhone and a watch both record a night, the source with the most sleep is shown."),
  );
}

// Workouts

async function workoutsView(params) {
  const range = rangeControl(params, [30, 90], 30);
  const { workouts } = await tool("get_workouts", { start_date: range.start, end_date: range.end, limit: 500 });
  const head = [hero("Workouts", "Every recorded session.", ["#/data", "Health data"]), h("div", { class: "toolbar" }, range.control)];
  if (!workouts.length) return page(...head, emptyState(`No workouts in the last ${range.days} days.`));
  const total = (key) => workouts.reduce((sum, workout) => sum + (workout[key] || 0), 0);
  return page(
    ...head,
    tiles([
      tile({ title: "Workouts", symbol: "run", value: number(workouts.length), caption: `last ${range.days} days` }),
      tile({ title: "Total\ntime", symbol: "clock", value: duration(total("duration_min")), caption: "moving" }),
      tile({ title: "Active\nenergy", symbol: "flame", value: number(total("energy_kcal")), unit: "kcal", caption: "during workouts" }),
      tile({ title: "Distance", symbol: "walk", value: number(total("distance_km"), 1), unit: "km", caption: "where recorded" }),
    ], true),
    h("div", { class: isDesktop() ? "panel-scroll compact" : "" },
      rows(workouts.map((workout) => row({
        symbol: activitySymbol(workout.activity),
        title: sentence(workout.activity),
        sub: [
          `${dayLabel(workout.start)} · ${clock(workout.start)}–${clock(workout.end)}${workout.source ? ` · ${workout.source}` : ""}`,
          [
            workout.energy_kcal !== null ? `${number(workout.energy_kcal)} kcal` : null,
            workout.distance_km ? `${number(workout.distance_km, 2)} km` : null,
            workout.avg_heart_rate ? `avg ${number(workout.avg_heart_rate)} bpm` : null,
          ].filter(Boolean).join(" · "),
        ],
        detail: duration(workout.duration_min),
        value: true,
      })))),
  );
}

// Meals

const STATUS = {
  pending: ["Waiting for Relay", "hourglass", "neutral"],
  written: ["Saved on iPhone", "check", "good"],
  failed: ["Not saved", "alert", "serious"],
  cancelled: ["Cancelled", "close", "neutral"],
  delete_requested: ["Removing", "trash", "warning"],
  deleted: ["Removed", "trash", "neutral"],
};
const MACROS = [
  ["protein_g", "Protein", 4],
  ["carbohydrates_g", "Carbs", 4],
  ["fat_g", "Fat", 9],
];
const MORE = [
  ["fiber_g", "Fiber", "g"], ["sugar_g", "Sugar", "g"], ["saturated_fat_g", "Saturated fat", "g"],
  ["sodium_mg", "Sodium", "mg"], ["cholesterol_mg", "Cholesterol", "mg"], ["caffeine_mg", "Caffeine", "mg"],
  ["water_ml", "Water", "mL"],
];

function statusLabel(status) {
  const [text, symbol, kind] = STATUS[status] || [sentence(status), "alert", "neutral"];
  return h("span", { class: `status ${kind}` }, icon(symbol), text);
}

async function mealsView(params) {
  const current = today();
  const requested = params.get("day");
  const day = requested && /^\d{4}-\d{2}-\d{2}$/.test(requested) && requested <= current ? requested : current;
  const [totals, log, recent] = await Promise.all([
    tool("get_nutrition_totals", { start_date: addDays(day, -6), end_date: day }),
    tool("list_food_log", { start_date: day, end_date: day, limit: 200 }),
    tool("list_recent", { limit: 20 }),
  ]);
  const nutrients = totals.days.at(-1).nutrients;
  const energy = nutrients.energy_kcal ?? null;
  const waiting = totals.not_in_totals_yet.filter((entry) => entry.consumed_at.slice(0, 10) === day);
  const goTo = (target) => navigate(target === current ? "#/meals" : `#/meals?day=${target}`, true);

  const energyPoints = totals.days.map((item) => ({
    label: weekday(item.date), title: dayLabel(item.date), value: item.nutrients.energy_kcal ?? null,
  }));
  const more = MORE.filter(([key]) => nutrients[key] !== undefined);

  const stepper = h("div", { class: "stepper" },
    h("button", { class: "round-button", type: "button", "aria-label": "Previous day", onClick: () => goTo(addDays(day, -1)) }, icon("back")),
    h("strong", { text: day === current ? "Today" : dayLabel(day) }),
    h("button", {
      class: "round-button", type: "button", "aria-label": "Next day", disabled: day >= current,
      onClick: () => goTo(addDays(day, 1)),
    }, icon("chevron")));
  const logButton = h("button", {
    class: "glass-button compact", type: "button",
    onClick: () => mealDialog(day === current ? null : day, () => render()),
  }, icon("plus"), "Log a meal");
  const macroTiles = tiles([
    tile({ title: "Energy", symbol: "flame", value: number(energy), unit: "kcal", caption: day === current ? "so far today" : dayLabel(day) }),
    ...MACROS.map(([key, label, kcal]) => tile({
      title: label, symbol: "fork", value: number(nutrients[key] ?? null, 1), unit: "g",
      caption: energy && nutrients[key] !== undefined ? `${number((nutrients[key] * kcal / energy) * 100)}% of energy` : "",
    })),
  ], true);
  const summarySplit = h("div", { class: "split" },
    chartCard("Energy this week", "Kilocalories per day", (chart) => columnChart(chart, {
      points: energyPoints, format: (value) => number(value), describe: (value) => `${number(value)} kcal`,
      name: "Energy per day, last 7 days",
    }), [tableView("Show as table", ["Day", "Energy"], energyPoints.map((point) =>
      [point.title, point.value === null ? "—" : `${number(point.value)} kcal`]))]),
    more.length
      ? h("div", { class: "stack" }, sectionCaption("More nutrients"),
        rows(more.map(([key, label, unit]) => row({ title: label, detail: `${number(nutrients[key], 1)} ${unit}`, value: true }))))
      : athlete());
  const foodLogContent = log.entries.length
    ? rows(log.entries.map((entry) => row({
      symbol: "fork",
      title: entry.name || sentence(entry.meal_type) || "Food",
      sub: [
        [clock(entry.time), sentence(entry.meal_type), entry.source].filter(Boolean).join(" · "),
        MACROS.filter(([key]) => entry.nutrients[key] !== undefined)
          .map(([key, label]) => `${label} ${number(entry.nutrients[key], 1)} g`).join(" · "),
      ],
      detail: entry.nutrients.energy_kcal !== undefined ? `${number(entry.nutrients.energy_kcal)} kcal` : null,
      value: true,
    })))
    : emptyState(day === current ? "Nothing logged today yet." : "Nothing was logged on this day.");
  const queueContent = recent.entries.length
    ? rows(recent.entries.map((entry) => row({
      title: entry.name || sentence(entry.meal_type) || "Meal",
      sub: [
        `${dayLabel(entry.consumed_at)} · ${clock(entry.consumed_at)} · ${number(entry.nutrients.energy_kcal)} kcal`,
        entry.error || null,
      ],
      trailing: h("span", { class: "row-trailing" }, statusLabel(entry.status),
        ["pending", "written", "failed"].includes(entry.status)
          ? h("button", { class: "row-action", type: "button", onClick: () => cancelMeal(entry) }, "Cancel")
          : null),
    })))
    : emptyState("Meals you or your assistant log here appear in this list until Relay saves them on your iPhone.");

  if (isDesktop()) {
    const pendingCount = recent.entries.filter((entry) => ["pending", "delete_requested"].includes(entry.status)).length;
    const switcher = h("div");
    const panel = h("div", { class: "stack" });
    const showSection = (section, chosen) => {
      switcher.replaceChildren(segmented("Meals section", [
        ["summary", "Summary"],
        ["log", log.entries.length ? `Food log (${log.entries.length})` : "Food log"],
        ["queue", pendingCount ? `Queue (${pendingCount})` : "Queue"],
      ], section, (next) => showSection(next, true)));
      const content = section === "summary"
        ? h("div", { class: "stack section-panel" },
          waiting.length
            ? notice("info", `${waiting.length} ${waiting.length === 1 ? "meal is" : "meals are"} on the way to your iPhone and not in these totals yet.`)
            : null,
          summarySplit)
        : section === "log"
          ? h("div", { class: "stack section-panel panel-scroll compact" }, foodLogContent)
          : h("div", { class: "stack section-panel panel-scroll compact" },
            queueContent,
            caption("Relay saves queued meals on your iPhone on its next sync, usually within minutes while the app is open."));
      panel.replaceChildren(content);
      mount(panel);
      if (chosen) switcher.querySelector('[aria-pressed="true"]')?.focus();
    };
    showSection("summary", false);
    return page(
      h("div", { class: "hero-bar" }, hero("Meals", "What you eat, kept with the rest of your health data."), logButton),
      h("div", { class: "toolbar" }, stepper, switcher),
      macroTiles,
      panel,
    );
  }

  return page(
    hero("Meals", "What you eat, kept with the rest of your health data."),
    h("div", { class: "toolbar" }, stepper, logButton),
    macroTiles,
    waiting.length
      ? notice("info", `${waiting.length} ${waiting.length === 1 ? "meal is" : "meals are"} on the way to your iPhone and not in these totals yet. Relay adds ${waiting.length === 1 ? "it" : "them"} on its next sync.`)
      : null,
    summarySplit,
    sectionCaption("Food log"),
    foodLogContent,
    sectionCaption("Logged through Relay Hub"),
    queueContent,
    caption("Relay saves queued meals on your iPhone as food entries on its next sync, usually within minutes while the app is open."),
  );
}

async function cancelMeal(entry) {
  const label = entry.name || "this meal";
  const delivered = entry.status !== "pending";
  if (!window.confirm(delivered ? `Remove ${label} from your iPhone? Relay removes it on its next sync.` : `Cancel ${label}?`)) return;
  try {
    const { entry: updated } = await tool("cancel_entry", { entry_id: entry.id });
    toast({
      cancelled: "Cancelled. It never reached your iPhone.",
      delete_requested: "Relay removes it from your iPhone on its next sync.",
    }[updated.status] || "Nothing to change: this meal is already done.");
    render();
  } catch (error) {
    if (error instanceof SignedOut) return showSignIn();
    toast(error.message);
  }
}

function localInput(date) {
  const pad = (value) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

// The browser's own offset for the chosen local time, so "12:30" means 12:30 where you are.
function withOffset(local) {
  const offset = -new Date(local).getTimezoneOffset();
  const pad = (value) => String(Math.floor(Math.abs(value))).padStart(2, "0");
  return `${local}:00${offset >= 0 ? "+" : "-"}${pad(offset / 60)}:${pad(offset % 60)}`;
}

function newKey() {
  if (crypto.randomUUID) return crypto.randomUUID();
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function mealDialog(day, onLogged) {
  const now = new Date();
  const key = `web-${newKey()}`;
  let mealType = null;
  const field = (id, label, input, hint) => h("div", { class: "field" }, h("label", { for: id }, label, hint ? h("small", { text: hint }) : null), input);
  const amount = (id, max, required) => h("input", {
    id, name: id, type: "number", inputmode: "decimal", min: 0, max, step: "any", required, placeholder: required ? "0" : "optional",
  });
  const name = h("input", { id: "meal-name", name: "name", type: "text", maxlength: 120, placeholder: "optional", autocomplete: "off" });
  const when = h("input", {
    id: "meal-time", name: "consumed_at", type: "datetime-local", required: true,
    value: day ? `${day}T12:00` : localInput(now), max: localInput(now),
    min: localInput(new Date(now.getTime() - 30 * 24 * 3600 * 1000)),
  });
  const inputs = {
    energy_kcal: amount("meal-energy", 10000, true),
    protein_g: amount("meal-protein", 1000, true),
    carbohydrates_g: amount("meal-carbs", 1000, true),
    fat_g: amount("meal-fat", 1000, true),
    fiber_g: amount("meal-fiber", 200, false),
    sugar_g: amount("meal-sugar", 1000, false),
  };
  const hint = h("p", { class: "form-hint", "aria-live": "polite" });
  const problem = h("p", { class: "form-error", role: "alert", hidden: true });
  const submit = h("button", { class: "glass-button wide", type: "submit" }, icon("plus"), "Log meal");
  const types = segmented("Meal", [["breakfast", "Breakfast"], ["lunch", "Lunch"], ["dinner", "Dinner"], ["snack", "Snack"]], null, (value) => {
    mealType = mealType === value ? null : value;
    for (const button of types.querySelectorAll("button")) button.setAttribute("aria-pressed", String(button.dataset.value === mealType));
  });
  ["breakfast", "lunch", "dinner", "snack"].forEach((value, index) => { types.children[index].dataset.value = value; });

  const updateHint = () => {
    const value = (input) => (input.value === "" ? null : Number(input.value));
    const [energy, protein, carbs, fat] = ["energy_kcal", "protein_g", "carbohydrates_g", "fat_g"].map((item) => value(inputs[item]));
    if ([energy, protein, carbs, fat].some((item) => item === null)) return void (hint.textContent = "");
    const estimate = 4 * protein + 4 * carbs + 9 * fat;
    hint.textContent = Math.abs(estimate - energy) > Math.max(100, 0.35 * energy)
      ? `Protein, carbs and fat add up to about ${number(estimate)} kcal. Check the values before you save.`
      : `Protein, carbs and fat add up to about ${number(estimate)} kcal.`;
  };

  const form = h("form", { onInput: updateHint },
    h("div", { class: "sheet-head" },
      h("h2", { id: "meal-title", text: "Log a meal" }),
      h("button", { class: "round-button", type: "button", "aria-label": "Close", onClick: () => dialog.close() }, icon("close"))),
    h("div", { class: "rows" },
      field("meal-name", "Name", name),
      field("meal-time", "When", when)),
    h("div", { class: "toolbar" }, types),
    h("div", { class: "rows" },
      field("meal-energy", "Energy", inputs.energy_kcal, "kcal"),
      field("meal-protein", "Protein", inputs.protein_g, "g"),
      field("meal-carbs", "Carbohydrates", inputs.carbohydrates_g, "g"),
      field("meal-fat", "Fat", inputs.fat_g, "g"),
      field("meal-fiber", "Fiber", inputs.fiber_g, "g"),
      field("meal-sugar", "Sugar", inputs.sugar_g, "g")),
    hint, problem, submit,
    h("p", { class: "form-hint", text: "Totals for the whole portion. Relay saves the meal on your iPhone as one food entry on its next sync." }));

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (!form.reportValidity()) return;
    const args = { consumed_at: withOffset(when.value), idempotency_key: key };
    if (name.value.trim()) args.name = name.value.trim();
    if (mealType) args.meal_type = mealType;
    for (const [nutrient, input] of Object.entries(inputs)) if (input.value !== "") args[nutrient] = Number(input.value);
    submit.disabled = true;
    problem.hidden = true;
    try {
      const result = await tool("log_meal", args);
      dialog.close();
      toast(result.warnings?.length
        ? "Logged, but some values look unusual. Check them below, and cancel and log again if they're wrong."
        : "Logged. Relay saves it on your iPhone on its next sync.");
      onLogged();
    } catch (error) {
      if (error instanceof SignedOut) return showSignIn();
      problem.textContent = error.message;
      problem.hidden = false;
    } finally {
      submit.disabled = false;
    }
  });

  const dialog = h("dialog", { class: "sheet", "aria-labelledby": "meal-title" }, form);
  dialog.addEventListener("close", () => dialog.remove());
  document.body.append(dialog);
  dialog.showModal();
  name.focus();
}

// Desktop updates: the app checks GitHub in the background; the top bar offers what it found, one click installs it.

let updateTimer = null;

function showUpdate(update) {
  const previous = state.update;
  state.update = update || null;
  if (previous?.installing && update && !update.installing && update.error) toast(update.error);
  const ready = isDesktop() && Boolean(update?.available && update.version);
  updateButton.hidden = !ready;
  state.onUpdate?.(state.update);
  clearTimeout(updateTimer);
  if (!ready) return;
  updateButton.disabled = Boolean(update.installing);
  updateButton.replaceChildren(icon("download"), update.installing ? `Installing v${update.version}…` : `Update to v${update.version}`);
  updateButton.title = update.installing
    ? "Relay Hub restarts when the update is installed."
    : `Install Relay Hub v${update.version} and restart`;
  // Follow the installation, so a failed one gives its button back.
  if (update.installing) updateTimer = setTimeout(loadUpdate, 5000);
}

async function loadUpdate() {
  if (!isDesktop()) return;
  try {
    showUpdate(await desktopApi("/updates"));
  } catch {
    // Keep what is shown: the hub may be restarting into the update, and pages handle signing out themselves.
  }
}

async function installUpdate(version) {
  await desktopApi("/updates/install", {});
  showUpdate({ ...state.update, available: true, version, installing: true });
  toast(`Installing Relay Hub v${version}. It restarts when the update is in place.`);
}

// Server statistics

async function serverView() {
  const desktop = isDesktop();
  const stats = await request("/web/api/stats");
  const { storage, records, connections } = stats;
  const running = stats.running !== false;
  let runInBackground = stats.run_in_background !== false;
  let launchAtLogin = Boolean(stats.launch_at_login);
  if (desktop) {
    closeButton.title = runInBackground ? "Hide to menu bar" : "Quit Relay Hub";
  }
  const loadedAt = Date.now();
  const baseUptime = stats.uptime_seconds || 0;

  const uptimeTile = tile({
    title: "Time\nrunning",
    symbol: "clock",
    value: running ? formatUptime(baseUptime) : "Stopped",
    dot: running ? "ok" : "stale",
    caption: running ? `Started ${instant(stats.started_at, timeZone())}` : "Paused — iPhone & AI apps paused",
  });
  const uptimeStrong = uptimeTile.querySelector("strong");
  if (running) {
    let timer = null;
    const tick = () => {
      if (!uptimeStrong.isConnected) return clearInterval(timer);
      const elapsed = baseUptime + Math.floor((Date.now() - loadedAt) / 1000);
      uptimeStrong.textContent = formatUptime(elapsed);
      return undefined;
    };
    timer = setInterval(tick, 1000);
  }

  const hubAddress = stats.public_url || stats.local_url;
  const backupAction = desktop
    ? (() => {
      const button = h("button", { class: "row-action", type: "button" }, "Back up");
      button.addEventListener("click", () => desktopAction(button, async () => {
        const result = await desktopApi("/backup", {});
        toast(`Backed up to ${result.path}`);
        render();
      }));
      return button;
    })()
    : null;

  const serverControls = desktop
    ? (() => {
      const toggleButton = h(
        "button",
        { class: running ? "glass-button compact danger" : "glass-button compact primary", type: "button" },
        icon(running ? "stop" : "play"),
        running ? "Stop server" : "Start server",
      );
      toggleButton.addEventListener("click", () => desktopAction(toggleButton, async () => {
        await desktopApi(running ? "/stop" : "/start", {});
        toast(running ? "Server stopped. iPhone sync and AI apps are paused." : "Server started.");
        await render();
      }));
      const restartBtn = actionButton("Restart", "refresh", async () => {
        await desktopApi("/restart", {});
        await afterRestart("Relay Hub is restarting…");
      });
      const quitBtn = actionButton("Quit", "power", async () => {
        await desktopApi("/quit", {});
        toast("Quitting Relay Hub…");
      });
      return h("div", { class: "server-controls" }, toggleButton, restartBtn, quitBtn);
    })()
    : null;

  const backgroundRow = desktop
    ? (() => {
      const subText = (on) => (on
        ? "Closing the window hides to the menu bar"
        : "Closing the window stops Relay Hub and quits");
      const subElement = h("span", { class: "row-sub", text: subText(runInBackground) });
      const toggle = h("button", {
        class: "switch",
        type: "button",
        role: "switch",
        "aria-checked": String(runInBackground),
        "aria-label": "Keep running in background",
      });
      toggle.addEventListener("click", () => desktopAction(toggle, async () => {
        const next = !runInBackground;
        await desktopApi("/background", { enabled: next });
        runInBackground = next;
        toggle.setAttribute("aria-checked", String(next));
        subElement.textContent = subText(next);
        closeButton.title = next ? "Hide to menu bar" : "Quit Relay Hub";
        toast(next ? "Relay Hub will keep running in the menu bar when closed." : "Closing the window will now quit Relay Hub.");
      }));
      return h("div", { class: "row" },
        h("span", { class: "row-icon" }, icon("shield")),
        h("span", { class: "row-main" },
          h("span", { class: "row-title", text: "Keep running in background" }),
          subElement),
        toggle);
    })()
    : null;

  const launchAtLoginRow = desktop
    ? (() => {
      const subText = (on) => (on
        ? "Starts automatically when you log in"
        : "Open Relay Hub manually when needed");
      const subElement = h("span", { class: "row-sub", text: subText(launchAtLogin) });
      const toggle = h("button", {
        class: "switch",
        type: "button",
        role: "switch",
        "aria-checked": String(launchAtLogin),
        "aria-label": "Launch at login",
      });
      toggle.addEventListener("click", () => desktopAction(toggle, async () => {
        const next = !launchAtLogin;
        await desktopApi("/autostart", { enabled: next });
        launchAtLogin = next;
        toggle.setAttribute("aria-checked", String(next));
        subElement.textContent = subText(next);
        toast(next ? "Relay Hub will launch automatically at login." : "Launch at login turned off.");
      }));
      return h("div", { class: "row" },
        h("span", { class: "row-icon" }, icon("up")),
        h("span", { class: "row-main" },
          h("span", { class: "row-title", text: "Launch at login" }),
          subElement),
        toggle);
    })()
    : null;

  const updateAction = desktop
    ? (() => {
      const button = h("button", { class: "row-action", type: "button" }, "Check updates");
      let availableVersion = null;
      // The app checks in the background, so an update it found is ready to install straight away.
      const offer = (update) => {
        availableVersion = update?.available && update.version ? update.version : null;
        button.classList.toggle("primary", Boolean(availableVersion));
        button.disabled = Boolean(update?.installing);
        button.textContent = update?.installing ? "Installing…" : availableVersion ? `Install v${availableVersion}` : "Check updates";
      };
      offer(stats.update);
      // Follow the top bar's button, which installs the same update.
      state.onUpdate = (update) => { if (button.isConnected) offer(update); };
      showUpdate(stats.update);
      button.addEventListener("click", () => desktopAction(button, async () => {
        if (availableVersion) {
          button.textContent = "Installing…";
          try {
            await installUpdate(availableVersion);
          } catch (error) {
            offer(state.update);
            throw error;
          }
          return;
        }
        button.textContent = "Checking…";
        try {
          const result = await desktopApi("/updates/check", {});
          showUpdate(result);
          if (result.available && result.version) {
            offer(result);
            toast(`Relay Hub v${result.version} is available. Click Install to update.`);
          } else {
            button.textContent = "Up to date";
            toast(`Relay Hub v${result.current_version || stats.version} is up to date.`);
            setTimeout(() => { if (!availableVersion && button.isConnected) button.textContent = "Check updates"; }, 4000);
          }
        } catch (error) {
          button.textContent = "Check updates";
          throw error;
        }
      }).then(() => { button.disabled = Boolean(state.update?.installing); }));
      return button;
    })()
    : null;

  const noun = (count, single, plural) => `${number(count)} ${count === 1 ? single : plural}`;
  const recordsSummary = [
    noun(records.samples, "sample", "samples"),
    noun(records.workouts, "workout", "workouts"),
    noun(records.food_entries, "meal", "meals"),
    noun(records.daily_stats, "daily summary", "daily summaries"),
  ].join(" · ");
  const connectedSummary = [
    noun(connections.devices, "iPhone", "iPhones"),
    noun(connections.agents, "AI app", "AI apps"),
    connections.web_sessions ? noun(connections.web_sessions, "browser", "browsers") : null,
    records.last_upload_at ? `Last sync ${ago(records.last_upload_at)}` : "Not synced yet",
  ].filter(Boolean).join(" · ");

  return page(
    h("div", { class: "hero-bar" },
      hero("Server", running
        ? "Live status, storage, and activity for this hub."
        : "Server is stopped. Start it again to resume iPhone sync and AI apps."),
      serverControls),
    tiles([
      uptimeTile,
      tile({
        title: "Storage\nused",
        symbol: "drive",
        value: formatBytes(storage.total_bytes),
        caption: `Database · ${formatBytes(storage.database_bytes)}`,
      }),
      tile({
        title: "Health\nrecords",
        symbol: "heart",
        value: number(records.total),
        caption: `${noun(records.data_types, "data type", "data types")} · ${noun(records.uploads, "upload", "uploads")}`,
      }),
      tile({
        title: "Requests\nhandled",
        symbol: "wave",
        value: number(stats.requests),
        caption: connections.pending_writes
          ? `${noun(connections.pending_writes, "write", "writes")} queued`
          : "Since startup · queue clear",
      }),
    ], true),
    h("div", { class: "split equal" },
      h("div", { class: "stack" },
        sectionCaption("Storage & data"),
        rows(
          row({
            symbol: "drive",
            title: "Database",
            sub: storage.wal_bytes > 0 ? `Main ${formatBytes(storage.database_main_bytes)} · WAL ${formatBytes(storage.wal_bytes)}` : "SQLite database",
            detail: formatBytes(storage.database_bytes),
            value: true,
          }),
          row({
            symbol: "list",
            title: "Activity log",
            sub: storage.log_bytes > 0 ? "relay-hub.log" : "No log file yet",
            detail: formatBytes(storage.log_bytes),
            value: true,
          }),
          row({
            symbol: "shield",
            title: "Backups",
            sub: storage.backups_count ? `${noun(storage.backups_count, "backup", "backups")} · ${formatBytes(storage.backups_bytes)}` : "No backups yet",
            trailing: backupAction,
            detail: backupAction ? null : formatBytes(storage.backups_bytes),
          }),
          row({
            symbol: "heart",
            title: "Stored records",
            sub: recordsSummary,
            detail: number(records.total),
            value: true,
          }),
        )),
      h("div", { class: "stack" },
        sectionCaption(desktop ? "Server & startup" : "Network & connections"),
        rows(
          row({
            symbol: "server",
            title: "Hub status",
            sub: `${running ? "Online" : "Stopped"} · v${stats.version} · ${connectedSummary}`,
            trailing: h("span", { class: "row-trailing" },
              updateAction,
              h("span", { class: running ? "dot" : "dot stale" })),
          }),
          backgroundRow,
          launchAtLoginRow,
          row({
            symbol: "globe",
            title: "Hub address",
            sub: hubAddress,
            trailing: copyButton(hubAddress, "the hub address"),
          }),
        ))),
  );
}

// Hub

async function hubView() {
  const desktop = isDesktop();
  const [status, agents] = await Promise.all([tool("get_sync_status"), request("/web/api/agents")]);
  const queue = Object.entries(status.queue).filter(([, count]) => count);
  const connected = agents.agents.length;
  const access = (device) => {
    const meal = device.write_access?.meal;
    return meal === "authorized" ? "Meals: allowed" : meal ? `Meals: ${sentence(meal).toLowerCase()}` : "Meals: not reported yet";
  };
  return page(
    hero("Hub", desktop ? `Your server, your rules. · Relay Hub ${state.session.version}` : "Your server, your rules."),
    h("div", { class: "split equal" },
      h("div", { class: "stack" },
        sectionCaption("Relay Hub"),
        rows(
          desktop ? row({ symbol: "gear", title: "Setup", sub: "Tailscale, iPhone pairing, AI apps and settings", href: "#/hub/setup" }) : null,
          row({ symbol: "server", title: "Server statistics", sub: "Time running, storage size and activity", href: "#/server" }),
          row({ symbol: "drive", title: "Status", detail: "Online", trailing: h("span", { class: "dot" }) }),
          row({ symbol: "globe", title: "Time zone", detail: status.time_zone }),
          row({ symbol: "clock", title: "Last full sync", detail: status.synced_at ? `${instant(status.synced_at, timeZone())} · ${ago(status.synced_at)}` : "Not yet" }),
        ),
        sectionCaption("Paired iPhone"),
        status.devices.length
          ? rows(status.devices.map((device) => row({
            symbol: "phone",
            title: device.name,
            sub: [
              `Uploaded ${device.synced_at ? instant(device.synced_at, timeZone()) : "not yet"} · checked in ${device.last_pull_at ? instant(device.last_pull_at, timeZone()) : "not yet"}`,
              access(device),
            ],
            detail: device.app_version ? `Relay ${device.app_version}` : null,
          })))
          : rows(desktop
            ? row({ symbol: "phone", title: "No iPhone paired", sub: "Pair your iPhone in a few steps.", href: "#/hub/setup" })
            : row({ symbol: "phone", title: "No iPhone paired", sub: "On the server, run relay-hub pair-device and enter the code in Relay." }))),
      h("div", { class: "stack" },
        sectionCaption("AI apps"),
        rows(row({
          symbol: "link",
          title: "Connect an AI app",
          sub: connected ? `${connected} connected · click Link MCP to add another` : "Click Link MCP and paste into any AI app",
          href: "#/hub/agents",
        })),
        sectionCaption("Meal queue"),
        queue.length
          ? rows(queue.map(([status, count]) => row({ title: (STATUS[status] || [sentence(status)])[0], detail: number(count), value: true, trailing: null })))
          : rows(row({ symbol: "fork", title: "No meals logged through the hub yet" })),
        sectionCaption(desktop ? "This computer" : "This browser"),
        desktop
          ? rows(row({ symbol: "browser", title: "Relay Hub app", sub: "Opens signed in on this computer. Other browsers sign in with a one-time code from Setup." }))
          : rows(
            row({ symbol: "browser", title: `Signed in as ${state.session.name}`, sub: "Stays signed in while you use it at least once a month." }),
            row({ symbol: "logout", title: "Sign out", onClick: signOut }),
          ))),
    desktop ? null : caption("Pair an iPhone with relay-hub pair-device and sign in another browser with relay-hub web-login. List and revoke them with relay-hub devices and relay-hub web-sessions."),
    desktop ? null : h("div", { class: "footer-mark" }, pixel("heart"), h("p", { text: "Your data. Your server." })),
    desktop ? null : caption(`Relay Hub ${state.session.version}`),
  );
}

// Connect an AI app: install the Claude Code or Codex plugin, connect any MCP client, and approve OAuth sign-ins.

async function copyText(text, what) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`Copied ${what}.`);
    return true;
  } catch {
    // The desktop app's window may not get clipboard access on http://127.0.0.1; the app copies instead.
  }
  if (isDesktop()) {
    try {
      await desktopApi("/copy", { text });
      toast(`Copied ${what}.`);
      return true;
    } catch {
      // Fall through to the hint.
    }
  }
  toast("This browser didn't allow copying. Select the text instead.");
  return false;
}

function copyButton(text, what) {
  const button = h("button", { class: "row-action", type: "button", "aria-label": `Copy ${what}` }, icon("copy"), "Copy");
  button.addEventListener("click", () => copyText(text, what));
  return button;
}

// Each command is a list of parts, shown one per line with shell continuations and copied as one line.
const oneLine = (commands) => commands.map((parts) => [parts].flat().join(" ")).join("\n");

function command(commands, what) {
  const shown = commands.map((parts) => [parts].flat().join(" \\\n    ")).join("\n");
  return h("div", { class: "command" }, h("code", { text: shown }), copyButton(oneLine(commands), what));
}

function snippet(text, what) {
  return h("div", { class: "command" }, h("code", { text }), copyButton(text, what));
}

function step(number, title, ...children) {
  return h("li", { class: "step" },
    h("span", { class: "step-number", "aria-hidden": "true", text: String(number) }),
    h("div", { class: "step-body" }, h("strong", { text: title }), children));
}

function mcpClientCard(info, requestedClient) {
  const install = info.install;
  const marketplace = info.marketplace_url;
  const claude = [[`claude plugin install ${info.plugin}`, `--marketplace ${marketplace}`]];
  const codex = [["codex plugin marketplace add", marketplace], `codex plugin add ${info.plugin}@${info.marketplace}`];
  const prompt = (commands, after) => `Install the Relay Hub plugin from my own Relay Hub. Run ${commands.length > 1 ? "these commands" : "this command"}:\n\n${oneLine(commands)}\n\nThen tell me ${after}`;
  const claudePrompt = prompt(claude, "to run /reload-plugins, and then /mcp to sign in to relay-hub.");
  const codexPrompt = prompt(codex, "to run codex mcp login relay-hub to sign in.");
  const clients = [
    {
      key: "claude_code",
      tab: "Claude Code",
      name: "Claude Code",
      symbol: "terminal",
      subtitle: "Installs the relay-hub MCP server plus the health & dashboards skills.",
      link: `claude-cli://open?q=${encodeURIComponent(claudePrompt)}`,
      linkLabel: "Install in Claude Code",
      steps: [
        step(1, "Or install from a terminal",
          command(claude, "the Claude Code install command")),
        step(2, "Sign in",
          h("p", {}, "Run ", h("code", { text: "/mcp" }), ", choose ", h("code", { text: info.plugin }),
            ", and pick Authenticate. Relay Hub pops up automatically so you can click Allow.")),
      ],
    },
    {
      key: "codex",
      tab: "Codex",
      name: "Codex",
      symbol: "terminal",
      subtitle: "Installs the relay-hub MCP server plus the health & dashboards skills.",
      link: `codex://new?prompt=${encodeURIComponent(codexPrompt)}`,
      linkLabel: "Install in Codex",
      steps: [
        step(1, "Or install from a terminal",
          command(codex, "the Codex install command")),
        step(2, "Sign in",
          command(["codex mcp login relay-hub"], "the Codex sign-in command"),
          h("p", { text: "Relay Hub pops up automatically so you can click Allow." })),
      ],
    },
    {
      key: "cursor",
      tab: "Cursor",
      name: "Cursor",
      symbol: "terminal",
      subtitle: "One-click install or ~/.cursor/mcp.json, signed in with OAuth.",
      link: install.cursor.deeplink,
      linkLabel: "Install in Cursor",
      linkCaption: "Opens Cursor with relay-hub pre-filled. Confirm Install, then click Connect to sign in.",
      steps: [
        step(1, "Or add to ~/.cursor/mcp.json",
          snippet(install.cursor.config, "the Cursor MCP configuration")),
        step(2, "Sign in",
          h("p", {}, "In Cursor Settings → Tools & MCP, click ", h("strong", { text: "Connect" }),
            " next to ", h("code", { text: info.plugin }), ". Your browser opens this hub to approve it."),
          h("p", { class: "step-note", text: "If the sign-in never comes back to Cursor, connect it with the token instead, under Clients without OAuth." })),
      ],
    },
    {
      key: "vscode",
      tab: "VS Code",
      name: "VS Code",
      symbol: "terminal",
      subtitle: "One-click install or mcp.json, signed in with OAuth.",
      link: install.vscode.deeplink,
      linkLabel: "Install in VS Code",
      linkCaption: "Opens VS Code to review and add the relay-hub MCP server.",
      steps: [
        step(1, "Or add to mcp.json",
          h("p", {}, "Run ", h("strong", { text: "MCP: Open User Configuration" }),
            " from the Command Palette (or edit ", h("code", { text: ".vscode/mcp.json" }), "):"),
          snippet(install.vscode.config, "the VS Code MCP configuration")),
        step(2, "Sign in",
          h("p", { text: "Start relay-hub from the MCP servers list. VS Code prompts to sign in and opens this hub in your browser." }),
          h("p", { class: "step-note" }, "This is VS Code's own MCP configuration. The Copilot CLI reads ",
            h("code", { text: "~/.copilot/mcp-config.json" }), " instead: use the Any MCP app snippet there.")),
      ],
    },
    {
      key: "gemini_cli",
      tab: "Gemini CLI",
      name: "Gemini CLI",
      symbol: "terminal",
      subtitle: "Streamable HTTP via httpUrl, signed in with OAuth.",
      steps: [
        step(1, "Add from a terminal",
          command([[install.gemini_cli.command]], "the Gemini CLI install command"),
          h("p", {}, "Or add to ", h("code", { text: "~/.gemini/settings.json" }), ":"),
          snippet(install.gemini_cli.config, "the Gemini CLI settings snippet")),
        step(2, "Sign in",
          h("p", {}, "In Gemini CLI, run ", h("code", { text: `/mcp auth ${info.plugin}` }),
            ". Your browser opens this hub to approve it.")),
      ],
    },
    {
      key: "windsurf",
      tab: "Windsurf",
      name: "Windsurf",
      symbol: "terminal",
      subtitle: "Cascade MCP server via serverUrl, signed in with OAuth.",
      steps: [
        step(1, "Add to mcp_config.json",
          h("p", {}, "In Cascade's MCP panel, choose ", h("strong", { text: "Open MCP config file" }),
            " and add this to the file it opens:"),
          snippet(install.windsurf.config, "the Windsurf MCP configuration")),
        step(2, "Sign in",
          h("p", { text: "Refresh MCP servers in Cascade. Windsurf opens this hub in your browser to approve the connection." })),
      ],
    },
    {
      key: "claude_desktop",
      tab: "Claude Desktop",
      name: "Claude Desktop",
      symbol: "browser",
      subtitle: install.claude_desktop.local
        ? "Relay Hub's own MCP server on this computer. No Node.js needed."
        : "Local bridge over your tailnet using mcp-remote (Node.js 20.18.1 or later).",
      steps: [
        step(1, "Add to claude_desktop_config.json",
          h("p", {}, "Open ", h("strong", { text: "Settings → Developer → Edit Config" }),
            " (", h("code", { text: "~/Library/Application Support/Claude/claude_desktop_config.json" }), " on macOS):"),
          snippet(install.claude_desktop.config, "the Claude Desktop configuration")),
        install.claude_desktop.local
          ? step(2, "Restart Claude Desktop",
            h("p", { text: "Quit and reopen Claude Desktop. It starts Relay Hub's MCP server whenever it needs it, so there is nothing to sign in to. Keep Relay Hub running." }))
          : step(2, "Restart and sign in",
            h("p", {}, "Quit and reopen Claude Desktop. ", h("code", { text: "mcp-remote" }),
              " opens this hub in your browser to sign in. Cloud Connectors run on Anthropic's servers and cannot reach a private tailnet.")),
      ],
    },
    {
      key: "mcp_json",
      tab: "Any MCP app",
      name: "Any other MCP app",
      symbol: "globe",
      subtitle: "Standard mcpServers JSON for streamable HTTP clients with OAuth 2.1.",
      steps: [
        step(1, "Add the MCP server",
          snippet(install.mcp_json.config, "the mcpServers JSON configuration")),
        step(2, "Approve in your browser",
          h("p", {}, "Relay Hub is its own OAuth 2.1 server (dynamic client registration and PKCE, ",
            h("code", { text: "http://localhost" }), " or ", h("code", { text: "http://127.0.0.1" }),
            " callbacks). When the app connects, approve it here.")),
      ],
    },
  ];

  const panel = h("div", { class: "agent-panel" });
  const pills = h("div", { class: "client-pills", role: "group", "aria-label": "MCP app" });
  const selectClient = (key, focusButton) => {
    const chosen = clients.find((item) => item.key === key) || clients[0];
    for (const button of pills.querySelectorAll("button")) {
      button.setAttribute("aria-pressed", String(button.dataset.client === chosen.key));
    }
    panel.replaceChildren(...[
      h("div", { class: "agent-head manual-head" },
        h("span", { class: "symbol" }, icon(chosen.symbol)),
        h("div", { class: "agent-head-copy" }, h("h3", { text: chosen.name }), h("p", { text: chosen.subtitle })),
        chosen.link ? h("a", { class: "glass-button compact primary manual-cta", href: chosen.link }, icon("link"), chosen.linkLabel) : null),
      h("ol", { class: "steps manual-steps" }, chosen.steps),
    ].filter(Boolean));
    if (focusButton) pills.querySelector('[aria-pressed="true"]')?.focus();
  };
  for (const client of clients) {
    pills.append(h("button", {
      type: "button",
      dataset: { client: client.key },
      "aria-pressed": "false",
      onClick: () => selectClient(client.key, true),
    }, client.tab));
  }
  selectClient(requestedClient, false);
  return h("section", { class: "card smoked agent manual-card", "aria-label": "Manual MCP setup" }, pills, panel);
}

function bearerTokenCard(mcpUrl, tokenEnv) {
  return h("section", { class: "card smoked agent", "aria-label": "Bearer token for clients without OAuth" },
    h("div", { class: "agent-head" },
      h("span", { class: "symbol" }, icon("lock")),
      h("div", {},
        h("h2", { text: "Clients without OAuth" }),
        h("p", { text: "Use the static bearer token when an app cannot sign in through your browser." }))),
    isDesktop()
      ? h("p", { class: "step-note" }, "Send ", h("code", { text: `Authorization: Bearer <${tokenEnv}>` }),
        " to ", h("code", { text: mcpUrl }), ". The token is never shown on this page: it is ",
        h("code", { text: "mcp_token" }), " in ", h("code", { text: "config.json" }),
        " in Relay Hub's data folder (Hub, Setup, Data folder).")
      : h("p", { class: "step-note" }, "Send ", h("code", { text: `Authorization: Bearer <${tokenEnv}>` }),
        " to ", h("code", { text: mcpUrl }), ". The token is never shown on this page: read ",
        h("code", { text: tokenEnv }), " from ", h("code", { text: "server/.env" }),
        " (or ", h("code", { text: `${tokenEnv}_FILE` }), ") on your Relay Hub server, or create one during setup with ",
        h("code", { text: "relay-hub generate-token" }), "."),
    h("p", { class: "step-note" }, "To keep the token out of a config file, put it in an environment variable. Claude Code reads it as ",
      h("code", { text: `\${${tokenEnv}}` }), ", Cursor and Windsurf as ", h("code", { text: `\${env:${tokenEnv}}` }),
      ". In other apps, use their secret or environment-variable setting where they have one rather than writing the token into a file."));
}

function buildLinkMcpMarkdown({ mcpUrl, marketplaceUrl, stdio }) {
  const details = [
    "- **Server name:** `relay-hub`",
    `- **MCP URL (Streamable HTTP, OAuth 2.1):** \`${mcpUrl}\``,
  ];
  if (marketplaceUrl) {
    details.push(`- **Plugin & skills Git repo:** \`${marketplaceUrl}\` (contains \`plugins/relay-hub/skills/health/SKILL.md\` and \`plugins/relay-hub/skills/dashboards/SKILL.md\`)`);
  }
  if (Array.isArray(stdio) && stdio.length > 0) {
    const [cmd, ...args] = stdio;
    details.push(`- **Local stdio fallback** (only if your app does not support HTTP/OAuth MCP servers): \`${JSON.stringify({ command: cmd, args })}\``);
  }
  const steps = [
    "1. **Add the `relay-hub` MCP server** using the native method for your AI app/harness:",
    `   - Prefer adding \`relay-hub\` as a **Streamable HTTP** MCP server at \`${mcpUrl}\` with **OAuth 2.1** (no API key or bearer token needed).`,
    marketplaceUrl
      ? `   - **Claude Code:** run \`claude plugin install relay-hub --marketplace ${marketplaceUrl}\`, then tell me to run \`/reload-plugins\` and \`/mcp\` to approve.`
      : null,
    marketplaceUrl
      ? `   - **Codex:** run \`codex plugin marketplace add ${marketplaceUrl}\` and \`codex plugin add relay-hub@relay-hub\`, then run \`codex mcp login relay-hub\`.`
      : null,
    "   - **Cursor / VS Code / Windsurf / Gemini CLI / OpenCode / Grokbot / other MCP apps:** register `relay-hub` with the MCP URL above (or use the local stdio command only if HTTP/OAuth is unsupported).",
    marketplaceUrl
      ? `2. **Install the Relay skills** (if your harness supports skills and didn't already get them from the plugin): clone \`${marketplaceUrl}\` and install \`health/SKILL.md\` and \`dashboards/SKILL.md\`.`
      : null,
    "3. **Sign in & verify:** Start OAuth sign-in if needed — Relay Hub will pop up on my computer so I just click **Allow**. Once connected, call `get_sync_status` to confirm it works and let me know we're ready!",
  ].filter(Boolean);

  return [
    "Connect my personal **Relay Hub** MCP server to this AI app (and install the Relay skills if supported) so you can read my health data, log meals, and build custom dashboards.",
    "",
    "## Relay Hub details",
    ...details,
    "",
    "## What to do",
    ...steps,
  ].join("\n");
}

function linkMcpPanel({ mcpUrl, marketplaceUrl, stdio, heading = "Connect any AI app in one paste", subtitle = "Click Link MCP, then paste into Claude, Codex, Cursor, ChatGPT, Grokbot, or any AI assistant. It handles its own setup and skills." }) {
  const markdown = buildLinkMcpMarkdown({ mcpUrl, marketplaceUrl, stdio });
  const label = h("span", { text: "Link MCP" });
  const iconBox = h("span", { class: "link-mcp-icon" }, icon("link"));
  let resetTimer = null;
  const button = h("button", { class: "glass-button primary link-mcp-button", type: "button" }, iconBox, label);
  button.addEventListener("click", async () => {
    const copied = await copyText(markdown, "MCP instructions — paste into any AI app");
    if (!copied) return;
    iconBox.replaceChildren(icon("check"));
    label.textContent = "Copied — paste into any AI app";
    button.classList.add("copied");
    clearTimeout(resetTimer);
    resetTimer = setTimeout(() => {
      if (!button.isConnected) return;
      iconBox.replaceChildren(icon("link"));
      label.textContent = "Link MCP";
      button.classList.remove("copied");
    }, 2600);
  });

  const steps = h("div", { class: "link-mcp-steps" },
    h("div", { class: "link-mcp-step" },
      h("span", { class: "step-number", "aria-hidden": "true", text: "1" }),
      h("div", {}, h("strong", { text: "Click Link MCP" }), h("p", { text: "Copies a ready-made setup prompt." }))),
    h("div", { class: "link-mcp-step" },
      h("span", { class: "step-number", "aria-hidden": "true", text: "2" }),
      h("div", {}, h("strong", { text: "Paste into any AI app" }), h("p", { text: "Your agent configures MCP & skills itself." }))),
    h("div", { class: "link-mcp-step" },
      h("span", { class: "step-number", "aria-hidden": "true", text: "3" }),
      h("div", {}, h("strong", { text: "Click Allow" }), h("p", { text: "Relay Hub pops up to approve access." }))));

  const preview = h("details", { class: "mcp-preview" },
    h("summary", { text: "Preview copied instructions" }),
    h("pre", { text: markdown }));

  return h("div", { class: "link-mcp-hero" },
    heading ? h("div", { class: "link-mcp-copy" }, h("h2", { text: heading }), h("p", { text: subtitle })) : null,
    h("div", { class: "link-mcp-cta" },
      button,
      h("code", { class: "pairing-url", text: mcpUrl })),
    steps,
    preview);
}

function localStdioFromInstall(install) {
  if (!install?.claude_desktop?.local || !install.claude_desktop.config) return null;
  try {
    const parsed = JSON.parse(install.claude_desktop.config);
    const server = parsed?.mcpServers?.["relay-hub"];
    if (server?.command) return [server.command, ...(Array.isArray(server.args) ? server.args : [])];
  } catch {
    // Ignore malformed preview data.
  }
  return null;
}

async function agentsView(params) {
  const info = await request("/web/api/agents");
  const back = ["#/hub", "Hub"];
  const intro = "Ask an AI app about your health data and let it log meals over MCP. Apps that sign in with OAuth keep no secret in their config: each one opens this page so you can approve it.";
  const tokenEnv = info.token_env || "RELAY_HUB_MCP_TOKEN";
  if (!info.sign_in) {
    const fallbackUrl = `${location.origin}/mcp`;
    return page(
      hero("Connect an AI app", intro, back),
      notice("warning", "OAuth sign-in and one-click install are off. Set RELAY_HUB_PUBLIC_URL on the server to this hub's address, such as https://hub.your-tailnet.ts.net:8443, and restart Relay Hub."),
      sectionCaption("MCP server"),
      rows(row({ symbol: "globe", title: "MCP server URL", sub: fallbackUrl, trailing: copyButton(fallbackUrl, "the MCP server URL") })),
      bearerTokenCard(fallbackUrl, tokenEnv));
  }
  const marketplace = info.marketplace_url;
  const disconnect = async (agent) => {
    if (!window.confirm(`Disconnect ${agent.name}? It loses access at once and has to sign in again.`)) return;
    try {
      await request(`/web/api/agents/${encodeURIComponent(agent.id)}/revoke`, {});
      toast(`${agent.name} is disconnected.`);
      render();
    } catch (error) {
      if (error instanceof SignedOut) return showSignIn();
      toast(error.message);
    }
  };

  const mcpUrlRow = rows(row({
    symbol: "globe",
    title: "MCP server URL",
    sub: `${info.mcp_url} · streamable HTTP with OAuth 2.1`,
    trailing: copyButton(info.mcp_url, "the MCP server URL"),
  }));
  const clientCard = mcpClientCard(info, params?.get("client"));
  const tokenCard = bearerTokenCard(info.mcp_url, tokenEnv);
  const connectedList = info.agents.length
    ? rows(info.agents.map((agent) => row({
      symbol: "terminal",
      title: agent.name,
      sub: `Connected ${instant(agent.created_at, timeZone())} · last used ${ago(agent.last_used_at)}`,
      trailing: h("button", { class: "row-action", type: "button", onClick: () => disconnect(agent) }, "Disconnect"),
    })))
    : rows(row({ symbol: "terminal", title: "No app connected yet", sub: "Apps appear here once you approve their sign-in." }));

  const stdio = localStdioFromInstall(info.install);
  const linkCard = h("section", { class: "card smoked link-mcp-card", "aria-label": "Link MCP" },
    linkMcpPanel({ mcpUrl: info.mcp_url, marketplaceUrl: marketplace, stdio }));

  if (isDesktop()) {
    const switcher = h("div");
    const panel = h("div", { class: "stack" });
    const showSection = (section, chosen) => {
      switcher.replaceChildren(segmented("AI apps section", [
        ["link", "Link MCP"],
        ["connected", info.agents.length ? `Connected (${info.agents.length})` : "Connected"],
        ["manual", "Manual setup"],
      ], section, (next) => showSection(next, true)));
      const content = section === "link"
        ? h("div", { class: "stack section-panel" }, linkCard)
        : section === "connected"
          ? h("div", { class: "stack section-panel" },
            sectionCaption("Connected apps"),
            connectedList,
            tokenCard)
          : h("div", { class: "stack section-panel manual-panel" }, mcpUrlRow, clientCard);
      panel.replaceChildren(content);
      if (chosen) switcher.querySelector('[aria-pressed="true"]')?.focus();
    };
    showSection(params?.get("client") ? "manual" : "link", false);
    return page(
      h("div", { class: "hero-bar" }, hero("Connect an AI app", "Paste one prompt into any assistant to connect Relay Hub.", back), switcher),
      panel,
    );
  }

  return page(
    hero("Connect an AI app", intro, back),
    linkCard,
    sectionCaption("Connected apps"),
    connectedList,
    h("details", { class: "mcp-preview manual-disclosure" },
      h("summary", { text: "Manual per-app setup & bearer token" }),
      h("div", { class: "stack" }, mcpUrlRow, clientCard, tokenCard)),
    caption("Only devices on your tailnet can reach this hub, and OAuth sign-ins may only return to localhost on your own computer."),
  );
}

async function connectView(requestId) {
  const shell = (...children) => h("div", { class: "signin" }, h("div", { class: "card smoked consent" }, pixel("heart"), children));
  let details;
  try {
    details = await request(`/web/api/connect/${encodeURIComponent(requestId)}`);
  } catch (error) {
    if (error instanceof SignedOut) throw error;
    return shell(h("h1", { text: "Sign-in expired" }), h("p", { text: error.message }),
      h("a", { class: "glass-button wide", href: "#/hub/agents" }, "Connect an AI app"));
  }
  const problem = h("p", { class: "form-error", role: "alert", hidden: true });
  const decide = async (allow) => {
    for (const button of buttons.querySelectorAll("button")) button.disabled = true;
    try {
      const { redirect, handed_off: handedOff } = await request(`/web/api/connect/${encodeURIComponent(requestId)}`, { allow });
      status.textContent = allow
        ? (handedOff ? `Approved! Completing sign-in for ${details.name}…` : `Approved. Returning you to ${details.name}…`)
        : "Denied. Returning you to the app…";
      status.hidden = false;
      if (handedOff) {
        setTimeout(() => navigate("#/hub/agents", true), 1200);
      } else {
        // Back to the agent's own sign-in page on this computer, which finishes the sign-in.
        location.replace(redirect);
        if (isDesktop()) {
          setTimeout(() => navigate("#/hub/agents", true), 1400);
        }
      }
    } catch (error) {
      if (error instanceof SignedOut) return showSignIn();
      problem.textContent = error.message;
      problem.hidden = false;
    }
  };
  const status = h("p", { class: "consent-status", role: "status", hidden: true });
  const buttons = h("div", { class: "consent-buttons" },
    h("button", { class: "glass-button compact", type: "button", onClick: () => decide(false) }, "Deny"),
    h("button", { class: "glass-button compact primary", type: "button", onClick: () => decide(true) }, icon("shield"), "Allow"));
  return shell(
    h("h1", { text: `Connect ${details.name}?` }),
    h("p", {}, h("strong", { text: details.name }), " wants to use your Relay Hub. It will be able to:"),
    h("ul", { class: "consent-list" },
      h("li", {}, icon("check"), "Read your health data: activity, sleep, workouts, body measurements and nutrition"),
      h("li", {}, icon("check"), "Log meals, which Relay then saves on your iPhone")),
    details.remote
      ? notice("warning", `Remote HTTPS callback: sign-in returns to ${details.returns_to}. Only allow this if you recognize this app and just started connecting it.`)
      : h("p", { class: "consent-detail" }, "It signs in on this computer, at ", h("code", { text: details.returns_to }),
        ". Only allow it if you just started signing in from your app."),
    problem, status, buttons,
    h("p", { class: "consent-detail", text: "You can disconnect it at any time under Hub, Connect an AI app." }));
}

// Desktop setup: Tailscale, pairing an iPhone, AI apps and settings. Only in the Relay Hub desktop app, whose
// window is the only one the /web/api/desktop endpoints answer.

const CLAUDE_CONFIG_PATHS = {
  macos: "~/Library/Application Support/Claude/claude_desktop_config.json",
  windows: "%APPDATA%\\Claude\\claude_desktop_config.json",
  linux: "~/.config/Claude/claude_desktop_config.json",
};

const pause = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds));

function setupBanner() {
  return h("a", { class: "notice smoked info setup-banner", href: "#/hub/setup" },
    icon("phone"),
    h("span", {}, h("strong", { text: "Finish setting up Relay Hub. " }), "Connect Tailscale and pair your iPhone in a few steps."),
    h("span", { class: "chevron" }, icon("chevron")));
}

// The hub restarts after some settings change: wait until it answers again, then show fresh data.
async function afterRestart(message) {
  toast(message);
  await pause(700);
  for (let attempt = 0; attempt < 60; attempt++) {
    try {
      if ((await fetch("/healthz", { cache: "no-store" })).ok) break;
    } catch {
      // Still restarting.
    }
    await pause(250);
  }
  try {
    state.session = await request("/web/api/session");
  } catch {
    // render() shows any problem.
  }
  state.types = null;
  render();
}

// Run a desktop action from a button, keeping the button disabled while it runs.
async function desktopAction(button, run) {
  button.disabled = true;
  try {
    await run();
  } catch (error) {
    if (error instanceof SignedOut) return showSignIn();
    toast(error.message);
  } finally {
    button.disabled = false;
  }
}

function actionButton(text, symbol, onClick, primary) {
  const button = h("button", { class: primary ? "glass-button compact primary" : "glass-button compact", type: "button" }, icon(symbol), text);
  button.addEventListener("click", () => desktopAction(button, () => onClick(button)));
  return button;
}

// Links leave the window: the desktop app opens them in the browser or the app they belong to.
const linkButton = (href, text, symbol = "link") => h("a", { class: "glass-button compact", href }, icon(symbol), text);

function statusRow(kind, title, sub, trailing) {
  const symbol = { good: "check", warn: "alert", wait: "hourglass" }[kind];
  return h("div", { class: "row" },
    h("span", { class: `row-icon status-${kind}` }, icon(symbol)),
    h("span", { class: "row-main" }, h("span", { class: "row-title", text: title }), sub ? h("span", { class: "row-sub", text: sub }) : null),
    trailing || null);
}

function setupCard(number, title, subtitle, done, ...children) {
  return h("section", { class: "card smoked setup-card", "aria-label": title },
    h("div", { class: "setup-head" },
      h("span", { class: done ? "setup-number done" : "setup-number", "aria-hidden": "true" }, done ? icon("check") : String(number)),
      h("div", {}, h("h2", { text: title }), subtitle ? h("p", { text: subtitle }) : null)),
    children);
}

function tailscaleStep(tailscale) {
  const serve = tailscale.serve || {};
  const result = h("div", { class: "setup-result", "aria-live": "polite" });
  const actions = h("div", { class: "button-row" });
  const status = [];

  const showProblem = (outcome) => {
    const parts = [notice("warning", outcome.error || "Tailscale could not turn on Serve.")];
    if (outcome.action === "conflict" && outcome.conflict) {
      parts.push(h("div", { class: "button-row" },
        actionButton(`Use port ${outcome.suggested_port}`, "check", () => enable(outcome.suggested_port, false), true),
        actionButton(`Replace port ${outcome.conflict.https_port}`, "refresh", () => enable(outcome.conflict.https_port, true))));
      parts.push(h("p", { class: "step-note", text: `Replacing stops ${outcome.conflict.target} from being served on your tailnet.` }));
    }
    if (outcome.action === "operator" && outcome.command) parts.push(command([outcome.command], "the Tailscale command"));
    if (outcome.url) parts.push(h("div", { class: "button-row" }, linkButton(outcome.url, outcome.action === "install" ? "Get Tailscale" : "Open Tailscale")));
    if (outcome.detail) parts.push(h("p", { class: "step-note", text: outcome.detail }));
    result.replaceChildren(...parts);
  };

  const enable = async (port, replace) => {
    result.replaceChildren(h("p", { class: "step-note", text: "Turning on Tailscale Serve…" }));
    const outcome = await desktopApi("/tailscale/serve", { https_port: port, replace });
    if (!outcome.ok) return showProblem(outcome);
    if (outcome.restarting) return afterRestart(`Tailscale Serve is on. Your hub's address is ${outcome.url}. Relay Hub is restarting…`);
    toast("Tailscale Serve is on.");
    return render();
  };

  if (!tailscale.installed) {
    status.push(statusRow("warn", "Tailscale isn't installed", "Tailscale connects your iPhone to this computer privately, wherever you are. It's free for personal use."));
    actions.append(linkButton(tailscale.download_url, "Get Tailscale"), actionButton("Check again", "refresh", () => render()));
  } else if (!tailscale.running) {
    status.push(statusRow("warn", "Tailscale is installed but not connected", tailscale.error || "Open the Tailscale app, sign in and connect."));
    if (tailscale.auth_url) actions.append(linkButton(tailscale.auth_url, "Sign in to Tailscale"));
    actions.append(actionButton("Check again", "refresh", () => render()));
  } else {
    status.push(statusRow("good", "Connected to your tailnet", [tailscale.login ? `Signed in as ${tailscale.login}` : null, tailscale.dns_name].filter(Boolean).join(" · ")));
    if (serve.active) {
      status.push(statusRow("good", "Tailscale Serve is on", `Port ${serve.https_port} on your tailnet serves this hub.`));
      status.push(row({ symbol: "globe", title: "Your hub's address", sub: serve.url, trailing: copyButton(serve.url, "your hub's address") }));
    } else if (!tailscale.dns_name) {
      status.push(statusRow("warn", "MagicDNS is off", "Turn on MagicDNS and HTTPS certificates in the Tailscale admin console so your iPhone can reach this hub."));
      actions.append(linkButton(tailscale.dns_settings_url, "Open Tailscale DNS"), actionButton("Check again", "refresh", () => render()));
    } else {
      status.push(statusRow("warn", "Tailscale Serve is off", `Serve gives this hub a private HTTPS address on your tailnet, https://${tailscale.dns_name}:${tailscale.preferred_port}, which your iPhone needs.`));
      actions.append(actionButton("Enable Tailscale Serve", "shield", () => enable(tailscale.preferred_port, false), true));
      if (tailscale.conflict) {
        result.append(notice("info", `Port ${tailscale.conflict.https_port} already serves ${tailscale.conflict.target}. Relay Hub will offer port ${tailscale.suggested_port} instead.`));
      }
    }
  }
  if (serve.funnel) result.append(notice("warning", "Tailscale Funnel makes this port reachable from the whole internet. Turn Funnel off for it in Tailscale."));
  return setupCard(1, "Connect with Tailscale", "Your iPhone reaches this computer over your private tailnet.", Boolean(serve.active),
    h("div", { class: "rows smoked" }, status),
    actions.children.length ? actions : null,
    result);
}

function qrSvg(qr) {
  if (!qr || !qr.size || !qr.path) return null;
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", `0 0 ${qr.size} ${qr.size}`);
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "iPhone pairing QR code");
  svg.setAttribute("shape-rendering", "crispEdges");
  const bg = document.createElementNS(ns, "rect");
  bg.setAttribute("width", String(qr.size));
  bg.setAttribute("height", String(qr.size));
  bg.setAttribute("fill", "#ffffff");
  const modules = document.createElementNS(ns, "path");
  modules.setAttribute("d", qr.path);
  modules.setAttribute("fill", "#081517");
  svg.append(bg, modules);
  return svg;
}

function qrPlaceholderSvg() {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 48 48");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "2.2");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  for (const d of [
    "M8 16V10a2 2 0 0 1 2-2h6",
    "M32 8h6a2 2 0 0 1 2 2v6",
    "M40 32v6a2 2 0 0 1-2 2h-6",
    "M16 40h-6a2 2 0 0 1-2-2v-6",
    "M16 16h6v6h-6z",
    "M26 16h6v6h-6z",
    "M16 26h6v6h-6z",
    "M28 28h4v4h-4z",
  ]) {
    const p = document.createElementNS(ns, "path");
    p.setAttribute("d", d);
    svg.append(p);
  }
  return svg;
}

function showPairingCode(box, created) {
  const expires = Date.now() + created.expires_in * 1000;
  const code = h("strong", { class: "pairing-code", text: created.code });
  const countdown = h("p", { class: "pairing-meta" });
  const isHttps = typeof created.hub_url === "string" && created.hub_url.startsWith("https://");
  const qr = qrSvg(created.qr);
  const qrFrame = qr ? h("div", { class: "pairing-qr" }, qr) : null;
  const urlLine = created.hub_url ? h("code", { class: "pairing-url", text: created.hub_url }) : null;
  const warning = !isHttps
    ? h("p", {
      class: "pairing-warn",
      text: "Turn on Tailscale Serve in step 1 so this QR includes your tailnet HTTPS address.",
    })
    : null;
  const card = h("div", { class: "pairing-card" }, qrFrame, code, urlLine, warning, countdown);
  let timer = null;
  const tick = () => {
    if (!countdown.isConnected) return clearInterval(timer);
    const left = Math.max(0, Math.round((expires - Date.now()) / 1000));
    countdown.textContent = left
      ? `Scan with iPhone Camera or Relay · ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")} left`
      : "This code expired. Generate a new one.";
    if (!left) {
      code.classList.add("expired");
      card.classList.add("expired");
      clearInterval(timer);
    }
    return undefined;
  };
  box.classList.add("has-code");
  box.replaceChildren(card);
  timer = setInterval(tick, 1000);
  tick();
}

function pairStep(overview, tailscale) {
  const hubUrl = tailscale.serve?.url || overview.hub.public_url;
  const codeBox = h("div", { class: "pairing pair-panel", "aria-live": "polite" },
    h("div", { class: "pairing-empty" },
      qrPlaceholderSvg(),
      h("strong", { text: "Ready to scan" }),
      h("p", { text: "Generate a one-time QR code with your Tailscale URL and pairing code." })));
  const generate = actionButton("Generate pairing code", "plus", async () => {
    showPairingCode(codeBox, await desktopApi("/pairing-code", {}));
    const label = generate.querySelector("span");
    if (label) label.textContent = "Generate new code";
  }, true);
  const revoke = (device) => {
    const button = h("button", { class: "row-action", type: "button" }, "Unpair");
    button.addEventListener("click", () => {
      if (!window.confirm(`Unpair ${device.name}? It stops syncing until you pair it again.`)) return;
      desktopAction(button, async () => {
        await desktopApi(`/devices/${encodeURIComponent(device.id)}/revoke`, {});
        toast(`${device.name} is unpaired.`);
        render();
      });
    });
    return button;
  };
  const devices = overview.devices;
  return setupCard(2, "Pair your iPhone", "One code, once. Relay keeps your iPhone and this hub in sync from then on.", devices.length > 0,
    tailscale.serve?.active ? null : notice("warning", "Relay connects over HTTPS through Tailscale. Turn on Tailscale Serve in step 1 first."),
    h("div", { class: "pair-layout" },
      h("div", { class: "pair-guide" },
        h("ol", { class: "steps pair-steps" },
          step(1, "Get Relay and Tailscale on your iPhone",
            h("p", { text: "Install both apps and sign in to the same tailnet as this computer." })),
          step(2, "Scan the QR code to connect",
            h("p", { text: "Point your iPhone Camera or Relay’s scanner at the QR code. Your Tailscale address and code connect automatically." })),
          step(3, "Choose Health access",
            h("p", { text: "Allow the health data you want Relay to upload and keep in sync." }))),
        h("div", { class: "pair-actions" },
          h("div", { class: "button-row" }, generate),
          snippet(hubUrl, "the hub address"))),
      codeBox),
    devices.length
      ? [
        notice("info", "Relay Hub is built for one active iPhone at a time. Unpair the current iPhone before pairing a replacement so logged meals aren't saved twice."),
        rows(devices.map((device) => row({
          symbol: "phone",
          title: device.name,
          sub: `Paired ${instant(device.created_at, timeZone())}${device.last_upload_at ? ` · uploaded ${ago(device.last_upload_at)}` : ""}`,
          trailing: revoke(device),
        }))),
      ]
      : null);
}

function aiStep(overview, tailscale) {
  const hubUrl = (tailscale?.serve?.url || overview.hub.public_url || overview.hub.local_url).replace(/\/$/, "");
  const mcpUrl = `${hubUrl}/mcp`;
  const marketplaceUrl = `${hubUrl}/agents.git`;
  const stdio = overview.app.mcp_stdio || [];
  return setupCard(3, "Connect AI apps", "Copy one prompt and paste it into any AI assistant — no config files to edit.", false,
    linkMcpPanel({ mcpUrl, marketplaceUrl, stdio, heading: null, subtitle: null }),
    rows(row({
      symbol: "link",
      title: "Connected apps & manual setup",
      sub: "View approved assistants, disconnect apps, or copy per-app configs",
      href: "#/hub/agents",
    })));
}

function settingsSection(overview) {
  const { app, hub } = overview;
  const zones = h("select", { id: "time-zone", name: "time_zone" },
    (app.time_zones || [hub.time_zone]).map((zone) => h("option", { value: zone, selected: zone === hub.time_zone }, zone)));
  zones.addEventListener("change", () => desktopAction(zones, async () => {
    await desktopApi("/timezone", { time_zone: zones.value });
    await afterRestart(`Time zone set to ${zones.value}. Relay Hub is restarting…`);
  }));
  const action = (text, path, done) => {
    const button = h("button", { class: "row-action", type: "button" }, text);
    button.addEventListener("click", () => desktopAction(button, async () => done(await desktopApi(path, {}))));
    return button;
  };
  return [
    sectionCaption("Settings"),
    h("div", { class: "rows smoked" },
      h("div", { class: "field" },
        h("label", { for: "time-zone" }, "Time zone", app.system_time_zone !== hub.time_zone ? h("small", { text: `this computer: ${app.system_time_zone}` }) : null),
        zones)),
    rows(
      row({ symbol: "globe", title: "Hub address", sub: [hub.public_url, hub.public_url !== hub.local_url ? `On this computer: ${hub.local_url}` : null], trailing: copyButton(hub.public_url, "the hub address") }),
      row({ symbol: "drive", title: "Data folder", sub: app.data_dir, trailing: action("Open", "/open-data-folder", () => {}) }),
      row({ symbol: "list", title: "Database", sub: app.database, trailing: action("Back up", "/backup", (result) => toast(`Backed up to ${result.path}`)) }),
      row({
        symbol: "refresh", title: "Relay Hub", sub: `Running on port ${hub.port} · version ${hub.version}`,
        trailing: action("Restart", "/restart", () => afterRestart("Relay Hub is restarting…")),
      }),
    ),
    caption("Closing this window keeps Relay Hub running in the menu bar or tray, so your iPhone can keep syncing. Quit it from there."),
  ];
}

async function setupView() {
  const back = ["#/hub", "Hub"];
  if (!isDesktop()) {
    return page(hero("Set up", null, back),
      notice("info", "Guided setup is part of the Relay Hub desktop app. On a server, use the relay-hub commands listed under Hub."));
  }
  const [overview, tailscale] = await Promise.all([desktopApi(""), desktopApi("/tailscale")]);
  const serveOn = Boolean(tailscale.serve?.active);
  const paired = overview.devices.length > 0;
  const initial = !serveOn ? "tailscale" : !paired ? "pair" : "ai";
  const switcher = h("div");
  const panel = h("div", { class: "stack" });
  const showStep = (stepName, chosen) => {
    const control = segmented("Setup step", [
      ["tailscale", "1. Tailscale"],
      ["pair", "2. Pair iPhone"],
      ["ai", "3. AI apps"],
      ["settings", "Settings"],
    ], stepName, (next) => showStep(next, true));
    const buttons = control.querySelectorAll("button");
    if (serveOn) buttons[0]?.classList.add("done");
    if (paired) buttons[1]?.classList.add("done");
    switcher.replaceChildren(control);
    const content = stepName === "tailscale"
      ? tailscaleStep(tailscale)
      : stepName === "pair"
        ? pairStep(overview, tailscale)
        : stepName === "ai"
          ? aiStep(overview, tailscale)
          : h("section", { class: "card smoked setup-card", "aria-label": "Settings" }, ...settingsSection(overview));
    content.classList.add("section-panel");
    panel.replaceChildren(content);
    if (chosen) switcher.querySelector('[aria-pressed="true"]')?.focus();
  };
  showStep(initial, false);
  return page(
    h("div", { class: "hero-bar" },
      hero("Set up Relay Hub", "Your iPhone sends your health data here, to this computer.", back),
      switcher),
    panel,
  );
}

async function signOut() {
  try {
    await request("/web/api/sign-out", {});
  } catch {
    // Signed out either way: the cookie is cleared or already invalid.
  }
  showSignIn();
}

// Sign in

function showSignIn(message, linkCode) {
  state.session = null;
  state.types = null;
  tabs.hidden = true;
  refreshButton.hidden = true;
  updateButton.hidden = true;
  hideTooltip();
  const input = h("input", {
    class: "code-input", id: "code", name: "code", required: true, autocomplete: "one-time-code", maxlength: 9,
    placeholder: "XXXX-XXXX", spellcheck: "false", autocapitalize: "characters", "aria-describedby": "code-help",
  });
  input.addEventListener("input", () => {
    const clean = input.value.toUpperCase().replace(/[^A-Z0-9]/g, "").slice(0, 8);
    input.value = clean.length > 4 ? `${clean.slice(0, 4)}-${clean.slice(4)}` : clean;
  });
  const problem = h("p", { class: "form-error", role: "alert", hidden: !message, text: message || "" });
  const submit = h("button", { class: "glass-button wide", type: "submit" }, icon("lock"), "Sign in securely");
  const form = h("form", { class: "card smoked" },
    pixel("heart"),
    h("h1", { text: "Relay Hub" }),
    h("p", { text: "Your health data, on your own server. Enter a one-time sign-in code to open it in this browser." }),
    h("label", { for: "code", class: "section-caption" }, "Sign-in code"),
    input, problem, submit,
    h("p", { id: "code-help" },
      "In the Relay Hub app, open ", h("strong", { text: "Hub → Setup → 3. AI apps → Sign in your browser" }),
      ". On a Docker server, run ", h("code", { text: "docker compose exec relay-hub relay-hub web-login" }),
      ". A code works once, for 10 minutes."));
  const signIn = async () => {
    submit.disabled = true;
    problem.hidden = true;
    try {
      state.session = await request("/web/api/sign-in", { code: input.value });
      enter();
    } catch (error) {
      problem.textContent = error instanceof SignedOut ? "Sign-in failed. Try a new code." : error.message;
      problem.hidden = false;
      submit.disabled = false;
    }
  };
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    signIn();
  });
  view.classList.remove("loading");
  view.replaceChildren(h("div", { class: "signin" }, form));
  mount(view);
  input.focus();
  if (linkCode) {
    input.value = linkCode;
    input.dispatchEvent(new Event("input"));
    signIn();
  }
}

async function desktopHandoffView(handoffId) {
  tabs.hidden = true;
  refreshButton.hidden = true;
  updateButton.hidden = true;
  hideTooltip();
  const title = h("h1", { text: "Approve in Relay Hub" });
  const lead = h("p", { text: "Relay Hub opened on your computer so you can approve this connection without entering a code." });
  const status = h("p", { class: "consent-status", role: "status", text: "Waiting for your approval in the Relay Hub app…" });
  const focus = h("button", { class: "glass-button wide primary", type: "button" }, icon("shield"), "Bring Relay Hub to front");
  focus.addEventListener("click", async () => {
    focus.disabled = true;
    try {
      await request(`/web/api/oauth-handoff/${encodeURIComponent(handoffId)}/focus`, {});
    } catch (error) {
      status.textContent = error.message;
    } finally {
      focus.disabled = false;
    }
  });
  const card = h("div", { class: "card smoked consent" }, pixel("heart"), title, lead, status, focus);
  view.classList.remove("loading");
  view.replaceChildren(h("div", { class: "signin" }, card));
  mount(view);
  let active = true;
  const poll = async () => {
    if (!active || !card.isConnected) return;
    try {
      const result = await request(`/web/api/oauth-handoff/${encodeURIComponent(handoffId)}`);
      if (result.status === "done" && result.redirect) {
        active = false;
        status.textContent = "Approved! Returning you to your app…";
        location.replace(result.redirect);
        return;
      }
      if (result.name) {
        title.textContent = `Approve ${result.name} in Relay Hub`;
        lead.replaceChildren(
          "Continue in the Relay Hub window that just opened to approve ",
          h("strong", { text: result.name }),
          ". This page will finish automatically.",
        );
      }
    } catch (error) {
      active = false;
      title.textContent = "Sign-in expired";
      lead.textContent = error.message;
      status.hidden = true;
      focus.hidden = true;
      return;
    }
    setTimeout(poll, 400);
  };
  poll();
}

// Navigation

async function dashboardsView(activeId) {
  return buildDashboardsPage({ tool, activeId, navigate });
}

const TABS = [
  ["today", "#/", "Today", "heart"],
  ["dashboards", "#/dashboards", "Dashboards", "grid"],
  ["data", "#/data", "Data", "drive"],
  ["meals", "#/meals", "Meals", "fork"],
  ["server", "#/server", "Server", "server"],
  ["hub", "#/hub", "Hub", "gear"],
];
const ROUTES = [
  [/^\/$/, todayView, "today"],
  [/^\/dashboards$/, () => dashboardsView(null), "dashboards"],
  [/^\/dashboards\/([^/]+)$/, (id) => dashboardsView(id), "dashboards"],
  [/^\/data$/, dataView, "data"],
  [/^\/data\/group\/([a-z_]+)$/, groupView, "data"],
  [/^\/data\/type\/([a-z0-9_]+)$/, typeView, "data"],
  [/^\/sleep$/, sleepView, "data"],
  [/^\/workouts$/, workoutsView, "data"],
  [/^\/meals$/, mealsView, "meals"],
  [/^\/server$/, serverView, "server"],
  [/^\/hub$/, hubView, "hub"],
  [/^\/hub\/agents$/, agentsView, "hub"],
  [/^\/hub\/setup$/, setupView, "hub"],
  // An agent's sign-in, reached from /authorize: a page of its own, without tabs.
  [/^\/connect\/([A-Za-z0-9_-]+)$/, connectView, null],
];

function navigate(hash, replace) {
  if (replace) {
    history.replaceState(null, "", hash);
    render();
  } else {
    location.hash = hash;
  }
}

function mount(root) {
  requestAnimationFrame(() => {
    for (const canvas of root.querySelectorAll("canvas[data-pixel]")) {
      if (canvas.dataset.pixel === "sports") animateSports(canvas);
      else drawHeart(canvas);
    }
  });
}

function routeDepth(path) {
  if (
    path === "/" ||
    path === "/dashboards" ||
    path.startsWith("/dashboards/") ||
    path === "/data" ||
    path === "/meals" ||
    path === "/server" ||
    path === "/hub"
  ) {
    return 0;
  }
  if (path.startsWith("/data/type/")) return 2;
  return 1;
}

function positionTabLens(instant = false) {
  const lens = tabs.querySelector(".tabbar-lens");
  const active = tabs.querySelector('a[aria-current="page"]');
  if (!lens) return;
  if (!active || tabs.hidden) {
    lens.classList.remove("visible");
    return;
  }
  const apply = () => {
    lens.style.setProperty("--lens-x", `${active.offsetLeft}px`);
    lens.style.setProperty("--lens-w", `${active.offsetWidth}px`);
    lens.classList.add("visible");
  };
  if (instant) {
    lens.classList.add("instant");
    apply();
    lens.getBoundingClientRect();
    lens.classList.remove("instant");
  } else {
    apply();
  }
}

let renderToken = 0;
async function render() {
  if (!state.session) return;
  const token = ++renderToken;
  const [path, query = ""] = (location.hash.replace(/^#/, "") || "/").split("?");
  const match = ROUTES.find(([pattern]) => pattern.test(path));
  if (!match) return navigate("#/", true);
  const [pattern, build, tab] = match;
  const prevPath = state.path;
  const prevTab = state.tab;
  const prevDepth = state.depth;
  const depth = routeDepth(path);
  const moved = prevPath !== path;
  state.path = path;
  state.tab = tab;
  state.depth = depth;
  tabs.hidden = !tab;
  for (const link of tabs.querySelectorAll("a")) {
    if (link.dataset.tab === tab) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
  positionTabLens(prevPath === null);
  view.classList.add("loading");
  hideTooltip();
  try {
    const content = await build(...path.match(pattern).slice(1).map(decodeURIComponent), new URLSearchParams(query));
    if (token !== renderToken) return;
    if (moved && prevPath !== null && content.classList?.contains("page")) {
      const transition = prevTab === tab && depth > prevDepth
        ? "view-push"
        : prevTab === tab && depth < prevDepth
          ? "view-pop"
          : "view-tab";
      content.classList.add(transition);
    }
    view.replaceChildren(content);
    mount(view);
    state.renderedAt = Date.now();
    if (moved) {
      scroller.scrollTo(0, 0);
      scroller.classList.remove("scrolled");
      view.focus({ preventScroll: true });
    }
  } catch (error) {
    if (token !== renderToken) return;
    if (error instanceof SignedOut) return showSignIn("Your session ended. Sign in again with a new code.");
    view.replaceChildren(page(
      hero("Something went wrong", null),
      notice("warning", error.message),
      h("button", { class: "glass-button", type: "button", onClick: () => refresh() }, icon("refresh"), "Try again")));
  } finally {
    if (token === renderToken) view.classList.remove("loading");
  }
}

async function refresh() {
  state.types = null;
  refreshButton.classList.add("spinning");
  await render();
  refreshButton.classList.remove("spinning");
}

function enter() {
  const desktop = isDesktop();
  document.documentElement.classList.toggle("desktop", desktop);
  windowControls.hidden = !desktop;
  tabs.replaceChildren(
    h("span", { class: "tabbar-lens", "aria-hidden": "true" }),
    ...TABS.map(([key, href, label, symbol]) =>
      h("a", { href, dataset: { tab: key } }, icon(symbol), label)),
  );
  tabs.hidden = false;
  refreshButton.hidden = false;
  render();
  loadUpdate();
}

async function start() {
  refreshButton.append(icon("refresh"));
  refreshButton.addEventListener("click", refresh);
  updateButton.addEventListener("click", async () => {
    const version = state.update?.version;
    if (!version || state.update.installing) return;
    updateButton.disabled = true;
    try {
      await installUpdate(version);
    } catch (error) {
      updateButton.disabled = false;
      if (error instanceof SignedOut) return showSignIn();
      toast(error.message);
    }
    return undefined;
  });
  // The app checks GitHub shortly after launch and every few hours; show what it found within a minute.
  setInterval(() => { if (state.session && !document.hidden) loadUpdate(); }, 60_000);
  minimizeButton.append(icon("minimize"));
  minimizeButton.addEventListener("click", () => desktopApi("/window/minimize", {}).catch(() => {}));
  closeButton.append(icon("close"));
  closeButton.addEventListener("click", () => desktopApi("/window/close", {}).catch(() => {}));
  topbar.addEventListener("mousedown", (event) => {
    if (!isDesktop() || event.button !== 0 || event.target.closest("a, button, input, select, textarea")) return;
    desktopApi("/window/drag", {}).catch(() => {});
  });
  scroller.addEventListener("scroll", () => {
    scroller.classList.toggle("scrolled", scroller.scrollTop > 8);
  }, { passive: true });
  document.addEventListener("pointermove", (event) => {
    const surface = event.target?.closest?.(".glass-button, .round-button");
    if (!surface) return;
    const rect = surface.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    surface.style.setProperty("--gx", `${(((event.clientX - rect.left) / rect.width) * 100).toFixed(1)}%`);
    surface.style.setProperty("--gy", `${(((event.clientY - rect.top) / rect.height) * 100).toFixed(1)}%`);
  }, { passive: true });
  window.addEventListener("resize", () => positionTabLens(true), { passive: true });
  mount(topbar);
  window.addEventListener("hashchange", render);
  // Relay uploads every 90 seconds while it is open: show fresh numbers when you come back to the page.
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && state.session && Date.now() - state.renderedAt > 60_000) {
      refresh();
      loadUpdate();
    }
  });
  // Desktop OAuth handoff (#/approve/<handoff_id>): browser waits while the user clicks Allow in Relay Hub.
  const handoff = location.hash.match(/^#\/approve\/([A-Za-z0-9_-]{16,80})$/);
  if (handoff) return desktopHandoffView(handoff[1]);
  // A sign-in link from the desktop app (#/signin/<code>): sign in with it, then show the AI app page.
  const link = location.hash.match(/^#\/signin\/([A-Za-z0-9-]{8,9})$/);
  if (link) history.replaceState(null, "", "#/hub/agents");
  try {
    const session = await request("/web/api/session");
    if (!session.signed_in) return showSignIn(null, link?.[1]);
    state.session = session;
    enter();
  } catch (error) {
    view.replaceChildren(page(hero("Relay Hub", null), notice("warning", error.message)));
  }
}

start();
