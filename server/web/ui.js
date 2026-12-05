// DOM building, icons and formatting shared by every view. Data is only ever inserted as text.

const SVG = "http://www.w3.org/2000/svg";

// Builds an element. Strings become text nodes, so values from the hub are never parsed as markup.
export function h(tag, props = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(props || {})) {
    if (value === null || value === undefined || value === false) continue;
    if (key === "class") element.className = value;
    else if (key === "text") element.textContent = value;
    else if (key.startsWith("on")) element.addEventListener(key.slice(2).toLowerCase(), value);
    else if (key === "dataset") Object.assign(element.dataset, value);
    else element.setAttribute(key, value === true ? "" : value);
  }
  append(element, children);
  return element;
}

export function append(parent, children) {
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    parent.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return parent;
}

export function svg(tag, attributes = {}) {
  const element = document.createElementNS(SVG, tag);
  for (const [key, value] of Object.entries(attributes)) {
    if (value !== null && value !== undefined) element.setAttribute(key, value);
  }
  return element;
}

// Line icons on a 24-point grid, drawn in the spirit of the app's SF Symbols.
const rays = (from, to, count, width = 1.5) =>
  Array.from({ length: count }, (_, index) => {
    const angle = (index * 2 * Math.PI) / count;
    const [cos, sin] = [Math.cos(angle), Math.sin(angle)];
    const point = (radius) => `${(12 + cos * radius).toFixed(2)} ${(12 + sin * radius).toFixed(2)}`;
    return ["path", { d: `M${point(from)}L${point(to)}`, "stroke-width": width }];
  });

