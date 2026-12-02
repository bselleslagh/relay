// Relay Hub web UI: browse what Relay uploaded, log meals that Relay saves on the iPhone and connect AI apps.
// Every number comes from the same tools an MCP client uses (POST /web/api/tools/<name>).
// In the Relay Hub desktop app the session says so (desktop: true), which adds the guided setup at #/hub/setup;
// in a browser everything stays as it is.

import {
  h, icon, number, auto, measure, measureText, duration, clock, dayLabel, weekday, shortDate, dateLabel, addDays,
  todayIn, instant, ago, sentence, formatBytes, formatUptime,
} from "./ui.js";
import { columnChart, rangeChart, tableView, showTooltip, hideTooltip } from "./charts.js";
import { animateSports, drawHeart } from "./pixel.js";

const view = document.getElementById("view");
const scroller = document.getElementById("scroller");
const tabs = document.getElementById("tabs");
const topbar = document.getElementById("topbar");
const refreshButton = document.getElementById("refresh");
const windowControls = document.getElementById("window-controls");
const minimizeButton = document.getElementById("window-minimize");
const closeButton = document.getElementById("window-close");
const state = { session: null, types: null, path: null, tab: null, depth: 0, renderedAt: 0 };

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
      button.addEventListener("click", () => desktopAction(button, async () => {
        if (availableVersion) {
          button.textContent = "Installing…";
          await desktopApi("/updates/install", {});
          toast(`Updating to v${availableVersion} — Relay Hub is restarting…`);
          return;
        }
        button.textContent = "Checking…";
        try {
          const result = await desktopApi("/updates/check", {});
          if (result.available && result.version) {
            availableVersion = result.version;
            button.textContent = `Install v${result.version}`;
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
      }));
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
          sub: connected ? `${connected} connected` : "Claude, Grok Bot, Codex, AntiGravity and any MCP app",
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
    return;
  } catch {
    // The desktop app's window may not get clipboard access on http://127.0.0.1; the app copies instead.
  }
  if (isDesktop()) {
    try {
      await desktopApi("/copy", { text });
      toast(`Copied ${what}.`);
      return;
    } catch {
      // Fall through to the hint.
    }
  }
  toast("This browser didn't allow copying. Select the text instead.");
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

function jsonPretty(value) {
  return JSON.stringify(value, null, 2);
}

function tokenSetupResult(mcpUrl, kind, created) {
  const header = `Authorization: Bearer ${created.token}`;
  const validThrough = dateLabel(created.expires_at);
  const meta = h("p", {
    class: "step-note",
    text: `Active now — stays authenticated through ${validThrough} and renews automatically whenever used. Disconnect anytime under Connected apps.`,
  });
  if (kind === "grok_bot") {
    const prompt = `Add a custom MCP server named relay-hub at ${mcpUrl} with header ${header}`;
    const toml = `[mcp_servers.relay-hub]\nurl = "${mcpUrl}"\nheaders = { Authorization = "Bearer ${created.token}" }`;
    return h("div", { class: "stack token-result" },
      notice("info", `1-year ${created.name} connection ready. Copy it now — the token is only shown once.`),
      rows(
        row({ symbol: "globe", title: "MCP server URL", sub: mcpUrl, trailing: copyButton(mcpUrl, "the MCP server URL") }),
        row({ symbol: "lock", title: "Bearer token", sub: created.token, trailing: copyButton(created.token, "the bearer token") }),
        row({ symbol: "shield", title: "Authorization header", sub: header, trailing: copyButton(header, "the Authorization header") }),
      ),
      h("p", { class: "step-note", text: "Or paste this directly into Grok Bot chat:" }),
      snippet(prompt, "the Grok Bot chat prompt"),
      h("p", { class: "step-note" }, "For local Grok CLI (", h("code", { text: "~/.grok/config.toml" }), "):"),
      snippet(toml, "the Grok CLI configuration"),
      meta);
  }
  if (kind === "claude_code") {
    const cli = `claude mcp add --transport http --scope user relay-hub ${mcpUrl} --header "${header}"`;
    const config = jsonPretty({ mcpServers: { "relay-hub": { type: "http", url: mcpUrl, headers: { Authorization: `Bearer ${created.token}` } } } });
    return h("div", { class: "stack token-result" },
      notice("info", `1-year ${created.name} setup ready. Copy it now — the token is only shown once.`),
      command([[cli]], "the Claude Code install command"),
      h("p", { class: "step-note" }, "Or add to ", h("code", { text: "~/.claude.json" }), ":"),
      snippet(config, "the Claude Code MCP configuration"),
      meta);
  }
  if (kind === "codex") {
    const toml = `[mcp_servers.relay-hub]\nurl = "${mcpUrl}"\nhttp_headers = { Authorization = "Bearer ${created.token}" }`;
    return h("div", { class: "stack token-result" },
      notice("info", `1-year ${created.name} setup ready. Copy it now — the token is only shown once.`),
      h("p", { class: "step-note" }, "Add to ", h("code", { text: "~/.codex/config.toml" }), ":"),
      snippet(toml, "the Codex MCP configuration"),
      meta);
  }
  if (kind === "antigravity") {
    const config = jsonPretty({ mcpServers: { "relay-hub": { url: mcpUrl, headers: { Authorization: `Bearer ${created.token}` } } } });
    return h("div", { class: "stack token-result" },
      notice("info", `1-year ${created.name} setup ready. Copy it now — the token is only shown once.`),
      h("p", { class: "step-note" }, "Add to ", h("code", { text: "~/.gemini/config/mcp_config.json" }), ":"),
      snippet(config, "the AntiGravity MCP configuration"),
      meta);
  }
  const config = jsonPretty({ mcpServers: { "relay-hub": { type: "http", url: mcpUrl, headers: { Authorization: `Bearer ${created.token}` } } } });
  return h("div", { class: "stack token-result" },
    notice("info", `1-year ${created.name} token ready. Copy it now — the token is only shown once.`),
    rows(
      row({ symbol: "globe", title: "MCP server URL", sub: mcpUrl, trailing: copyButton(mcpUrl, "the MCP server URL") }),
      row({ symbol: "lock", title: "Bearer token", sub: created.token, trailing: copyButton(created.token, "the bearer token") }),
    ),
    snippet(config, "the MCP configuration"),
    meta);
}

function tokenGenerator(mcpUrl, kind, defaultName, label, onCreated) {
  const result = h("div", { class: "setup-result", "aria-live": "polite" });
  const button = h("button", { class: "glass-button compact primary", type: "button" }, icon("shield"), label);
  button.addEventListener("click", async () => {
    button.disabled = true;
    try {
      const created = await request("/web/api/agents/tokens", { name: defaultName });
      result.replaceChildren(tokenSetupResult(mcpUrl, kind, created));
      toast(`Created 1-year ${created.name} connection.`);
      onCreated?.(created);
    } catch (error) {
      if (error instanceof SignedOut) return showSignIn();
      toast(error.message);
    } finally {
      button.disabled = false;
    }
  });
  return { button, result };
}

function desktopClientsRows(clients, onChanged) {
  return rows(clients.map((client) => {
    const badge = client.installed
      ? (client.up_to_date
        ? h("span", { class: "status good" }, icon("check"), "Installed")
        : h("span", { class: "status warning" }, icon("alert"), "Update address"))
      : (client.detected
        ? h("span", { class: "status neutral" }, "Detected")
        : h("span", { class: "status neutral" }, "Ready"));
    const installBtn = h("button", {
      class: client.installed && client.up_to_date ? "row-action" : "row-action primary",
      type: "button",
    }, client.installed ? (client.up_to_date ? "Reinstall" : "Update") : "Install");
    installBtn.addEventListener("click", () => desktopAction(installBtn, async () => {
      const outcome = await desktopApi(`/clients/${encodeURIComponent(client.id)}/install`, {});
      const expires = outcome.expires_at ? ` Valid through ${dateLabel(outcome.expires_at)} (auto-renews).` : " No expiry.";
      toast(`Installed in ${client.name}.${expires}`);
      await onChanged();
    }));
    const removeBtn = client.installed
      ? (() => {
        const btn = h("button", { class: "row-action", type: "button" }, "Remove");
        btn.addEventListener("click", () => {
          if (!window.confirm(`Remove Relay Hub from ${client.name}?`)) return;
          desktopAction(btn, async () => {
            await desktopApi(`/clients/${encodeURIComponent(client.id)}/uninstall`, {});
            toast(`Removed Relay Hub from ${client.name}.`);
            await onChanged();
          });
        });
        return btn;
      })()
      : null;
    return row({
      symbol: client.id === "claude_desktop" ? "browser" : "terminal",
      title: client.name,
      sub: [client.note, client.config_path],
      trailing: h("span", { class: "row-trailing" }, badge, installBtn, removeBtn),
    });
  }));
}

function grokBotCard(mcpUrl, signInEnabled, onCreated) {
  const gen = tokenGenerator(mcpUrl, "grok_bot", "Grok Bot", "Create 1-year Grok Bot connection", onCreated);
  return h("section", { class: "card smoked agent", "aria-label": "xAI Grok Bot" },
    h("div", { class: "agent-head" },
      h("span", { class: "symbol" }, icon("globe")),
      h("div", {},
        h("h2", { text: "xAI Grok Bot" }),
        h("p", { text: "Connect over your private tailnet with a 1-year connection token or OAuth 2.1." }))),
    h("div", { class: "button-row" },
      gen.button,
      linkButton("https://grok.com/connectors", "Open grok.com/connectors", "link")),
    gen.result,
    h("ol", { class: "steps" },
      step(1, "Connect Grok Bot to your tailnet",
        h("p", { text: "Enable Grok Bot's Tailscale integration so it can reach your private Relay Hub address." })),
      step(2, "Add Relay Hub as a custom MCP connector",
        h("p", {}, "In Grok Bot (", h("strong", { text: "Connect apps → Add a custom connector" }), " or ",
          h("code", { text: "grok.com/connectors" }), "), paste your MCP URL ", h("code", { text: mcpUrl }),
          signInEnabled
            ? " and either sign in with OAuth (stays valid 1+ year) or paste the 1-year Bearer token generated above."
            : " and paste the 1-year Bearer token generated above."))));
}

function mcpClientCard(info, mcpUrl, requestedClient, onTokenCreated) {
  const install = info.install || {};
  const signInEnabled = Boolean(info.sign_in);
  const marketplace = info.marketplace_url;
  const claudePlugin = marketplace ? [[`claude plugin install ${info.plugin}`, `--marketplace ${marketplace}`]] : null;
  const codexPlugin = marketplace ? [["codex plugin marketplace add", marketplace], `codex plugin add ${info.plugin}@${info.marketplace}`] : null;
  const prompt = (commands, after) => `Install the Relay Hub plugin from my own Relay Hub. Run ${commands.length > 1 ? "these commands" : "this command"}:\n\n${oneLine(commands)}\n\nThen tell me ${after}`;

  const clients = [
    {
      key: "claude",
      tab: "Claude",
      name: "Claude (Desktop & Code)",
      symbol: "terminal",
      subtitle: "Claude Code via Streamable HTTP (1-year token or OAuth plugin) and Claude Desktop.",
      build: () => {
        const gen = tokenGenerator(mcpUrl, "claude_code", "Claude Code", "Generate 1-year Claude Code setup", onTokenCreated);
        return [
          h("div", { class: "button-row" },
            gen.button,
            claudePlugin
              ? h("a", {
                class: "glass-button compact",
                href: `claude-cli://open?q=${encodeURIComponent(prompt(claudePlugin, "to run /reload-plugins, and then /mcp to sign in to relay-hub."))}`,
              }, icon("link"), "Install OAuth plugin")
              : null),
          gen.result,
          h("ol", { class: "steps" },
            step(1, "Claude Code (OAuth 2.1, stays valid 1+ year)",
              claudePlugin
                ? command(claudePlugin, "the Claude Code plugin command")
                : command([[`claude mcp add --transport http --scope user ${info.plugin} ${mcpUrl}`]], "the Claude Code install command"),
              h("p", {}, "Or click ", h("strong", { text: "Generate 1-year Claude Code setup" }), " above for zero-login bearer auth.")),
            step(2, "Claude Desktop",
              h("p", {}, "Open ", h("strong", { text: "Settings → Developer → Edit Config" }),
                " (", h("code", { text: "~/Library/Application Support/Claude/claude_desktop_config.json" }), " on macOS):"),
              snippet(
                install.claude_desktop?.config || jsonPretty({ mcpServers: { [info.plugin]: { command: "npx", args: ["-y", "mcp-remote", mcpUrl] } } }),
                "the Claude Desktop configuration",
              ),
              h("p", {
                class: "step-note",
                text: install.claude_desktop?.local
                  ? "Quit and reopen Claude Desktop. It runs Relay Hub locally with no Node.js and no expiry."
                  : "Quit and reopen Claude Desktop. mcp-remote signs in locally over your tailnet and stays valid for 1+ year.",
              }))),
        ];
      },
    },
    {
      key: "grok_bot",
      tab: "Grok Bot",
      name: "xAI Grok Bot & Grok CLI",
      symbol: "globe",
      subtitle: "Custom MCP connector in Grok Bot (Tailscale + OAuth or 1-year token) and ~/.grok/config.toml.",
      build: () => {
        const gen = tokenGenerator(mcpUrl, "grok_bot", "Grok Bot", "Generate 1-year Grok Bot connection", onTokenCreated);
        return [
          h("div", { class: "button-row" },
            gen.button,
            linkButton("https://grok.com/connectors", "Open grok.com/connectors", "link")),
          gen.result,
          h("ol", { class: "steps" },
            step(1, "Grok Bot (Connect apps / grok.com/connectors)",
              h("p", {}, "Connect Grok Bot to your tailnet, then add a custom MCP connector pointing at ", h("code", { text: mcpUrl }), "."),
              h("p", {
                class: "step-note",
                text: signInEnabled
                  ? "Supports both OAuth 2.1 (grok.com / console.x.ai callbacks, valid 1+ year) and the 1-year Bearer token above."
                  : "Use the 1-year Bearer token above as an Authorization header.",
              })),
            step(2, "Grok CLI (~/.grok/config.toml)",
              command([[install.grok_bot?.command || `grok mcp add --transport http ${info.plugin} ${mcpUrl}`]], "the Grok CLI install command"),
              snippet(install.grok_bot?.config || `[mcp_servers.${info.plugin}]\nurl = "${mcpUrl}"`, "the Grok CLI configuration"))),
        ];
      },
    },
    {
      key: "codex",
      tab: "Codex",
      name: "Codex",
      symbol: "terminal",
      subtitle: "~/.codex/config.toml with 1-year bearer auth or the OAuth plugin.",
      build: () => {
        const gen = tokenGenerator(mcpUrl, "codex", "Codex", "Generate 1-year Codex setup", onTokenCreated);
        return [
          h("div", { class: "button-row" },
            gen.button,
            codexPlugin
              ? h("a", {
                class: "glass-button compact",
                href: `codex://new?prompt=${encodeURIComponent(prompt(codexPlugin, "to run codex mcp login relay-hub to sign in."))}`,
              }, icon("link"), "Install OAuth plugin")
              : null),
          gen.result,
          h("ol", { class: "steps" },
            step(1, "Add to ~/.codex/config.toml (recommended — 1+ year)",
              h("p", {}, "Click ", h("strong", { text: "Generate 1-year Codex setup" }), " above, or add this OAuth entry:"),
              snippet(install.codex?.config || `[mcp_servers.${info.plugin}]\nurl = "${mcpUrl}"`, "the Codex MCP configuration")),
            codexPlugin
              ? step(2, "Or install the OAuth plugin + health skill",
                command(codexPlugin, "the Codex plugin install command"),
                command(["codex mcp login relay-hub"], "the Codex sign-in command"))
              : null),
        ];
      },
    },
    {
      key: "antigravity",
      tab: "AntiGravity",
      name: "AntiGravity",
      symbol: "terminal",
      subtitle: "Global MCP config at ~/.gemini/config/mcp_config.json (Streamable HTTP).",
      build: () => {
        const gen = tokenGenerator(mcpUrl, "antigravity", "AntiGravity", "Generate 1-year AntiGravity setup", onTokenCreated);
        return [
          h("div", { class: "button-row" }, gen.button),
          gen.result,
          h("ol", { class: "steps" },
            step(1, "Add to ~/.gemini/config/mcp_config.json",
              h("p", {}, "Click ", h("strong", { text: "Generate 1-year AntiGravity setup" }),
                " above for a ready-to-paste block with a 1-year token, or use OAuth:"),
              snippet(install.antigravity?.config || jsonPretty({ mcpServers: { [info.plugin]: { url: mcpUrl } } }), "the AntiGravity MCP configuration")),
            step(2, "Verify in AntiGravity",
              h("p", {}, "Open ", h("strong", { text: "Additional Options (…) → MCP Servers" }),
                " to see ", h("code", { text: info.plugin }), " and its health tools."))),
        ];
      },
    },
    ...(install.cursor ? [{
      key: "cursor",
      tab: "Cursor",
      name: "Cursor",
      symbol: "terminal",
      subtitle: "One-click install or ~/.cursor/mcp.json, signed in with OAuth (1+ year).",
      link: install.cursor.deeplink,
      linkLabel: "Install in Cursor",
      linkCaption: "Opens Cursor with relay-hub pre-filled. Confirm Install, then click Connect to sign in.",
      steps: [
        step(1, "Or add to ~/.cursor/mcp.json",
          snippet(install.cursor.config, "the Cursor MCP configuration")),
        step(2, "Sign in",
          h("p", {}, "In Cursor Settings → Tools & MCP, click ", h("strong", { text: "Connect" }),
            " next to ", h("code", { text: info.plugin }), ". Your browser opens this hub to approve it.")),
      ],
    }] : []),
    ...(install.vscode ? [{
      key: "vscode",
      tab: "VS Code",
      name: "VS Code",
      symbol: "terminal",
      subtitle: "One-click install or mcp.json, signed in with OAuth (1+ year).",
      link: install.vscode.deeplink,
      linkLabel: "Install in VS Code",
      linkCaption: "Opens VS Code to review and add the relay-hub MCP server.",
      steps: [
        step(1, "Or add to mcp.json",
          h("p", {}, "Run ", h("strong", { text: "MCP: Open User Configuration" }),
            " from the Command Palette (or edit ", h("code", { text: ".vscode/mcp.json" }), "):"),
          snippet(install.vscode.config, "the VS Code MCP configuration")),
        step(2, "Sign in",
          h("p", { text: "Start relay-hub from the MCP servers list. VS Code prompts to sign in and opens this hub in your browser." })),
      ],
    }] : []),
    ...(install.gemini_cli ? [{
      key: "gemini_cli",
      tab: "Gemini CLI",
      name: "Gemini CLI",
      symbol: "terminal",
      subtitle: "Streamable HTTP via httpUrl, signed in with OAuth (1+ year).",
      steps: [
        step(1, "Add from a terminal",
          command([[install.gemini_cli.command]], "the Gemini CLI install command"),
          h("p", {}, "Or add to ", h("code", { text: "~/.gemini/settings.json" }), ":"),
          snippet(install.gemini_cli.config, "the Gemini CLI settings snippet")),
        step(2, "Sign in",
          h("p", {}, "In Gemini CLI, run ", h("code", { text: `/mcp auth ${info.plugin}` }),
            ". Your browser opens this hub to approve it.")),
      ],
    }] : []),
    ...(install.windsurf ? [{
      key: "windsurf",
      tab: "Windsurf",
      name: "Windsurf",
      symbol: "terminal",
      subtitle: "Cascade MCP server via serverUrl, signed in with OAuth (1+ year).",
      steps: [
        step(1, "Add to mcp_config.json",
          h("p", {}, "In Cascade's MCP panel, choose ", h("strong", { text: "Open MCP config file" }),
            " and add this to the file it opens:"),
          snippet(install.windsurf.config, "the Windsurf MCP configuration")),
        step(2, "Sign in",
          h("p", { text: "Refresh MCP servers in Cascade. Windsurf opens this hub in your browser to approve the connection." })),
      ],
    }] : []),
    {
      key: "mcp_json",
      tab: "Any MCP app",
      name: "Any other MCP app",
      symbol: "globe",
      subtitle: "Standard mcpServers JSON for Streamable HTTP with OAuth 2.1 or a 1-year token.",
      build: () => {
        const gen = tokenGenerator(mcpUrl, "mcp_json", "MCP client", "Generate 1-year bearer token", onTokenCreated);
        return [
          h("div", { class: "button-row" }, gen.button),
          gen.result,
          h("ol", { class: "steps" },
            step(1, "Add the MCP server",
              snippet(
                install.mcp_json?.config || jsonPretty({ mcpServers: { [info.plugin]: { type: "http", url: mcpUrl } } }),
                "the mcpServers JSON configuration",
              )),
            step(2, "Approve in your browser or use the token above",
              h("p", { text: "OAuth 2.1 connections and UI-generated tokens stay authenticated for at least one year and renew automatically on use." }))),
        ];
      },
    },
  ];

  const panel = h("div", { class: "agent-panel" });
  const pills = h("div", { class: "client-pills", role: "group", "aria-label": "MCP app" });
  const selectClient = (key, focusButton) => {
    const chosen = clients.find((item) => item.key === key) || clients[0];
    for (const button of pills.querySelectorAll("button")) {
      button.setAttribute("aria-pressed", String(button.dataset.client === chosen.key));
    }
    const body = chosen.build
      ? chosen.build()
      : [
        chosen.link ? h("a", { class: "glass-button compact", href: chosen.link }, icon("link"), chosen.linkLabel) : null,
        chosen.linkCaption ? h("p", { class: "form-hint", text: chosen.linkCaption }) : null,
        h("ol", { class: "steps" }, chosen.steps),
      ];
    panel.replaceChildren(...[
      h("div", { class: "agent-head" },
        h("span", { class: "symbol" }, icon(chosen.symbol)),
        h("div", {}, h("h3", { text: chosen.name }), h("p", { text: chosen.subtitle }))),
      ...body,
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
  return h("section", { class: "card smoked agent", "aria-label": "MCP apps" }, pills, panel);
}

function customTokenCard(mcpUrl, onCreated) {
  const input = h("input", {
    id: "token-name", name: "name", type: "text", maxlength: 80,
    placeholder: "e.g. Grok Bot, Claude Code, AntiGravity", autocomplete: "off",
  });
  const result = h("div", { class: "setup-result", "aria-live": "polite" });
  const submit = h("button", { class: "glass-button compact primary", type: "submit" }, icon("plus"), "Create 1-year token");
  const form = h("form", { class: "token-form" },
    h("div", { class: "rows" },
      h("div", { class: "field" }, h("label", { for: "token-name" }, "App name"), input)),
    h("div", { class: "button-row" }, submit),
    result);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    submit.disabled = true;
    try {
      const created = await request("/web/api/agents/tokens", { name: input.value.trim() || "MCP client" });
      input.value = "";
      result.replaceChildren(tokenSetupResult(mcpUrl, "mcp_json", created));
      toast(`Created 1-year token for ${created.name}.`);
      onCreated?.(created);
    } catch (error) {
      if (error instanceof SignedOut) return showSignIn();
      toast(error.message);
    } finally {
      submit.disabled = false;
    }
  });
  return h("section", { class: "card smoked agent", "aria-label": "Create a 1-year connection token" },
    h("div", { class: "agent-head" },
      h("span", { class: "symbol" }, icon("lock")),
      h("div", {},
        h("h2", { text: "Create a 1-year connection token" }),
        h("p", { text: "Mint a revocable bearer token for any MCP client. Stays valid for 400 days and renews on every use." }))),
    form);
}

async function agentsView(params) {
  const desktop = isDesktop();
  const [info, desktopClients] = await Promise.all([
    request("/web/api/agents"),
    desktop ? desktopApi("/clients").catch(() => ({ clients: [] })) : Promise.resolve({ clients: [] }),
  ]);
  const back = ["#/hub", "Hub"];
  const mcpUrl = info.mcp_url || `${location.origin}/mcp`;
  const intro = "Install Relay Hub in Claude, Grok Bot, Codex, AntiGravity or any MCP app. Connections stay authenticated for at least one year and renew automatically on use.";

  const disconnect = async (agent) => {
    if (!window.confirm(`Disconnect ${agent.name}? It loses access at once and has to reconnect.`)) return;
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
    sub: `${mcpUrl} · Streamable HTTP${info.sign_in ? " (OAuth 2.1 + 1-year bearer tokens)" : " (1-year bearer tokens)"}`,
    trailing: copyButton(mcpUrl, "the MCP server URL"),
  }));
  const clientCard = mcpClientCard(info, mcpUrl, params?.get("client"));
  const connectedList = info.agents.length
    ? rows(info.agents.map((agent) => row({
      symbol: agent.kind === "token" ? "lock" : "terminal",
      title: agent.name,
      sub: [
        `${agent.kind === "token" ? "1-year token" : "OAuth 2.1"} · connected ${instant(agent.created_at, timeZone())} · last used ${ago(agent.last_used_at)}`,
        agent.expires_at ? `Valid through ${dateLabel(agent.expires_at)} (auto-renews on use)` : null,
      ],
      trailing: h("button", { class: "row-action", type: "button", onClick: () => disconnect(agent) }, "Disconnect"),
    })))
    : rows(row({ symbol: "terminal", title: "No app connected yet", sub: "Install an app or generate a 1-year connection to see it here." }));

  if (desktop) {
    const localClients = desktopClients.clients || [];
    const switcher = h("div");
    const panel = h("div", { class: "stack" });
    const showSection = (section, chosen) => {
      switcher.replaceChildren(segmented("AI apps section", [
        ["quick", "Quick install"],
        ["other", "All MCP apps"],
        ["connected", info.agents.length ? `Connected (${info.agents.length})` : "Connected"],
      ], section, (next) => showSection(next, true)));
      const content = section === "quick"
        ? h("div", { class: "stack section-panel panel-scroll tall" },
          sectionCaption("One-click install on this computer"),
          localClients.length
            ? desktopClientsRows(localClients, () => render())
            : notice("info", "No local client installers available."),
          sectionCaption("Cloud assistant (Tailscale)"),
          grokBotCard(mcpUrl, info.sign_in))
        : section === "other"
          ? h("div", { class: "stack section-panel panel-scroll tall" }, mcpUrlRow, clientCard)
          : h("div", { class: "stack section-panel panel-scroll tall" },
            sectionCaption("Connected apps"),
            connectedList,
            customTokenCard(mcpUrl, () => {}));
      panel.replaceChildren(content);
      if (chosen) switcher.querySelector('[aria-pressed="true"]')?.focus();
    };
    showSection(params?.get("client") ? "other" : "quick", false);
    return page(
      h("div", { class: "hero-bar" }, hero("Connect an AI app", "One-click install for Claude, Grok Bot, Codex and AntiGravity — stays authenticated 1+ year.", back), switcher),
      panel,
    );
  }

  return page(
    hero("Connect an AI app", intro, back),
    !info.sign_in
      ? notice("info", "1-year bearer tokens work right away. To also enable OAuth 2.1 browser sign-in, set RELAY_HUB_PUBLIC_URL to your hub's HTTPS address and restart Relay Hub.")
      : null,
    mcpUrlRow,
    sectionCaption("Install in your AI app"),
    clientCard,
    sectionCaption("Connected apps"),
    connectedList,
    customTokenCard(mcpUrl, () => {}),
    caption("Only devices on your tailnet can reach this hub. Connections stay authenticated for at least one year and can be disconnected here at any time."),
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
      const { redirect } = await request(`/web/api/connect/${encodeURIComponent(requestId)}`, { allow });
      status.textContent = allow ? `Approved. Returning you to ${details.name}…` : "Denied. Returning you to the app…";
      status.hidden = false;
      // Back to the agent's own sign-in page on this computer, which finishes the sign-in.
      location.replace(redirect);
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
    h("p", { class: "consent-detail" }, "After approval, your browser returns to ", h("code", { text: details.returns_to }),
      ". Only allow it if you just started signing in from your app. Stays connected for at least one year."),
    problem, status, buttons,
    h("p", { class: "consent-detail", text: "You can disconnect it at any time under Hub, Connect an AI app." }));
}

