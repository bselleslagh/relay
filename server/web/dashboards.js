// Declarative dashboard renderer for Relay Hub (Desktop app + Web UI).
// Draws evaluated snapshots from the hub with zero client-side math and zero innerHTML.

import { h, svg, icon, compact, number, auto, ago, instant } from "./ui.js";
import { showTooltip, hideTooltip } from "./charts.js";

const TONE_COLOR = {
  accent: "#87e8c2",
  good: "#5ce09e",
  warn: "#ffb340",
  alert: "#ff6b6b",
  muted: "#8ea8a8",
  blue: "#63b3ff",
  purple: "#b392f0",
  coral: "#ff8c69",
};

const STACK_COLOR = {
  deep: "#5e9eff",
  rem: "#ff9966",
  light: "#87e8c2",
};

const toneColor = (tone) => TONE_COLOR[tone] || TONE_COLOR.accent;

function dashboardIconName(name) {
  if (!name) return "wave";
  const key = String(name).toLowerCase().replace(/\.fill$/, "");
  const map = {
    "figure.run": "run",
    run: "run",
    "figure.walk": "walk",
    walk: "walk",
    dumbbell: "dumbbell",
    "moon.stars": "moon",
    moon: "moon",
    heart: "heart",
    flame: "flame",
    "fork.knife": "fork",
    fork: "fork",
    "square.grid.2x2": "grid",
    grid: "grid",
    sun: "sun",
    "sun.max": "sun",
    "waveform.path.ecg": "wave",
    wave: "wave",
  };
  return map[key] || "wave";
}

function formatAxisTick(value, format) {
  if (format === "duration_min") {
    const hVal = Math.round(value / 60);
    return `${hVal}h`;
  }
  if (format === "clock_hour") {
    const wrapped = ((value % 24) + 24) % 24;
    const hh = Math.floor(wrapped);
    const mm = Math.round((wrapped - hh) * 60);
    return `${String(hh).padStart(2, "0")}:${String(mm).padStart(2, "0")}`;
  }
  if (format === "percent") return `${Math.round(value)}%`;
  if (format === "pace_min_per_km") {
    const total = Math.round(value * 60);
    return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
  }
  return compact(value);
}

function formatTooltipVal(value, unit, format) {
  if (value === null || value === undefined) return "No data";
  if (format === "duration_min") {
    const mins = Math.round(value);
    const hrs = Math.floor(mins / 60);
    const rem = Math.abs(mins % 60);
    return hrs > 0 ? `${hrs}h${String(rem).padStart(2, "0")}` : `${rem} min`;
  }
  if (format === "clock_hour") return formatAxisTick(value, "clock_hour");
  if (format === "percent") return `${number(value, 0)}%`;
  if (format === "pace_min_per_km") return `${formatAxisTick(value, "pace_min_per_km")} /km`;
  return unit && unit !== "ratio" && unit !== "clock" ? `${auto(value)} ${unit}` : auto(value);
}

function niceTicks(low, high, count = 4) {
  if (!Number.isFinite(low) || !Number.isFinite(high)) return [0, 1];
  if (high <= low) high = low + 1;
  const raw = (high - low) / Math.max(1, count);
  const power = 10 ** Math.floor(Math.log10(raw || 1));
  const step = [1, 2, 2.5, 5, 10].map((f) => f * power).find((s) => s >= raw) || raw;
  const start = Math.floor(low / step) * step;
  const end = Math.ceil(high / step) * step;
  const out = [];
  for (let v = start; v <= end + step * 0.5; v += step) out.push(Number(v.toFixed(6)));
  return out;
}