const ICONS = {
  sync: [
    ["path", { d: "M4.5 12a7.5 7.5 0 0 1 13-5.1L19.5 9M19.5 4.5V9H15" }],
    ["path", { d: "M19.5 12a7.5 7.5 0 0 1-13 5.1L4.5 15M4.5 19.5V15H9" }],
  ],
  drive: [
    ["path", { d: "M3.5 13.5 6 6.6A2.2 2.2 0 0 1 8 5h8a2.2 2.2 0 0 1 2 1.6l2.5 6.9" }],
    ["rect", { x: 3.5, y: 13.5, width: 17, height: 6, rx: 2.2 }],
    ["path", { d: "M16.5 16.5h.01", "stroke-width": 2.4 }],
  ],
  fork: [
    ["path", { d: "M5.5 3v5.5a2.5 2.5 0 0 0 5 0V3M8 3v18" }],
    ["path", { d: "M18 21V3c-2.2 1.4-3.5 4-3.5 7.5V14H18" }],
  ],
  gear: [["circle", { cx: 12, cy: 12, r: 3 }], ["circle", { cx: 12, cy: 12, r: 6.4 }], ...rays(6.4, 8.8, 8, 2.3)],
  heart: [["path", { d: "M12 20s-7.5-4.6-7.5-10.2A4.3 4.3 0 0 1 12 7.4a4.3 4.3 0 0 1 7.5 2.4C19.5 15.4 12 20 12 20z" }]],
  moon: [["path", { d: "M19.5 14.6A7.6 7.6 0 1 1 9.4 4.5a6.1 6.1 0 0 0 10.1 10.1z" }]],
  walk: [
    ["circle", { cx: 13, cy: 4.4, r: 1.7 }],
    ["path", { d: "M12.6 8 11 14l3 3 1 4.5M11 14l-2.6 7M12.6 8 9 10.6v3M12.6 8l2.6 3 2.6.6" }],
  ],
  run: [
    ["circle", { cx: 15.5, cy: 4.4, r: 1.7 }],
    ["path", { d: "M13.8 7.6 10.6 13l3.6 2.6-1.6 5.4M10.6 13 9 16.6H5M13.8 7.6 9.6 8.6 7.6 11M13.8 7.6l2 3.5 3.6 1" }],
  ],
  dumbbell: [
    ["path", { d: "M6.5 8.5v7M17.5 8.5v7M4 10v4M20 10v4M6.5 12h11" }],
  ],
  body: [["circle", { cx: 12, cy: 4.4, r: 1.7 }], ["path", { d: "M7.5 9h9M12 7.6v6.6M10 21l.4-6.8h3.2L14 21" }]],
  sun: [["circle", { cx: 12, cy: 12, r: 3.8 }], ...rays(6.4, 8.6, 8)],
  wave: [["path", { d: "M3 12h4l2-5 3.5 10 2.5-7 1.5 2H21" }]],
  flame: [
    ["path", { d: "M12 21c-3.3 0-6-2.5-6-5.8 0-3.3 2.4-5.2 3.6-8 .5 1.8 1.5 2.9 2.6 3.4.3-2.8 1.4-5.2 3.3-7.1.3 3.1 2.5 5.4 2.5 9.5 0 4.6-2.7 8-6 8z" }],
    ["path", { d: "M12 21c-1.5 0-2.6-1.1-2.6-2.6 0-1.6 1.2-2.4 2.6-4 1.4 1.6 2.6 2.4 2.6 4 0 1.5-1.1 2.6-2.6 2.6z" }],
  ],
  clock: [["circle", { cx: 12, cy: 12, r: 8.5 }], ["path", { d: "M12 7.5V12l3 2" }]],
  up: [["path", { d: "M12 19.5V5M6.5 10.5 12 5l5.5 5.5" }]],
  list: [
    ["path", { d: "M9 7h11M9 12h11M9 17h11" }],
    ["path", { d: "M4.6 7h.01M4.6 12h.01M4.6 17h.01", "stroke-width": 2.4 }],
  ],
  chevron: [["path", { d: "m9 5 7 7-7 7" }]],
  back: [["path", { d: "m15 5-7 7 7 7" }]],
  plus: [["path", { d: "M12 5v14M5 12h14" }]],
  minimize: [["path", { d: "M6.5 12h11" }]],
  close: [["path", { d: "m6.5 6.5 11 11m0-11-11 11" }]],
  lock: [["rect", { x: 5, y: 10.5, width: 14, height: 10, rx: 2.5 }], ["path", { d: "M8.5 10.5v-3a3.5 3.5 0 0 1 7 0v3" }]],
  check: [["circle", { cx: 12, cy: 12, r: 8.5 }], ["path", { d: "m8.4 12.2 2.5 2.5 4.7-5" }]],
  alert: [["circle", { cx: 12, cy: 12, r: 8.5 }], ["path", { d: "M12 7.5V13M12 16.3h.01" }]],
  hourglass: [["path", { d: "M7 3.5h10M7 20.5h10M8 3.5c0 4 4 5.5 4 8.5s-4 4.5-4 8.5M16 3.5c0 4-4 5.5-4 8.5s4 4.5 4 8.5" }]],
  trash: [["path", { d: "M4.5 7h15M9.5 7V4.5h5V7M6.5 7l1 13h9l1-13" }]],
  refresh: [["path", { d: "M19.5 12A7.5 7.5 0 1 1 17 6.4M17.5 2.8v3.9h-3.9" }]],
  download: [["path", { d: "M12 4v11M7.5 10.5 12 15l4.5-4.5M5 19.5h14" }]],
  logout: [["path", { d: "M14.5 4.5h-8a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h8M10 12h10.5M17 8.5l3.5 3.5-3.5 3.5" }]],
  phone: [["rect", { x: 7, y: 2.5, width: 10, height: 19, rx: 2.6 }], ["path", { d: "M11 5.2h2" }]],
  browser: [["rect", { x: 3, y: 4.5, width: 18, height: 15, rx: 2.5 }], ["path", { d: "M3 8.8h18" }]],
  globe: [
    ["circle", { cx: 12, cy: 12, r: 8.5 }],
    ["path", { d: "M3.5 12h17M12 3.5c2.3 2.4 3.4 5.2 3.4 8.5s-1.1 6.1-3.4 8.5c-2.3-2.4-3.4-5.2-3.4-8.5S9.7 5.9 12 3.5z" }],
  ],
  bike: [
    ["circle", { cx: 6, cy: 15.5, r: 3.6 }],
    ["circle", { cx: 18, cy: 15.5, r: 3.6 }],
    ["path", { d: "m6 15.5 4-7h5.2l2.8 7M10 8.5l3 7H6M14 5.8h2.4" }],
  ],
  dumbbell: [["path", { d: "M6.5 7.5v9M17.5 7.5v9M4 9.5v5M20 9.5v5M6.5 12h11" }]],
  swim: [["circle", { cx: 16.5, cy: 7, r: 1.7 }], ["path", { d: "M3 17c1.5 1 3 1 4.5 0s3-1 4.5 0 3 1 4.5 0 3-1 4.5 0M7 13l4-4.5 3.5 3L12 14" }]],
  terminal: [["rect", { x: 3, y: 4.5, width: 18, height: 15, rx: 2.5 }], ["path", { d: "m7.5 9.5 3 2.5-3 2.5M12.5 15h4" }]],
  copy: [
    ["rect", { x: 8.5, y: 8.5, width: 11, height: 11, rx: 2.2 }],
    ["path", { d: "M15.5 8.5V6.7a2.2 2.2 0 0 0-2.2-2.2H6.7a2.2 2.2 0 0 0-2.2 2.2v6.6a2.2 2.2 0 0 0 2.2 2.2h1.8" }],
  ],
  shield: [["path", { d: "M12 3.5 5 6.3v5.2c0 4.3 3 7.7 7 9 4-1.3 7-4.7 7-9V6.3z" }], ["path", { d: "m9 12 2.2 2.2 3.9-4.2" }]],
  link: [["path", { d: "M10 14a4.2 4.2 0 0 0 6 0l3-3a4.2 4.2 0 0 0-6-6l-1.2 1.2M14 10a4.2 4.2 0 0 0-6 0l-3 3a4.2 4.2 0 0 0 6 6l1.2-1.2" }]],
  server: [
    ["rect", { x: 4, y: 4.5, width: 16, height: 6.2, rx: 2 }],
    ["rect", { x: 4, y: 13.3, width: 16, height: 6.2, rx: 2 }],
    ["path", { d: "M8 7.6h.01M8 16.4h.01", "stroke-width": 2.4 }],
    ["path", { d: "M12 7.6h4.5M12 16.4h4.5" }],
  ],
  stop: [["rect", { x: 6, y: 6, width: 12, height: 12, rx: 2.5 }]],
  play: [["path", { d: "M7.5 5.8v12.4a1 1 0 0 0 1.5.86l10.2-6.2a1 1 0 0 0 0-1.72L9 4.94a1 1 0 0 0-1.5.86z" }]],
  power: [["path", { d: "M12 3.5v8M7.5 6.2a7.5 7.5 0 1 0 9 0" }]],
  grid: [
    ["rect", { x: 4, y: 4, width: 6.5, height: 6.5, rx: 1.8 }],
    ["rect", { x: 13.5, y: 4, width: 6.5, height: 6.5, rx: 1.8 }],
    ["rect", { x: 4, y: 13.5, width: 6.5, height: 6.5, rx: 1.8 }],
    ["rect", { x: 13.5, y: 13.5, width: 6.5, height: 6.5, rx: 1.8 }],
  ],
};