// Desktop setup: Tailscale, pairing an iPhone, AI apps and settings. Only in the Relay Hub desktop app, whose
// window is the only one the /web/api/desktop endpoints answer.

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

function showPairingCode(box, created) {
  const expires = Date.now() + created.expires_in * 1000;
  const code = h("strong", { class: "pairing-code", text: created.code });
  const countdown = h("p", { class: "form-hint" });
  let timer = null;
  const tick = () => {
    if (!countdown.isConnected) return clearInterval(timer);
    const left = Math.max(0, Math.round((expires - Date.now()) / 1000));
    countdown.textContent = left
      ? `Works once, for the next ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}.`
      : "This code expired. Generate a new one.";
    if (!left) {
      code.classList.add("expired");
      clearInterval(timer);
    }
    return undefined;
  };
  box.replaceChildren(code, countdown);
  timer = setInterval(tick, 1000);
  tick();
}

function pairStep(overview, tailscale) {
  const hubUrl = tailscale.serve?.url || overview.hub.public_url;
  const codeBox = h("div", { class: "pairing", "aria-live": "polite" });
  const generate = actionButton("Generate pairing code", "plus", async () => {
    showPairingCode(codeBox, await desktopApi("/pairing-code", {}));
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
    h("ol", { class: "steps" },
      step(1, "Get Relay and Tailscale on your iPhone",
        h("p", { text: "Install the Relay app, and the Tailscale app signed in to the same tailnet as this computer." })),
      step(2, "Connect your Relay Hub",
        h("p", {}, "In Relay, tap ", h("strong", { text: "Connect your Relay Hub" }), " and enter this address and a pairing code:"),
        snippet(hubUrl, "the hub address")),
      step(3, "Choose Health access",
        h("p", { text: "Allow the health data you want to keep here. Relay uploads it and keeps it up to date." }))),
    h("div", { class: "button-row" }, generate),
    codeBox,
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

function aiStep(overview, desktopClients) {
  const localClients = desktopClients?.clients || [];
  const installedCount = localClients.filter((client) => client.installed).length;
  const browser = h("div", { class: "setup-result", "aria-live": "polite" });
  const signIn = actionButton("Sign in your browser (for OAuth)", "browser", async () => {
    const result = await desktopApi("/browser-sign-in", {});
    browser.replaceChildren(h("p", { class: "step-note" },
      result.opened ? "Your browser opened your hub and signs in by itself. If it didn't, open " : "Open ",
      h("code", { text: result.url.replace(/#.*$/, "") }), " and enter ", h("strong", { text: result.code }), ". The code works once, for 10 minutes."));
  });
  return setupCard(3, "Connect AI apps", "Install Relay Hub in Claude, Grok Bot, Codex and AntiGravity with one click — stays authenticated 1+ year.", installedCount > 0,
    localClients.length ? desktopClientsRows(localClients, () => render()) : null,
    rows(row({
      symbol: "globe",
      title: "xAI Grok Bot & all MCP apps",
      sub: "Generate a 1-year Grok Bot connection, manage connected apps, or set up Cursor and VS Code",
      href: "#/hub/agents",
    })),
    h("div", { class: "button-row" }, signIn),
    browser);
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
  const [overview, tailscale, desktopClients] = await Promise.all([
    desktopApi(""),
    desktopApi("/tailscale"),
    desktopApi("/clients").catch(() => ({ clients: [] })),
  ]);
  const serveOn = Boolean(tailscale.serve?.active);
  const paired = overview.devices.length > 0;
  const aiInstalled = (desktopClients.clients || []).some((client) => client.installed);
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
    if (aiInstalled) buttons[2]?.classList.add("done");
    switcher.replaceChildren(control);
    const content = stepName === "tailscale"
      ? tailscaleStep(tailscale)
      : stepName === "pair"
        ? pairStep(overview, tailscale)
        : stepName === "ai"
          ? aiStep(overview, desktopClients)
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
    h("p", { id: "code-help" }, "On your server, run ",
      h("code", { text: "docker compose exec relay-hub relay-hub web-login" }),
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

// Navigation

const TABS = [
  ["today", "#/", "Today", "heart"],
  ["data", "#/data", "Data", "drive"],
  ["meals", "#/meals", "Meals", "fork"],
  ["server", "#/server", "Server", "server"],
  ["hub", "#/hub", "Hub", "gear"],
];
const ROUTES = [
  [/^\/$/, todayView, "today"],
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
  if (path === "/" || path === "/data" || path === "/meals" || path === "/server" || path === "/hub") return 0;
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
}

async function start() {
  refreshButton.append(icon("refresh"));
  refreshButton.addEventListener("click", refresh);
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
    if (!document.hidden && state.session && Date.now() - state.renderedAt > 60_000) refresh();
  });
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
