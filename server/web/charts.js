// Small SVG charts: daily columns for totals and an average line with its daily range for measurements.
// Thin marks, hairline grid, one baseline; every value is also listed in a table view next to the chart.

import { h, svg, compact } from "./ui.js";

const PLOT_HEIGHT = 170;
const AXIS_BAND = 26;
const TOP = 20;
const LEFT = 44;
const RIGHT = 8;

const tooltip = () => document.getElementById("tooltip");

export function showTooltip(target, title, rows) {
  const element = tooltip();
  element.replaceChildren(
    ...rows.map(([value, label, color]) =>
      h("div", {},
        h("strong", {}, color ? h("i", { class: "key", "data-color": color }) : null, value),
        label ? h("span", { text: label }) : null)),
    h("span", { text: title }),
  );
  for (const key of element.querySelectorAll(".key")) key.style.background = key.dataset.color;
  element.hidden = false;
  const box = target.getBoundingClientRect();
  const width = element.offsetWidth, height = element.offsetHeight;
  const left = Math.min(Math.max(8, box.left + box.width / 2 - width / 2), window.innerWidth - width - 8);
  const above = box.top - height - 10;
  element.style.left = `${left}px`;
  element.style.top = `${above > 8 ? above : box.bottom + 10}px`;
}

export function hideTooltip() {
  tooltip().hidden = true;
}

// Rounded tick steps: 1, 2, 2.5 or 5 times a power of ten.
function niceStep(span, count) {
  const raw = span / Math.max(1, count);
  const power = 10 ** Math.floor(Math.log10(raw || 1));
  return [1, 2, 2.5, 5, 10].map((factor) => factor * power).find((step) => step >= raw) || raw;
}

function ticks(low, high, count = 4) {
  if (high === low) high = low + 1;
  const step = niceStep(high - low, count);
  const start = Math.floor(low / step) * step;
  const end = Math.ceil(high / step) * step;
  const values = [];
  for (let value = start; value <= end + step / 2; value += step) values.push(Number(value.toFixed(10)));
  return values;
}

// Re-render on resize so text and hairlines stay crisp at every width.
function responsive(container, render) {
  let width = 0;
  const draw = () => {
    const next = Math.round(container.clientWidth);
    if (!next || next === width) return;
    width = next;
    container.replaceChildren(render(width));
  };
  new ResizeObserver(draw).observe(container);
  requestAnimationFrame(draw);
}

function frame(width, yTicks, scale, format) {
  const root = svg("svg", { width, height: TOP + PLOT_HEIGHT + AXIS_BAND, role: "presentation" });
  for (const value of yTicks) {
    const y = Math.round(scale(value)) + 0.5;
    root.append(svg("line", { class: "grid", x1: LEFT, x2: width - RIGHT, y1: y, y2: y }));
    const label = svg("text", { x: LEFT - 8, y: y + 4, "text-anchor": "end" });
    label.textContent = format(value);
    root.append(label);
  }
  return root;
}

function xLabels(root, points, x, plotWidth) {
  const every = Math.max(1, Math.ceil(points.length / Math.max(1, Math.floor(plotWidth / 46))));
  points.forEach((point, index) => {
    const isLast = index === points.length - 1;
    if (!isLast && (points.length - 1 - index) % every !== 0) return;
    const label = svg("text", { x: x(index), y: TOP + PLOT_HEIGHT + 18, "text-anchor": "middle" });
    label.textContent = point.label;
    root.append(label);
  });
}

function columnPath(x, y, width, base) {
  const radius = Math.min(4, width / 2, base - y);
  return `M${x},${base}V${y + radius}Q${x},${y} ${x + radius},${y}H${x + width - radius}Q${x + width},${y} ${x + width},${y + radius}V${base}Z`;
}

/**
 * Daily totals as columns. The latest day carries the accent; earlier days are a quieter step of the same mint.
 * points: [{label, title, value}] with value null for days without data.
 */