export function icon(name, label) {
  const element = svg("svg", {
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": 1.5,
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
    "aria-hidden": label ? null : "true",
    role: label ? "img" : null,
    "aria-label": label || null,
  });
  for (const [tag, attributes] of ICONS[name] || ICONS.wave) element.append(svg(tag, attributes));
  return element;
}

// Formatting

const numberFormats = new Map();
export function number(value, digits = 0) {
  if (value === null || value === undefined || Number.isNaN(value)) return "—";
  if (!numberFormats.has(digits)) {
    numberFormats.set(digits, new Intl.NumberFormat(undefined, { maximumFractionDigits: digits }));
  }
  return numberFormats.get(digits).format(value);
}

const compactFormat = new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 });
export const compact = (value) => (Math.abs(value) >= 1000 ? compactFormat.format(value) : number(value, 1));

// Sensible precision for a measurement: whole numbers when large, more digits when small.
export function auto(value) {
  if (value === null || value === undefined) return "—";
  const size = Math.abs(value);
  return number(value, size >= 100 ? 0 : size >= 10 ? 1 : 2);
}

const UNITS = { "count/min": "bpm", count: "", degC: "°C", dBASPL: "dB", appleEffortScore: "", "%": "%" };

// A value with its unit, converting metres to kilometres where it reads better.
export function measure(value, unit) {
  if (value === null || value === undefined) return { value: "—", unit: "" };
  if (unit === "m" && Math.abs(value) >= 1000) return { value: number(value / 1000, 2), unit: "km" };
  if (unit === "min" && Math.abs(value) >= 600) return { value: duration(value), unit: "" };
  return { value: auto(value), unit: unit in UNITS ? UNITS[unit] : unit || "" };
}
export const measureText = (value, unit) => {
  const shown = measure(value, unit);
  return shown.unit ? `${shown.value} ${shown.unit}` : shown.value;
};