function responsiveSvg(container, render) {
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

function cardHeader(widget, extraRight = null) {
  const right = [];
  if (widget.coverage) right.push(h("span", { class: "dash-pill muted", text: widget.coverage }));
  if (extraRight) right.push(extraRight);
  return h(
    "div",
    { class: "dash-card-head" },
    h(
      "div",
      { class: "dash-card-titles" },
      h("h3", { text: widget.title }),
      widget.subtitle ? h("p", { class: "dash-card-sub", text: widget.subtitle }) : null,
    ),
    right.length ? h("div", { class: "dash-card-meta" }, ...right) : null,
  );
}

// 1. AI Analysis / Coach Brief
function renderBrief(widget, rootEl) {
  const d = widget.data || {};
  const status = d.status || "neutral";
  const statusLabel = status === "good" ? "Good" : status === "watch" ? "Watch" : status === "alert" ? "Attention" : "Brief";
  const bullets = Array.isArray(d.bullets) ? d.bullets : [];
  const links = Array.isArray(d.links) ? d.links : [];

  const footerBits = [];
  if (d.actor) footerBits.push(`Analysis by ${d.actor}`);
  if (d.updated_at) footerBits.push(instant(d.updated_at));

  return h(
    "section",
    { class: `dash-card smoked dash-brief tone-${status}`, id: `widget-${widget.id}` },
    h(
      "div",
      { class: "dash-card-head" },
      h("div", { class: "dash-brief-eyebrow" }, icon("wave"), h("span", { text: widget.title })),
      h("span", { class: `dash-pill tone-${status}`, text: statusLabel }),
    ),
    d.headline ? h("p", { class: "dash-brief-headline", text: d.headline }) : null,
    bullets.length
      ? h(
          "ul",
          { class: "dash-brief-bullets" },
          ...bullets.map((line) => h("li", { text: String(line) })),
        )
      : null,
    d.next_step
      ? h(
          "div",
          { class: "dash-brief-next" },
          h("strong", { text: "Next step" }),
          h("span", { text: String(d.next_step) }),
        )
      : null,
    links.length
      ? h(
          "div",
          { class: "dash-brief-links" },
          h("span", { class: "dash-brief-links-label", text: "Dig deeper:" }),
          ...links.map((item) =>
            h(
              "button",
              {
                class: "dash-chip",
                type: "button",
                onClick: () => {
                  const target = rootEl.querySelector(`#widget-${item.widget_id}`);
                  if (target) target.scrollIntoView({ behavior: "smooth", block: "start" });
                },
              },
              item.label || item.widget_id,
            ),
          ),
        )
      : null,
    footerBits.length ? h("p", { class: "dash-brief-foot", text: footerBits.join(" · ") }) : null,
  );
}

// 2. KPI Grid
function renderKpiGrid(widget) {
  const items = Array.isArray(widget.data?.items) ? widget.data.items : [];
  return h(
    "section",
    { class: "dash-card smoked", id: `widget-${widget.id}` },
    cardHeader(widget),
    items.length
      ? h(
          "div",
          { class: "dash-kpi-grid" },
          ...items.map((item) =>
            h(
              "div",
              { class: "dash-kpi-cell" },
              h("span", { class: "dash-kpi-label", text: item.label || "" }),
              h("div", { class: "dash-kpi-value", text: item.formatted ?? "—" }),
              item.delta
                ? h("span", { class: `dash-delta tone-${item.tone || "accent"}`, text: String(item.delta) })
                : null,
              item.caption ? h("span", { class: "dash-kpi-cap", text: String(item.caption) }) : null,
            ),
          ),
        )
      : h("p", { class: "dash-empty-text", text: "No metrics available yet." }),
  );
}

// 3. Progress card
function renderProgress(widget) {
  const d = widget.data || {};
  const tone = d.tone || "accent";
  const hasTarget = d.target !== null && d.target !== undefined;
  const pct = Math.max(0, Math.min(100, Math.round((d.ratio || 0) * 100)));
  const fill = h("div", { class: `dash-progress-fill tone-${tone}` });
  fill.style.width = `${pct}%`;

  return h(
    "section",
    { class: "dash-card smoked dash-progress", id: `widget-${widget.id}` },
    cardHeader(widget, d.badge ? h("span", { class: `dash-pill tone-${tone}`, text: d.badge }) : null),
    h(
      "div",
      { class: "dash-progress-nums" },
      h("strong", { text: d.formatted_value ?? "—" }),
      d.formatted_target ? h("span", { class: "dash-progress-target", text: ` / ${d.formatted_target}` }) : null,
    ),
    hasTarget
      ? h("div", { class: "dash-progress-track", role: "progressbar", "aria-valuenow": pct, "aria-valuemin": 0, "aria-valuemax": 100 }, fill)
      : null,
    d.caption ? h("p", { class: "dash-card-sub", text: d.caption }) : null,
  );
}

// 4. Layered Time-Series Chart
function pickBarTone(value, layer) {
  if (!Array.isArray(layer.thresholds)) return layer.tone || "accent";
  for (const rule of layer.thresholds) {
    if (rule.above !== undefined && value >= rule.above) return rule.tone || "alert";
    if (rule.below !== undefined && value < rule.below) return rule.tone || "alert";
  }
  return layer.tone || "accent";
}

function renderSeriesChart(widget) {
  const d = widget.data || {};
  const layers = Array.isArray(d.layers) ? d.layers : [];
  const headerStats = Array.isArray(d.header_stats) ? d.header_stats : [];
  const yAxis = d.y_axis || {};
  const yFormat = yAxis.format || null;
  const unit = yAxis.unit || d.unit || null;

  const chartHost = h("div", { class: "dash-chart-host" });
  const legendItems = [];
  for (const layer of layers) {
    if (layer.kind === "stacked_bars") {
      const stacks = Array.isArray(layer.stacks)
        ? layer.stacks
        : [
            { key: "deep", label: "Deep" },
            { key: "rem", label: "REM" },
            { key: "light", label: "Light" },
          ];
      for (const s of stacks) {
        legendItems.push({ label: s.label, color: STACK_COLOR[s.key] || toneColor(s.tone) });
      }
    } else if (layer.label) {
      legendItems.push({
        label: layer.label,
        color: toneColor(layer.tone),
        dashed: layer.kind === "reference_line" || layer.dashed,
      });
    }
  }

  const pointLayers = layers.filter((l) => Array.isArray(l.points) && l.points.length > 0);
  if (!pointLayers.length || widget.status === "empty") {
    chartHost.append(h("p", { class: "dash-empty-text", text: "No data in this range yet." }));
  } else {
    const primaryPoints = pointLayers[0].points;
    const allNums = [];
    for (const layer of layers) {
      if (layer.kind === "reference_line" && Number.isFinite(layer.value)) allNums.push(layer.value);
      if (layer.kind === "static_band") {
        if (Number.isFinite(layer.min)) allNums.push(layer.min);
        if (Number.isFinite(layer.max)) allNums.push(layer.max);
      }
      if (!Array.isArray(layer.points)) continue;
      for (const p of layer.points) {
        if (layer.kind === "stacked_bars" && p.components) {
          const total = Object.values(p.components).reduce((a, b) => a + (Number(b) || 0), 0);
          if (total > 0) allNums.push(total);
        } else if (p.value !== null && p.value !== undefined) {
          allNums.push(p.value);
        }
        if (p.low !== null && p.low !== undefined) allNums.push(p.low);
        if (p.high !== null && p.high !== undefined) allNums.push(p.high);
      }
    }

    const hasBars = layers.some((l) => l.kind === "bars" || l.kind === "stacked_bars");
    if (!allNums.length) {
      chartHost.append(h("p", { class: "dash-empty-text", text: "No data in this range yet." }));
    } else {
    const rawMin = yAxis.min !== undefined ? yAxis.min : hasBars ? 0 : Math.min(...allNums);
    const rawMax = yAxis.max !== undefined ? yAxis.max : Math.max(...allNums);
    const ticks = niceTicks(rawMin, rawMax, 4);
    const minVal = ticks[0];
    const maxVal = ticks.at(-1) > minVal ? ticks.at(-1) : minVal + 1;

    const TOP = 14;
    const PLOT_H = 166;
    const AXIS_B = 24;
    const LEFT = 46;
    const RIGHT = 10;

    responsiveSvg(chartHost, (width) => {
      const plotW = Math.max(80, width - LEFT - RIGHT);
      const root = svg("svg", {
        width,
        height: TOP + PLOT_H + AXIS_B,
        class: "dash-svg",
        role: "img",
        "aria-label": widget.title,
      });
      const yScale = (v) => TOP + PLOT_H - ((v - minVal) / (maxVal - minVal)) * PLOT_H;
      const n = primaryPoints.length;
      const band = plotW / Math.max(1, n);
      const xCenter = (i) => LEFT + band * (i + 0.5);
      const baseY = TOP + PLOT_H;

      // Grid + Y ticks
      for (const t of ticks) {
        const y = Math.round(yScale(t)) + 0.5;
        root.append(svg("line", { class: "dash-grid", x1: LEFT, x2: width - RIGHT, y1: y, y2: y }));
        const label = svg("text", { class: "dash-axis-text", x: LEFT - 7, y: y + 3.5, "text-anchor": "end" });
        label.textContent = formatAxisTick(t, yFormat);
        root.append(label);
      }

      // Layer pass 1: bands
      for (const layer of layers) {
        if (layer.kind === "static_band") {
          const y1 = yScale(layer.max);
          const y2 = yScale(layer.min);
          root.append(
            svg("rect", {
              x: LEFT,
              y: Math.min(y1, y2),
              width: plotW,
              height: Math.max(1, Math.abs(y2 - y1)),
              fill: toneColor(layer.tone),
              "fill-opacity": "0.14",
            }),
          );
        } else if (layer.kind === "band" && Array.isArray(layer.points)) {
          const upper = [];
          const lower = [];
          layer.points.forEach((p, idx) => {
            if (p.low === null || p.low === undefined || p.high === null || p.high === undefined) return;
            const x = xCenter(idx);
            upper.push(`${x.toFixed(1)},${yScale(p.high).toFixed(1)}`);
            lower.push(`${x.toFixed(1)},${yScale(p.low).toFixed(1)}`);
          });
          if (upper.length >= 2) {
            root.append(
              svg("polygon", {
                points: [...upper, ...lower.reverse()].join(" "),
                fill: toneColor(layer.tone),
                "fill-opacity": "0.16",
              }),
            );
          }
        }
      }

      // Layer pass 2: bars, stacked bars, deviation stems
      const barW = Math.max(2, Math.min(20, band * 0.64));
      for (const layer of layers) {
        if (layer.kind === "bars" && Array.isArray(layer.points)) {
          layer.points.forEach((p, idx) => {
            if (p.value === null || p.value === undefined) return;
            const y = Math.min(yScale(p.value), baseY - 1);
            const col = toneColor(pickBarTone(p.value, layer));
            root.append(
              svg("rect", {
                x: (xCenter(idx) - barW / 2).toFixed(1),
                y: y.toFixed(1),
                width: barW.toFixed(1),
                height: Math.max(1, baseY - y).toFixed(1),
                rx: Math.min(3, barW / 2).toFixed(1),
                fill: col,
                "fill-opacity": p.partial ? "0.5" : "0.86",
              }),
            );
          });
        } else if (layer.kind === "stacked_bars" && Array.isArray(layer.points)) {
          const keys = Array.isArray(layer.stacks)
            ? layer.stacks.map((s) => s.key)
            : ["deep", "rem", "light"];
          layer.points.forEach((p, idx) => {
            if (!p.components) return;
            let acc = 0;
            for (const key of keys) {
              const part = Number(p.components[key]) || 0;
              if (part <= 0) continue;
              const yTop = yScale(acc + part);
              const yBot = yScale(acc);
              acc += part;
              root.append(
                svg("rect", {
                  x: (xCenter(idx) - barW / 2).toFixed(1),
                  y: yTop.toFixed(1),
                  width: barW.toFixed(1),
                  height: Math.max(1, yBot - yTop).toFixed(1),
                  fill: STACK_COLOR[key] || toneColor(layer.tone),
                  "fill-opacity": "0.88",
                }),
              );
            }
          });
        } else if (layer.kind === "deviation" && Array.isArray(layer.points)) {
          const base = Number.isFinite(layer.baseline) ? layer.baseline : (minVal + maxVal) / 2;
          const bY = yScale(base);
          const stemW = Math.max(2, Math.min(6, band * 0.42));
          layer.points.forEach((p, idx) => {
            if (p.value === null || p.value === undefined) return;
            const py = yScale(p.value);
            root.append(
              svg("rect", {
                x: (xCenter(idx) - stemW / 2).toFixed(1),
                y: Math.min(py, bY).toFixed(1),
                width: stemW.toFixed(1),
                height: Math.max(1, Math.abs(py - bY)).toFixed(1),
                rx: 1.5,
                fill: toneColor(layer.tone),
                "fill-opacity": "0.32",
              }),
            );
          });
        }
      }

      // Layer pass 3: reference lines, lines, scatter
      for (const layer of layers) {
        if (layer.kind === "reference_line" && Number.isFinite(layer.value)) {
          const y = Math.round(yScale(layer.value)) + 0.5;
          root.append(
            svg("line", {
              x1: LEFT,
              x2: width - RIGHT,
              y1: y,
              y2: y,
              stroke: toneColor(layer.tone),
              "stroke-width": 1.1,
              "stroke-dasharray": "4 4",
              "stroke-opacity": "0.75",
            }),
          );
          if (layer.label) {
            const lbl = svg("text", {
              class: "dash-ref-label",
              x: width - RIGHT - 2,
              y: y - 4,
              "text-anchor": "end",
            });
            lbl.textContent = layer.label;
            root.append(lbl);
          }
        } else if (layer.kind === "line" && Array.isArray(layer.points)) {
          const col = toneColor(layer.tone);
          const valid = [];
          layer.points.forEach((p, idx) => {
            if (p.value === null || p.value === undefined) return;
            valid.push({ idx, x: xCenter(idx), y: yScale(p.value) });
          });
          if (valid.length >= 2) {
            const pathD = valid
              .map((pt, i) => `${i === 0 ? "M" : "L"}${pt.x.toFixed(1)},${pt.y.toFixed(1)}`)
              .join("");
            root.append(
              svg("path", {
                d: pathD,
                fill: "none",
                stroke: col,
                "stroke-width": layer.dashed ? 1.5 : 2.1,
                "stroke-dasharray": layer.dashed ? "4 3" : null,
                "stroke-linecap": "round",
                "stroke-linejoin": "round",
              }),
            );
          }
          const sparse = valid.length <= 14 || valid.length < layer.points.length * 0.45;
          if (sparse && !layer.dashed) {
            for (const pt of valid) {
              root.append(
                svg("circle", {
                  cx: pt.x.toFixed(1),
                  cy: pt.y.toFixed(1),
                  r: 3.3,
                  fill: col,
                }),
              );
            }
          } else if (valid.length > 0 && !layer.dashed) {
            const latest = valid.at(-1);
            root.append(
              svg("circle", {
                cx: latest.x.toFixed(1),
                cy: latest.y.toFixed(1),
                r: 3.4,
                fill: col,
              }),
            );
          }
        } else if (layer.kind === "scatter" && Array.isArray(layer.points)) {
          const col = toneColor(layer.tone);
          layer.points.forEach((p, idx) => {
            if (p.value === null || p.value === undefined) return;
            root.append(
              svg("circle", {
                cx: xCenter(idx).toFixed(1),
                cy: yScale(p.value).toFixed(1),
                r: 2.6,
                fill: col,
                "fill-opacity": "0.85",
              }),
            );
          });
        }
      }

      // X axis labels
      const every = Math.max(1, Math.ceil(n / Math.max(1, Math.floor(plotW / 54))));
      primaryPoints.forEach((p, idx) => {
        if (idx !== n - 1 && (n - 1 - idx) % every !== 0) return;
        const lbl = svg("text", { class: "dash-axis-text", x: xCenter(idx), y: baseY + 16, "text-anchor": "middle" });
        lbl.textContent = p.label || p.x;
        root.append(lbl);
      });

      // Interactive hover targets
      primaryPoints.forEach((p, idx) => {
        const hit = svg("rect", {
          class: "hit",
          fill: "none",
          stroke: "none",
          "pointer-events": "all",
          x: LEFT + band * idx,
          y: TOP,
          width: band,
          height: PLOT_H,
          tabindex: 0,
        });
        const show = () => {
          const rows = [];
          for (const layer of pointLayers) {
            const pt = layer.points[idx];
            if (!pt) continue;
            if (layer.kind === "stacked_bars" && pt.components) {
              rows.push([formatTooltipVal(pt.value, unit, yFormat), "Total", toneColor("accent")]);
              for (const [k, v] of Object.entries(pt.components)) {
                rows.push([formatTooltipVal(v, unit, yFormat), k.toUpperCase(), STACK_COLOR[k] || toneColor("muted")]);
              }
            } else if (pt.value !== null && pt.value !== undefined) {
              rows.push([formatTooltipVal(pt.value, unit, yFormat), layer.label, toneColor(layer.tone)]);
            }
          }
          if (!rows.length) rows.push(["No data"]);
          showTooltip(hit, p.label || p.x, rows);
        };
        hit.addEventListener("pointerenter", show);
        hit.addEventListener("focus", show);
        hit.addEventListener("pointerleave", hideTooltip);
        hit.addEventListener("blur", hideTooltip);
        root.append(hit);
      });

      return root;
    });
    }
  }

  return h(
    "section",
    { class: "dash-card smoked", id: `widget-${widget.id}` },
    cardHeader(widget),
    headerStats.length
      ? h(
          "div",
          { class: "dash-chart-stats" },
          ...headerStats.map((s) =>
            h(
              "div",
              { class: "dash-chart-stat" },
              h("span", { class: "dash-kpi-label", text: s.label || "" }),
              h(
                "div",
                { class: "dash-chart-stat-row" },
                h("strong", { text: s.formatted ?? "—" }),
                s.badge ? h("span", { class: `dash-pill tone-${s.tone || "good"}`, text: s.badge }) : null,
              ),
              s.caption ? h("span", { class: "dash-kpi-cap", text: s.caption }) : null,
            ),
          ),
        )
      : null,
    legendItems.length
      ? h(
          "div",
          { class: "dash-legend" },
          ...legendItems.map((item) => {
            const swatch = h("i", { class: item.dashed ? "dash-swatch dashed" : "dash-swatch" });
            swatch.style.background = item.color;
            return h("span", { class: "dash-legend-item" }, swatch, item.label);
          }),
        )
      : null,
    chartHost,
  );
}

// 5. Horizontal Bar Chart
function renderHorizontalBar(widget) {
  const d = widget.data || {};
  const items = Array.isArray(d.items) ? d.items : [];
  const target = Number.isFinite(d.target) ? d.target : null;
  const maxVal = Math.max(target || 0, ...items.map((i) => Number(i.value) || 0), 1);

  return h(
    "section",
    { class: "dash-card smoked", id: `widget-${widget.id}` },
    cardHeader(widget, d.target_label ? h("span", { class: "dash-pill muted", text: d.target_label }) : null),
    items.length
      ? h(
          "div",
          { class: "dash-hbars" },
          ...items.map((item) => {
            const pct = Math.max(2, Math.min(100, ((Number(item.value) || 0) / maxVal) * 100));
            const fill = h("div", { class: "dash-hbar-fill" });
            fill.style.width = `${pct.toFixed(1)}%`;
            fill.style.background = toneColor(item.tone);
            const track = h("div", { class: "dash-hbar-track" }, fill);
            if (target !== null) {
              const marker = h("span", { class: "dash-hbar-target" });
              marker.style.left = `${Math.min(100, (target / maxVal) * 100).toFixed(1)}%`;
              track.append(marker);
            }
            return h(
              "div",
              { class: "dash-hbar-row" },
              h("span", { class: "dash-hbar-label", text: item.label || "" }),
              track,
              h("span", { class: "dash-hbar-val", text: item.formatted ?? String(item.value ?? "—") }),
            );
          }),
        )
      : h("p", { class: "dash-empty-text", text: "No category data yet." }),
  );
}

// 6. Sparkline Grid (Small Multiples)
function renderSparklineGrid(widget) {
  const items = Array.isArray(widget.data?.items) ? widget.data.items : [];
  return h(
    "section",
    { class: "dash-card smoked", id: `widget-${widget.id}` },
    cardHeader(widget),
    items.length
      ? h(
          "div",
          { class: "dash-spark-grid" },
          ...items.map((item) => {
            const host = h("div", { class: "dash-spark-host" });
            const pts = Array.isArray(item.points) ? item.points.filter((p) => p.value !== null && p.value !== undefined) : [];
            if (pts.length >= 1) {
              const vals = pts.map((p) => p.value);
              const lo = Math.min(...vals);
              const hi = Math.max(...vals) > lo ? Math.max(...vals) : lo + 1;
              responsiveSvg(host, (width) => {
                const H = 68;
                const padX = 8;
                const padY = 10;
                const root = svg("svg", { width, height: H, class: "dash-svg" });
                const col = toneColor(item.tone === "alert" ? "coral" : item.tone || "accent");
                if (pts.length === 1) {
                  const midY = H / 2;
                  root.append(svg("line", { x1: padX, x2: width - padX, y1: midY, y2: midY, stroke: col, "stroke-width": 1.2, "stroke-dasharray": "3 3", "stroke-opacity": "0.45" }));
                  root.append(svg("circle", { cx: (width / 2).toFixed(1), cy: midY.toFixed(1), r: 3.6, fill: col }));
                  return root;
                }
                const xAt = (i) => padX + (i / (pts.length - 1)) * (width - padX * 2);
                const yAt = (v) => padY + (1 - (v - lo) / (hi - lo)) * (H - padY * 2);
                const dPath = pts
                  .map((p, i) => `${i === 0 ? "M" : "L"}${xAt(i).toFixed(1)},${yAt(p.value).toFixed(1)}`)
                  .join("");
                root.append(
                  svg("path", { d: dPath, fill: "none", stroke: col, "stroke-width": 1.8, "stroke-linecap": "round" }),
                );
                const last = pts.at(-1);
                root.append(svg("circle", { cx: xAt(pts.length - 1).toFixed(1), cy: yAt(last.value).toFixed(1), r: 3, fill: col }));
                return root;
              });
            }
            return h(
              "div",
              { class: "dash-spark-item" },
              h("div", { class: "dash-spark-title", text: item.title || "" }),
              item.delta_text
                ? h("div", { class: `dash-delta tone-${item.tone || "muted"}`, text: item.delta_text })
                : null,
              host,
              h(
                "div",
                { class: "dash-spark-foot" },
                h("span", { text: item.min !== undefined ? `${item.min}${item.unit ? ` ${item.unit}` : ""}` : "" }),
                h("span", { text: item.max !== undefined ? `${item.max}${item.unit ? ` ${item.unit}` : ""}` : "" }),
              ),
            );
          }),
        )
      : h("p", { class: "dash-empty-text", text: "No trend series yet." }),
  );
}

// 7. Status Strip (Daily Readiness / Habits)
function renderStatusStrip(widget) {
  const d = widget.data || {};
  const summary = Array.isArray(d.summary) ? d.summary : [];
  const legend = Array.isArray(d.legend) ? d.legend : [];
  const days = Array.isArray(d.days) ? d.days : [];

  return h(
    "section",
    { class: "dash-card smoked", id: `widget-${widget.id}` },
    cardHeader(widget),
    summary.length
      ? h(
          "div",
          { class: "dash-strip-summary" },
          ...summary.map((s) =>
            h(
              "div",
              { class: "dash-kpi-cell" },
              h("span", { class: "dash-kpi-label", text: s.label || "" }),
              h("div", { class: "dash-kpi-value", text: String(s.value ?? "—") }),
              s.caption ? h("span", { class: "dash-kpi-cap", text: s.caption }) : null,
            ),
          ),
        )
      : null,
    legend.length
      ? h(
          "div",
          { class: "dash-legend" },
          ...legend.map((item) => {
            const sw = h("i", { class: item.marker ? "dash-swatch dot" : "dash-swatch" });
            sw.style.background = toneColor(item.tone);
            return h("span", { class: "dash-legend-item" }, sw, item.label);
          }),
        )
      : null,
    days.length
      ? h(
          "div",
          { class: "dash-strip-cells" },
          ...days.map((day) => {
            const tile = h(
              "div",
              {
                class: `dash-day-tile tone-${day.tone || "muted"}${day.marker ? " marked" : ""}`,
                title: `${day.label || day.date}: ${day.tooltip || ""}`,
                tabindex: 0,
              },
              day.marker ? h("span", { class: "dash-day-dot" }) : null,
            );
            const show = () => showTooltip(tile, day.label || day.date, [[day.tooltip || day.tone || ""]]);
            tile.addEventListener("pointerenter", show);
            tile.addEventListener("focus", show);
            tile.addEventListener("pointerleave", hideTooltip);
            tile.addEventListener("blur", hideTooltip);
            return tile;
          }),
        )
      : h("p", { class: "dash-empty-text", text: "No daily status records yet." }),
  );
}

// 8. Comparison Bar (Dumbbell Lever)
function renderComparisonBar(widget) {
  const d = widget.data || {};
  const min = Number.isFinite(d.min) ? d.min : 0;
  const max = Number.isFinite(d.max) && d.max > min ? d.max : 100;
  const a = d.a || {};
  const b = d.b || {};
  const posA = Math.max(0, Math.min(100, (((Number(a.value) || 0) - min) / (max - min)) * 100));
  const posB = Math.max(0, Math.min(100, (((Number(b.value) || 0) - min) / (max - min)) * 100));

  const connector = h("div", { class: "dash-cmp-line" });
  connector.style.left = `${Math.min(posA, posB).toFixed(1)}%`;
  connector.style.width = `${Math.abs(posA - posB).toFixed(1)}%`;
  const dotA = h("span", { class: "dash-cmp-dot" });
  dotA.style.left = `${posA.toFixed(1)}%`;
  dotA.style.background = toneColor(a.tone || "blue");
  const dotB = h("span", { class: "dash-cmp-dot" });
  dotB.style.left = `${posB.toFixed(1)}%`;
  dotB.style.background = toneColor(b.tone || "coral");

  const swA = h("i", { class: "dash-swatch dot" });
  swA.style.background = toneColor(a.tone || "blue");
  const swB = h("i", { class: "dash-swatch dot" });
  swB.style.background = toneColor(b.tone || "coral");

  return h(
    "section",
    { class: "dash-card smoked", id: `widget-${widget.id}` },
    cardHeader(widget),
    d.headline ? h("p", { class: "dash-cmp-headline", text: d.headline }) : null,
    h(
      "div",
      { class: "dash-legend" },
      h("span", { class: "dash-legend-item" }, swA, `${a.label || ""}: ${a.formatted ?? a.value ?? ""}`),
      h("span", { class: "dash-legend-item" }, swB, `${b.label || ""}: ${b.formatted ?? b.value ?? ""}`),
    ),
    h("div", { class: "dash-cmp-track" }, connector, dotA, dotB),
    h(
      "div",
      { class: "dash-cmp-axis" },
      h("span", { text: `${min}${d.unit || ""}` }),
      h("span", { text: `${Math.round((min + max) / 2)}${d.unit || ""}` }),
      h("span", { text: `${max}${d.unit || ""}` }),
    ),
    d.footnote ? h("p", { class: "dash-brief-foot", text: d.footnote }) : null,
  );
}

// 9. Rich Table
function renderTable(widget) {
  const d = widget.data || {};
  const summary = Array.isArray(d.summary) ? d.summary : [];
  const columns = Array.isArray(d.columns) ? d.columns : [];
  const rows = Array.isArray(d.rows) ? d.rows : [];

  return h(
    "section",
    { class: "dash-card smoked", id: `widget-${widget.id}` },
    cardHeader(widget),
    summary.length
      ? h(
          "div",
          { class: "dash-kpi-grid compact" },
          ...summary.map((s) =>
            h(
              "div",
              { class: "dash-kpi-cell" },
              h("span", { class: "dash-kpi-label", text: s.label || "" }),
              h("div", { class: "dash-kpi-value", text: String(s.formatted ?? s.value ?? "—") }),
              s.caption ? h("span", { class: "dash-kpi-cap", text: s.caption }) : null,
            ),
          ),
        )
      : null,
    rows.length && columns.length
      ? h(
          "div",
          { class: "dash-table-wrap" },
          h(
            "table",
            { class: "dash-table" },
            h(
              "thead",
              {},
              h(
                "tr",
                {},
                ...columns.map((c) =>
                  h("th", { class: c.align === "right" ? "num" : "", text: c.label || c.key }),
                ),
              ),
            ),
            h(
              "tbody",
              {},
              ...rows.map((row) =>
                h(
                  "tr",
                  {},
                  ...(Array.isArray(row.cells) ? row.cells : []).map((cell, i) => {
                    const col = columns[i] || {};
                    const cls = [
                      col.align === "right" ? "num" : "",
                      cell.tone ? `tone-${cell.tone}` : "",
                    ]
                      .filter(Boolean)
                      .join(" ");
                    return h(
                      "td",
                      { class: cls },
                      h("span", { text: cell.text ?? "—" }),
                      cell.subtext ? h("small", { class: "dash-td-sub", text: cell.subtext }) : null,
                    );
                  }),
                ),
              ),
            ),
          ),
        )
      : h("p", { class: "dash-empty-text", text: "No rows available yet." }),
  );
}

// 10. Countdown
function renderCountdown(widget) {
  const d = widget.data || {};
  const days = Number.isFinite(d.days_remaining) ? d.days_remaining : null;
  const big =
    days === null ? "—" : days > 0 ? `${days} days` : days === 0 ? "Today" : `${Math.abs(days)}d ago`;
  return h(
    "section",
    { class: "dash-card smoked dash-countdown", id: `widget-${widget.id}` },
    cardHeader(widget, d.date ? h("span", { class: "dash-pill muted", text: d.date }) : null),
    h("div", { class: "dash-countdown-num", text: big }),
    d.caption ? h("p", { class: "dash-card-sub", text: d.caption }) : null,
  );
}

function renderWidget(widget, rootEl) {
  const spanClass = widget.span === "full" ? "span-full" : widget.span === "third" ? "span-third" : "span-half";
  let card;
  switch (widget.kind) {
    case "brief":
      card = renderBrief(widget, rootEl);
      break;
    case "kpi_grid":
      card = renderKpiGrid(widget);
      break;
    case "progress":
      card = renderProgress(widget);
      break;
    case "series_chart":
      card = renderSeriesChart(widget);
      break;
    case "horizontal_bar":
      card = renderHorizontalBar(widget);
      break;
    case "sparkline_grid":
      card = renderSparklineGrid(widget);
      break;
    case "status_strip":
      card = renderStatusStrip(widget);
      break;
    case "comparison_bar":
      card = renderComparisonBar(widget);
      break;
    case "table":
      card = renderTable(widget);
      break;
    case "countdown":
      card = renderCountdown(widget);
      break;
    default:
      card = h(
        "section",
        { class: "dash-card smoked", id: `widget-${widget.id}` },
        cardHeader(widget),
        h("p", { class: "dash-card-sub", text: widget.fallback_summary || "Unsupported widget kind." }),
      );
  }
  card.classList.add(spanClass);
  return card;
}

/**
 * Render the Dashboards view: switcher pills, freshness stamp and responsive widget grid.
 */
export async function buildDashboardsPage({ tool, activeId, navigate }) {
  const listing = await tool("list_dashboards", {});
  const boards = Array.isArray(listing.dashboards) ? listing.dashboards : [];

  const root = h("div", { class: "page dash-page" });

  if (!boards.length) {
    root.append(
      h(
        "header",
        { class: "hero" },
        h("h1", { text: "Dashboards" }),
        h("p", { text: "Custom views built with your AI assistant over MCP." }),
      ),
      h(
        "section",
        { class: "dash-card smoked dash-empty-state span-full" },
        h("div", { class: "dash-empty-icon" }, icon("wave")),
        h("h2", { text: "No custom dashboards yet" }),
        h("p", {
          text: "Ask Claude Code, Codex, or any connected MCP app to build a dashboard for your goals—sleep & recovery, strength progression, marathon training, or habit tracking. Dashboards appear here and in the Relay iPhone app automatically.",
        }),
        h(
          "div",
          { class: "dash-empty-actions" },
          h("a", { class: "glass-button primary", href: "#/hub/agents" }, icon("terminal"), "Connect an AI app"),
        ),
      ),
    );
    return root;
  }

  const chosen = boards.find((b) => b.id === activeId) || boards[0];
  if (!activeId || activeId !== chosen.id) {
    // Keep URL bookmarkable without re-triggering hash render loop.
    history.replaceState(null, "", `#/dashboards/${encodeURIComponent(chosen.id)}`);
  }

  const snapshot = await tool("evaluate_dashboard", { id: chosen.id });
  const widgets = Array.isArray(snapshot.widgets) ? snapshot.widgets : [];

  const switcher = h(
    "nav",
    { class: "dash-switcher", "aria-label": "Custom dashboards" },
    ...boards.map((board) =>
      h(
        "button",
        {
          class: `dash-tab${board.id === chosen.id ? " active" : ""}`,
          type: "button",
          onClick: () => navigate(`#/dashboards/${encodeURIComponent(board.id)}`),
        },
        icon(dashboardIconName(board.icon)),
        h("span", { text: board.title }),
      ),
    ),
  );

  const freshnessBits = [];
  if (snapshot.synced_at) freshnessBits.push(`Health synced ${ago(snapshot.synced_at)}`);
  if (snapshot.updated_by) freshnessBits.push(`Updated by ${snapshot.updated_by}`);
  freshnessBits.push(`Rev ${snapshot.revision}`);

  const grid = h("div", { class: "dash-grid" });
  for (const widget of widgets) {
    grid.append(renderWidget(widget, root));
  }

  const scrollBody = h(
    "div",
    { class: "dash-scroll" },
    h(
      "header",
      { class: "dash-header" },
      h(
        "div",
        { class: "dash-header-left" },
        h("h1", { text: snapshot.title || chosen.title }),
        snapshot.subtitle ? h("p", { class: "dash-subtitle", text: snapshot.subtitle }) : null,
      ),
      h("span", { class: "dash-freshness", text: freshnessBits.join(" · ") }),
    ),
    switcher,
    grid,
  );

  root.append(scrollBody);
  return root;
}