export function columnChart(container, { points, format, describe, name }) {
  container.classList.add("chart");
  const values = points.map((point) => point.value).filter((value) => value !== null && value !== undefined);
  if (!values.length) {
    container.classList.add("empty");
    container.textContent = "No data in this range.";
    return;
  }
  const yTicks = ticks(0, Math.max(...values));
  const top = yTicks.at(-1);
  const scale = (value) => TOP + PLOT_HEIGHT - (value / top) * PLOT_HEIGHT;
  const lastWithData = points.findLastIndex((point) => point.value !== null && point.value !== undefined);

  responsive(container, (width) => {
    const root = frame(width, yTicks, scale, compact);
    root.setAttribute("aria-label", name);
    const plotWidth = width - LEFT - RIGHT;
    const band = plotWidth / points.length;
    const barWidth = Math.max(2, Math.min(24, band * 0.62));
    const x = (index) => LEFT + band * (index + 0.5);
    const base = TOP + PLOT_HEIGHT;
    points.forEach((point, index) => {
      const hit = svg("rect", {
        class: "hit", x: LEFT + band * index, y: TOP, width: band, height: PLOT_HEIGHT, tabindex: 0,
        role: "img", "aria-label": `${point.title}: ${point.value === null ? "no data" : describe(point.value)}`,
      });
      const show = () => showTooltip(hit, point.title, [[point.value === null ? "No data" : describe(point.value)]]);
      hit.addEventListener("pointerenter", show);
      hit.addEventListener("focus", show);
      hit.addEventListener("pointerleave", hideTooltip);
      hit.addEventListener("blur", hideTooltip);
      root.append(hit);
      if (point.value === null || point.value === undefined) return;
      const y = Math.min(scale(point.value), base - 1);
      root.append(svg("path", {
        class: index === lastWithData ? "bar" : "bar muted",
        d: columnPath(x(index) - barWidth / 2, y, barWidth, base),
      }));
      if (index === lastWithData) {
        const label = svg("text", { class: "label", x: x(index), y: y - 7, "text-anchor": "middle" });
        label.textContent = format(point.value);
        root.append(label);
      }
    });
    root.append(svg("line", { class: "grid", x1: LEFT, x2: width - RIGHT, y1: base + 0.5, y2: base + 0.5 }));
    xLabels(root, points, x, plotWidth);
    return root;
  });
}

/**
 * Daily average as a line over the day's lowest-to-highest range. points: [{label, title, average, min, max}].
 * A crosshair snaps to the nearest day; arrow keys move it when the chart has focus.
 */