export function duration(minutes) {
  if (minutes === null || minutes === undefined) return "—";
  const total = Math.round(minutes);
  const hours = Math.floor(total / 60);
  const rest = total % 60;
  if (!hours) return `${rest} min`;
  return rest ? `${hours} h ${rest} min` : `${hours} h`;
}

// Local record times arrive as ISO strings with their own offset; show them as recorded.
export const clock = (iso) => (iso ? iso.slice(11, 16) : "—");

const dayFormat = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short", timeZone: "UTC" });
const shortDayFormat = new Intl.DateTimeFormat(undefined, { weekday: "short", timeZone: "UTC" });
const dateFormat = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" });
const monthDayFormat = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", timeZone: "UTC" });
const asDate = (day) => new Date(`${day.slice(0, 10)}T12:00:00Z`);
export const dayLabel = (day) => dayFormat.format(asDate(day));
export const shortDate = (day) => monthDayFormat.format(asDate(day));
export const weekday = (day) => shortDayFormat.format(asDate(day));
export const dateLabel = (day) => dateFormat.format(asDate(day));

// Calendar arithmetic on YYYY-MM-DD strings.
export function addDays(day, count) {
  const date = asDate(day);
  date.setUTCDate(date.getUTCDate() + count);
  return date.toISOString().slice(0, 10);
}

export function todayIn(timeZone) {
  const parts = new Intl.DateTimeFormat("en-CA", { timeZone, year: "numeric", month: "2-digit", day: "2-digit" })
    .formatToParts(new Date());
  const get = (type) => parts.find((part) => part.type === type).value;
  return `${get("year")}-${get("month")}-${get("day")}`;
}

// A UTC instant shown in the hub's time zone: "12:04" today, otherwise with the date.
export function instant(iso, timeZone) {
  if (!iso) return "—";
  const date = new Date(iso);
  const sameDay = todayIn(timeZone) === new Intl.DateTimeFormat("en-CA", { timeZone }).format(date);
  const options = sameDay
    ? { hour: "2-digit", minute: "2-digit", timeZone }
    : { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit", timeZone };
  return new Intl.DateTimeFormat(undefined, options).format(date);
}

export function ago(iso) {
  if (!iso) return null;
  const minutes = Math.round((Date.now() - new Date(iso).getTime()) / 60000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 48) return `${hours} h ago`;
  return `${Math.round(hours / 24)} days ago`;
}

export function formatBytes(count) {
  if (count === null || count === undefined || Number.isNaN(count)) return "—";
  if (count < 1024) return `${count} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = count / 1024;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${number(value, value >= 100 ? 0 : 1)} ${units[index]}`;
}

export function formatUptime(seconds) {
  if (seconds === null || seconds === undefined || Number.isNaN(seconds)) return "—";
  const total = Math.max(0, Math.floor(seconds));
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  if (days > 0) return hours > 0 ? `${days}d ${hours}h` : `${days}d ${minutes}m`;
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m ${secs}s`;
  return `${secs}s`;
}

export const sentence = (text) => (text ? text.charAt(0).toUpperCase() + text.slice(1).replaceAll("_", " ") : "");