export function rangeChart(container, { points, format, describe, name }) {
  container.classList.add("chart");
  const known = points.filter((point) => point.average !== null && point.average !== undefined);
  if (!known.length) {
    container.classList.add("empty");
    container.textContent = "No data in this range.";
    return;
  }
  const low = Math.min(...known.map((point) => point.min ?? point.average));
  const high = Math.max(...known.map((point) => point.max ?? point.average));
  const pad = (high - low || Math.abs(high) || 1) * 0.08;
  const yTicks = ticks(low - pad, high + pad);
  const [bottom, top] = [yTicks[0], yTicks.at(-1)];
  const scale = (value) => TOP + PLOT_HEIGHT - ((value - bottom) / (top - bottom)) * PLOT_HEIGHT;
  const lastIndex = points.findLastIndex((point) => point.average !== null && point.average !== undefined);

  responsive(container, (width) => {
    const root = frame(width, yTicks, scale, compact);
    root.setAttribute("aria-label", name);
    const plotWidth = width - LEFT - RIGHT;
    const band = plotWidth / points.length;
    const x = (index) => LEFT + band * (index + 0.5);
    // Runs of consecutive days with data; gaps stay gaps.
    const runs = [];
    points.forEach((point, index) => {
      if (point.average === null || point.average === undefined) return;
      const run = runs.at(-1);
      if (run && run.at(-1) === index - 1) run.push(index);
      else runs.push([index]);
    });
    for (const run of runs) {
      const upper = run.map((index) => `${x(index)},${scale(points[index].max ?? points[index].average)}`);
      const lower = run.map((index) => `${x(index)},${scale(points[index].min ?? points[index].average)}`).reverse();
      if (run.length > 1) root.append(svg("path", { class: "band", d: `M${upper.join("L")}L${lower.join("L")}Z` }));
      root.append(svg("path", {
        class: "line", d: `M${run.map((index) => `${x(index)},${scale(points[index].average)}`).join("L")}`,
      }));
    }
    const sparse = points.length <= 14;
    points.forEach((point, index) => {
      if (point.average === null || point.average === undefined) return;
      if (isSingleDay(runs, index) || sparse || index === lastIndex) {
        root.append(svg("circle", { class: "marker", cx: x(index), cy: scale(point.average), r: 4 }));
      }
    });
    const label = svg("text", {
      class: "label", x: Math.min(x(lastIndex), width - RIGHT - 4), y: scale(points[lastIndex].average) - 10,
      "text-anchor": x(lastIndex) > width - 40 ? "end" : "middle",
    });
    label.textContent = format(points[lastIndex].average);
    root.append(label);
    root.append(svg("line", { class: "grid", x1: LEFT, x2: width - RIGHT, y1: TOP + PLOT_HEIGHT + 0.5, y2: TOP + PLOT_HEIGHT + 0.5 }));
    xLabels(root, points, x, plotWidth);

    const crosshair = svg("line", { class: "crosshair", y1: TOP, y2: TOP + PLOT_HEIGHT, visibility: "hidden" });
    const focusMarker = svg("circle", { class: "marker", r: 5, visibility: "hidden" });
    const overlay = svg("rect", {
      class: "hit", x: LEFT, y: TOP, width: plotWidth, height: PLOT_HEIGHT, tabindex: 0, role: "img",
      "aria-label": `${name}. Use the arrow keys to read each day.`,
    });
    root.append(crosshair, focusMarker, overlay);
    let current = lastIndex;
    const show = (index) => {
      current = Math.max(0, Math.min(points.length - 1, index));
      const point = points[current];
      crosshair.setAttribute("x1", Math.round(x(current)) + 0.5);
      crosshair.setAttribute("x2", Math.round(x(current)) + 0.5);
      crosshair.setAttribute("visibility", "visible");
      if (point.average === null || point.average === undefined) {
        focusMarker.setAttribute("visibility", "hidden");
        showTooltip(crosshair, point.title, [["No data"]]);
        return;
      }
      focusMarker.setAttribute("cx", x(current));
      focusMarker.setAttribute("cy", scale(point.average));
      focusMarker.setAttribute("visibility", "visible");
      const rows = [[describe(point.average), "Average"]];
      if (point.min !== null && point.min !== undefined) rows.push([`${describe(point.min)} – ${describe(point.max)}`, "Range"]);
      showTooltip(focusMarker, point.title, rows);
    };
    const hide = () => {
      crosshair.setAttribute("visibility", "hidden");
      focusMarker.setAttribute("visibility", "hidden");
      hideTooltip();
    };
    overlay.addEventListener("pointermove", (event) => {
      const box = overlay.getBoundingClientRect();
      show(Math.floor(((event.clientX - box.left) / box.width) * points.length));
    });
    overlay.addEventListener("pointerleave", hide);
    overlay.addEventListener("focus", () => show(current));
    overlay.addEventListener("blur", hide);
    overlay.addEventListener("keydown", (event) => {
      const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
      if (!step) return;
      event.preventDefault();
      show(current + step);
    });
    return root;
  });
}

function isSingleDay(runs, index) {
  return runs.some((run) => run.length === 1 && run[0] === index);
}

// The values behind a chart, for reading without hovering.
export function tableView(caption, headers, rows) {
  return h("details", { class: "table-view" },
    h("summary", { text: caption }),
    h("div", { class: "table-scroll" },
      h("table", {},
        h("thead", {}, h("tr", {}, headers.map((header) => h("th", { scope: "col", text: header })))),
        h("tbody", {}, rows.map((row) => h("tr", {}, row.map((cell, index) =>
          index === 0 ? h("th", { scope: "row", text: cell }) : h("td", { text: cell }))))))));
}
