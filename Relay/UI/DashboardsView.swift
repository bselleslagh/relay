import SwiftUI
import Charts

/// Native SwiftUI + Swift Charts renderer for agent-created Relay Hub dashboards.
struct DashboardsView: View {
    @Environment(AppModel.self) private var model

    private var activeSummary: DashboardSummary? {
        if let id = model.selectedDashboardID, let found = model.dashboards.first(where: { $0.id == id }) {
            return found
        }
        return model.dashboards.first
    }

    private var activeSnapshot: DashboardSnapshot? {
        guard let id = activeSummary?.id else { return nil }
        return model.dashboardSnapshots[id]
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if model.dashboards.isEmpty {
                    emptyState
                } else {
                    if model.dashboards.count > 1 {
                        dashboardSwitcher
                    }
                    if let snapshot = activeSnapshot {
                        freshnessHeader(snapshot)
                        ForEach(snapshot.widgets) { widget in
                            DashboardWidgetCard(widget: widget)
                        }
                    } else if model.dashboardsLoading {
                        ProgressView("Loading dashboard…")
                            .tint(RelayTheme.mint)
                            .frame(maxWidth: .infinity, minHeight: 160)
                    } else {
                        Text("Pull down to refresh this dashboard from your Relay Hub.")
                            .font(.subheadline)
                            .foregroundStyle(RelayTheme.muted)
                            .padding(20)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .smoked()
                    }
                }
                if let err = model.dashboardsError {
                    Text(verbatim: err)
                        .font(.caption)
                        .foregroundStyle(Color.orange)
                        .padding(.horizontal, 4)
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .padding(.bottom, 28)
        }
        .relayScreen()
        .navigationTitle(activeSnapshot?.title ?? activeSummary?.title ?? "Dashboards")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    Task { await model.refreshDashboards(force: true) }
                } label: {
                    if model.dashboardsLoading {
                        ProgressView().tint(RelayTheme.mint)
                    } else {
                        Image(systemName: "arrow.clockwise")
                    }
                }
                .accessibilityLabel("Refresh dashboards")
            }
        }
        .refreshable {
            await model.refreshDashboards(force: true)
        }
        .task {
            if model.dashboards.isEmpty || activeSnapshot == nil {
                await model.refreshDashboards(force: false)
            }
        }
    }

    private var dashboardSwitcher: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(model.dashboards) { board in
                    let selected = board.id == activeSummary?.id
                    Button {
                        model.selectDashboard(board.id)
                    } label: {
                        HStack(spacing: 6) {
                            Image(systemName: sfSymbol(for: board.icon))
                                .font(.caption)
                            Text(verbatim: board.title)
                                .font(.subheadline.weight(.medium))
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(
                            Capsule()
                                .fill(selected ? RelayTheme.mint.opacity(0.2) : Color.white.opacity(0.08))
                                .overlay(
                                    Capsule().stroke(
                                        selected ? RelayTheme.mint.opacity(0.6) : Color.white.opacity(0.14),
                                        lineWidth: 0.8
                                    )
                                )
                        )
                        .foregroundStyle(selected ? RelayTheme.mint : RelayTheme.muted)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.vertical, 2)
        }
    }

    private func freshnessHeader(_ snapshot: DashboardSnapshot) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            if let subtitle = snapshot.subtitle, !subtitle.isEmpty {
                Text(verbatim: subtitle)
                    .font(.subheadline)
                    .foregroundStyle(RelayTheme.muted)
            }
            HStack(spacing: 6) {
                Image(systemName: "clock")
                    .font(.caption2)
                Text(verbatim: freshnessStamp(snapshot))
                    .font(.caption)
            }
            .foregroundStyle(RelayTheme.muted.opacity(0.85))
        }
        .padding(.horizontal, 4)
    }

    private func freshnessStamp(_ snapshot: DashboardSnapshot) -> String {
        var parts: [String] = []
        if let synced = snapshot.syncedAt {
            parts.append("Synced \(relativeDate(synced))")
        }
        parts.append("As of \(relativeDate(snapshot.evaluatedAt))")
        if let by = snapshot.updatedBy, !by.isEmpty {
            parts.append("by \(by)")
        }
        return parts.joined(separator: " · ")
    }

    private func relativeDate(_ iso: String) -> String {
        let parser = ISO8601DateFormatter()
        parser.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let date = parser.date(from: iso) ?? ISO8601DateFormatter().date(from: iso)
        guard let date else { return iso }
        let fmt = RelativeDateTimeFormatter()
        fmt.unitsStyle = .abbreviated
        return fmt.localizedString(for: date, relativeTo: Date())
    }

    private var emptyState: some View {
        VStack(alignment: .leading, spacing: 12) {
            Image(systemName: "square.grid.2x2")
                .font(.system(size: 28, weight: .light))
                .foregroundStyle(RelayTheme.mint)
            Text("No custom dashboards yet")
                .font(.headline)
            Text("Use Claude Code, Codex, or any MCP assistant connected to your Relay Hub to build custom dashboards for sleep, strength training, marathon prep, or habits. They appear here automatically.")
                .font(.subheadline)
                .foregroundStyle(RelayTheme.muted)
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .smoked()
    }
}

private func sfSymbol(for name: String) -> String {
    switch name {
    case "moon": return "moon.stars"
    case "run": return "figure.run"
    case "dumbbell": return "dumbbell"
    case "bike": return "bicycle"
    case "heart": return "heart"
    case "flame": return "flame"
    case "fork": return "fork.knife"
    case "grid": return "square.grid.2x2"
    default: return name.contains(".") ? name : "waveform.path.ecg"
    }
}

private func toneColor(_ tone: String?) -> Color {
    switch tone {
    case "good": return Color(red: 0.36, green: 0.88, blue: 0.62)
    case "warn", "watch": return Color(red: 1.0, green: 0.70, blue: 0.25)
    case "alert": return Color(red: 1.0, green: 0.45, blue: 0.45)
    case "blue": return Color(red: 0.39, green: 0.70, blue: 1.0)
    case "purple": return Color(red: 0.70, green: 0.57, blue: 0.94)
    case "coral": return Color(red: 1.0, green: 0.55, blue: 0.41)
    case "muted": return RelayTheme.muted
    default: return RelayTheme.mint
    }
}

private func stackColor(_ key: String) -> Color {
    switch key {
    case "deep": return Color(red: 0.37, green: 0.62, blue: 1.0)
    case "rem": return Color(red: 1.0, green: 0.60, blue: 0.40)
    default: return RelayTheme.mint
    }
}

private struct DashboardWidgetCard: View {
    let widget: DashboardWidget

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if widget.kind != "brief" {
                header
            }
            switch widget.payload {
            case .brief(let data):
                BriefWidgetBody(title: widget.title, data: data)
            case .kpiGrid(let data):
                KPIGridWidgetBody(data: data)
            case .progress(let data):
                ProgressWidgetBody(data: data)
            case .seriesChart(let data):
                SeriesChartWidgetBody(data: data)
            case .horizontalBar(let data):
                HorizontalBarWidgetBody(data: data)
            case .sparklineGrid(let data):
                SparklineGridWidgetBody(data: data)
            case .statusStrip(let data):
                StatusStripWidgetBody(data: data)
            case .comparisonBar(let data):
                ComparisonBarWidgetBody(data: data)
            case .table(let data):
                TableWidgetBody(data: data)
            case .countdown(let data):
                CountdownWidgetBody(data: data)
            case .unknown:
                Text(verbatim: widget.fallbackSummary.isEmpty ? "Update Relay to view this widget." : widget.fallbackSummary)
                    .font(.subheadline)
                    .foregroundStyle(RelayTheme.muted)
            }
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .smoked()
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: widget.title)
                    .font(.headline)
                if let sub = widget.subtitle, !sub.isEmpty {
                    Text(verbatim: sub)
                        .font(.caption)
                        .foregroundStyle(RelayTheme.muted)
                }
            }
            Spacer(minLength: 4)
            if let coverage = widget.coverage, !coverage.isEmpty {
                Text(verbatim: coverage)
                    .font(.caption2)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(Capsule().fill(Color.white.opacity(0.09)))
                    .foregroundStyle(RelayTheme.muted)
            }
        }
    }
}

private struct BriefWidgetBody: View {
    let title: String
    let data: BriefData

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Label {
                    Text(verbatim: title)
                        .font(.caption.weight(.semibold))
                } icon: {
                    Image(systemName: "sparkles")
                }
                .foregroundStyle(RelayTheme.mint)
                Spacer()
                if let status = data.status {
                    Text(verbatim: status.capitalized)
                        .font(.caption2.weight(.semibold))
                        .padding(.horizontal, 9)
                        .padding(.vertical, 3)
                        .background(Capsule().fill(toneColor(status).opacity(0.18)))
                        .foregroundStyle(toneColor(status))
                }
            }
            if let headline = data.headline, !headline.isEmpty {
                Text(verbatim: headline)
                    .font(.body.weight(.medium))
            }
            if let bullets = data.bullets, !bullets.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    ForEach(Array(bullets.enumerated()), id: \.offset) { _, line in
                        HStack(alignment: .top, spacing: 6) {
                            Text("•").foregroundStyle(RelayTheme.mint)
                            Text(verbatim: line).font(.subheadline).foregroundStyle(.white.opacity(0.88))
                        }
                    }
                }
            }
            if let nextStep = data.nextStep, !nextStep.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Next step")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(RelayTheme.mint)
                    Text(verbatim: nextStep)
                        .font(.subheadline)
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .fill(RelayTheme.mint.opacity(0.12))
                        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(RelayTheme.mint.opacity(0.28), lineWidth: 0.8))
                )
            }
            if let actor = data.actor, !actor.isEmpty {
                Text(verbatim: "Analysis by \(actor)")
                    .font(.caption2)
                    .foregroundStyle(RelayTheme.muted.opacity(0.8))
            }
        }
    }
}

private struct KPIGridWidgetBody: View {
    let data: KPIGridData
    private let columns = [GridItem(.adaptive(minimum: 120), spacing: 12)]

    var body: some View {
        LazyVGrid(columns: columns, alignment: .leading, spacing: 12) {
            ForEach(Array(data.items.enumerated()), id: \.offset) { _, item in
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: item.label)
                        .font(.caption)
                        .foregroundStyle(RelayTheme.muted)
                    Text(verbatim: item.formatted)
                        .font(.title2.weight(.light))
                        .monospacedDigit()
                        .minimumScaleFactor(0.75)
                        .lineLimit(1)
                    if let delta = item.delta, !delta.isEmpty {
                        Text(verbatim: delta)
                            .font(.caption2.weight(.medium))
                            .foregroundStyle(toneColor(item.tone))
                    }
                    if let cap = item.caption, !cap.isEmpty {
                        Text(verbatim: cap)
                            .font(.caption2)
                            .foregroundStyle(RelayTheme.muted.opacity(0.85))
                    }
                }
            }
        }
    }
}

private struct ProgressWidgetBody: View {
    let data: ProgressData

    var body: some View {
        let ratio = min(max(data.ratio ?? 0, 0), 1)
        let color = toneColor(data.tone)
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline) {
                Text(verbatim: data.formattedValue ?? "—")
                    .font(.system(size: 30, weight: .light))
                    .monospacedDigit()
                if let target = data.formattedTarget {
                    Text(verbatim: "/ \(target)")
                        .font(.subheadline)
                        .foregroundStyle(RelayTheme.muted)
                }
                Spacer()
                if let badge = data.badge, !badge.isEmpty {
                    Text(verbatim: badge)
                        .font(.caption2.weight(.semibold))
                        .padding(.horizontal, 9)
                        .padding(.vertical, 4)
                        .background(Capsule().fill(color.opacity(0.18)))
                        .foregroundStyle(color)
                }
            }
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule().fill(Color.white.opacity(0.12))
                    Capsule().fill(color).frame(width: geo.size.width * ratio)
                }
            }
            .frame(height: 8)
            if let caption = data.caption, !caption.isEmpty {
                Text(verbatim: caption)
                    .font(.caption)
                    .foregroundStyle(RelayTheme.muted)
            }
        }
    }
}

private struct SeriesChartWidgetBody: View {
    let data: SeriesChartData

    private func thresholdColor(value: Double, layer: ChartLayer) -> Color {
        if let rules = layer.thresholds {
            for rule in rules {
                if let above = rule.above, value >= above { return toneColor(rule.tone ?? "alert") }
                if let below = rule.below, value < below { return toneColor(rule.tone ?? "alert") }
            }
        }
        return toneColor(layer.tone)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let stats = data.headerStats, !stats.isEmpty {
                HStack(spacing: 18) {
                    ForEach(Array(stats.enumerated()), id: \.offset) { _, stat in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: stat.label).font(.caption2).foregroundStyle(RelayTheme.muted)
                            HStack(spacing: 6) {
                                Text(verbatim: stat.formatted).font(.title3.weight(.light)).monospacedDigit()
                                if let badge = stat.badge, !badge.isEmpty {
                                    Text(verbatim: badge)
                                        .font(.caption2.weight(.semibold))
                                        .padding(.horizontal, 7).padding(.vertical, 2)
                                        .background(Capsule().fill(toneColor(stat.tone).opacity(0.18)))
                                        .foregroundStyle(toneColor(stat.tone))
                                }
                            }
                        }
                    }
                }
            }

            if data.layers.isEmpty {
                Text("No data in this range.")
                    .font(.caption)
                    .foregroundStyle(RelayTheme.muted)
            } else {
                chartView
            }
        }
    }

    private var chartView: some View {
        Chart {
            ForEach(Array(data.layers.enumerated()), id: \.offset) { layerIdx, layer in
                layerContent(layer, layerIdx: layerIdx)
            }
        }
        .chartXAxis(.hidden)
        .chartYAxis {
            AxisMarks(position: .leading) {
                AxisGridLine().foregroundStyle(Color.white.opacity(0.1))
                AxisValueLabel().foregroundStyle(RelayTheme.muted)
            }
        }
        .frame(height: 185)
    }

    @ChartContentBuilder
    private func layerContent(_ layer: ChartLayer, layerIdx: Int) -> some ChartContent {
        if layer.kind == "static_band", let lo = layer.min, let hi = layer.max {
            RectangleMark(yStart: .value("Low", lo), yEnd: .value("High", hi))
                .foregroundStyle(toneColor(layer.tone).opacity(0.14))
        } else if layer.kind == "reference_line", let ref = layer.value {
            RuleMark(y: .value(layer.label ?? "Target", ref))
                .lineStyle(StrokeStyle(lineWidth: 1, dash: [4, 4]))
                .foregroundStyle(toneColor(layer.tone).opacity(0.75))
        } else if layer.kind == "band" {
            bandLayer(layer)
        } else if layer.kind == "stacked_bars" {
            stackedBarsLayer(layer)
        } else if layer.kind == "bars" {
            barsLayer(layer)
        } else if layer.kind == "deviation" {
            deviationLayer(layer)
        } else if layer.kind == "scatter" {
            scatterLayer(layer)
        } else if layer.kind == "line" {
            lineLayer(layer, layerIdx: layerIdx)
        }
    }

    @ChartContentBuilder
    private func bandLayer(_ layer: ChartLayer) -> some ChartContent {
        let points = layer.points ?? []
        let fill = toneColor(layer.tone).opacity(0.18)
        ForEach(Array(points.enumerated()), id: \.offset) { idx, pt in
            if let lo = pt.low, let hi = pt.high {
                AreaMark(x: .value("Index", idx), yStart: .value("Low", lo), yEnd: .value("High", hi))
                    .foregroundStyle(fill)
            }
        }
    }

    @ChartContentBuilder
    private func stackedBarsLayer(_ layer: ChartLayer) -> some ChartContent {
        let points = layer.points ?? []
        let keys = layer.stacks?.map(\.key) ?? ["deep", "rem", "light"]
        ForEach(Array(points.enumerated()), id: \.offset) { idx, pt in
            if let comp = pt.components {
                ForEach(keys, id: \.self) { key in
                    if let val = comp[key], val > 0 {
                        BarMark(x: .value("Index", idx), y: .value("Value", val))
                            .foregroundStyle(stackColor(key))
                    }
                }
            }
        }
    }

    @ChartContentBuilder
    private func barsLayer(_ layer: ChartLayer) -> some ChartContent {
        let points = layer.points ?? []
        ForEach(Array(points.enumerated()), id: \.offset) { idx, pt in
            if let val = pt.value {
                let color = thresholdColor(value: val, layer: layer).opacity(pt.partial == true ? 0.5 : 0.88)
                BarMark(x: .value("Index", idx), y: .value("Value", val))
                    .foregroundStyle(color)
                    .cornerRadius(3)
            }
        }
    }

    @ChartContentBuilder
    private func deviationLayer(_ layer: ChartLayer) -> some ChartContent {
        let points = layer.points ?? []
        let base = layer.baseline ?? 0
        let fill = toneColor(layer.tone).opacity(0.35)
        ForEach(Array(points.enumerated()), id: \.offset) { idx, pt in
            if let val = pt.value {
                BarMark(x: .value("Index", idx), yStart: .value("Base", base), yEnd: .value("Value", val))
                    .foregroundStyle(fill)
            }
        }
    }

    @ChartContentBuilder
    private func scatterLayer(_ layer: ChartLayer) -> some ChartContent {
        let points = layer.points ?? []
        let fill = toneColor(layer.tone)
        ForEach(Array(points.enumerated()), id: \.offset) { idx, pt in
            if let val = pt.value {
                PointMark(x: .value("Index", idx), y: .value("Value", val))
                    .foregroundStyle(fill)
                    .symbolSize(24)
            }
        }
    }

    @ChartContentBuilder
    private func lineLayer(_ layer: ChartLayer, layerIdx: Int) -> some ChartContent {
        let points = layer.points ?? []
        let stroke = toneColor(layer.tone)
        let style = StrokeStyle(lineWidth: layer.dashed == true ? 1.5 : 2, dash: layer.dashed == true ? [4, 3] : [])
        ForEach(Array(points.enumerated()), id: \.offset) { idx, pt in
            if let val = pt.value {
                LineMark(
                    x: .value("Index", idx),
                    y: .value("Value", val),
                    series: .value("Layer", layerIdx)
                )
                .foregroundStyle(stroke)
                .lineStyle(style)
            }
        }
    }
}

private struct HorizontalBarWidgetBody: View {
    let data: HorizontalBarData

    var body: some View {
        let maxVal = max(data.target ?? 0, data.items.map(\.value).max() ?? 1, 1)
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(data.items.enumerated()), id: \.offset) { _, item in
                HStack(spacing: 10) {
                    Text(verbatim: item.label)
                        .font(.caption)
                        .frame(width: 88, alignment: .trailing)
                        .lineLimit(1)
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Capsule().fill(Color.white.opacity(0.08))
                            Capsule()
                                .fill(toneColor(item.tone))
                                .frame(width: max(4, geo.size.width * min(item.value / maxVal, 1)))
                            if let target = data.target, target > 0 {
                                Rectangle()
                                    .fill(Color.white.opacity(0.55))
                                    .frame(width: 1.5)
                                    .offset(x: geo.size.width * min(target / maxVal, 1))
                            }
                        }
                    }
                    .frame(height: 10)
                    Text(verbatim: item.formatted ?? String(format: "%.1f", item.value))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(RelayTheme.muted)
                        .frame(width: 48, alignment: .trailing)
                }
            }
        }
    }
}

private struct SparklineGridWidgetBody: View {
    let data: SparklineGridData
    private let columns = [GridItem(.adaptive(minimum: 150), spacing: 10)]

    var body: some View {
        LazyVGrid(columns: columns, spacing: 10) {
            ForEach(Array(data.items.enumerated()), id: \.offset) { _, item in
                VStack(alignment: .leading, spacing: 6) {
                    Text(verbatim: item.title)
                        .font(.caption.weight(.semibold))
                        .lineLimit(1)
                    if let delta = item.deltaText {
                        Text(verbatim: delta)
                            .font(.caption2)
                            .foregroundStyle(toneColor(item.tone))
                    }
                    Chart {
                        ForEach(Array(item.points.enumerated()), id: \.offset) { idx, pt in
                            if let val = pt.value {
                                LineMark(x: .value("i", idx), y: .value("v", val))
                                    .foregroundStyle(toneColor(item.tone == "alert" ? "coral" : item.tone))
                            }
                        }
                    }
                    .chartXAxis(.hidden)
                    .chartYAxis(.hidden)
                    .frame(height: 54)
                }
                .padding(12)
                .background(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .fill(Color.white.opacity(0.05))
                        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(Color.white.opacity(0.09), lineWidth: 0.7))
                )
            }
        }
    }
}

private struct StatusStripWidgetBody: View {
    let data: StatusStripData

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let summary = data.summary, !summary.isEmpty {
                HStack(spacing: 16) {
                    ForEach(Array(summary.enumerated()), id: \.offset) { _, item in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: item.label).font(.caption2).foregroundStyle(RelayTheme.muted)
                            Text(verbatim: item.value).font(.title3.weight(.light)).monospacedDigit()
                            if let cap = item.caption {
                                Text(verbatim: cap).font(.caption2).foregroundStyle(RelayTheme.muted.opacity(0.8))
                            }
                        }
                    }
                }
            }
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 4), count: 14), spacing: 4) {
                ForEach(Array(data.days.enumerated()), id: \.offset) { _, day in
                    ZStack {
                        RoundedRectangle(cornerRadius: 4, style: .continuous)
                            .fill(toneColor(day.tone).opacity(0.82))
                            .aspectRatio(1, contentMode: .fit)
                        if day.marker == true {
                            Circle()
                                .fill(RelayTheme.ink)
                                .frame(width: 5, height: 5)
                        }
                    }
                    .overlay(
                        RoundedRectangle(cornerRadius: 4, style: .continuous)
                            .stroke(day.marker == true ? Color.white : Color.clear, lineWidth: 1.2)
                    )
                    .accessibilityLabel("\(day.label ?? day.date): \(day.tooltip ?? "")")
                }
            }
        }
    }
}

private struct ComparisonBarWidgetBody: View {
    let data: ComparisonBarData

    var body: some View {
        let lo = data.min ?? 0
        let hi = max((data.max ?? 100), lo + 1)
        let posA = min(max((data.a.value - lo) / (hi - lo), 0), 1)
        let posB = min(max((data.b.value - lo) / (hi - lo), 0), 1)
        VStack(alignment: .leading, spacing: 10) {
            if let headline = data.headline, !headline.isEmpty {
                Text(verbatim: headline).font(.subheadline.weight(.medium))
            }
            HStack(spacing: 14) {
                Label { Text(verbatim: "\(data.a.label): \(data.a.formatted ?? "")").font(.caption) } icon: {
                    Circle().fill(toneColor(data.a.tone ?? "blue")).frame(width: 8, height: 8)
                }
                Label { Text(verbatim: "\(data.b.label): \(data.b.formatted ?? "")").font(.caption) } icon: {
                    Circle().fill(toneColor(data.b.tone ?? "coral")).frame(width: 8, height: 8)
                }
            }
            .foregroundStyle(RelayTheme.muted)
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule().fill(Color.white.opacity(0.14)).frame(height: 2)
                    Capsule().fill(Color.white.opacity(0.45))
                        .frame(width: abs(posB - posA) * geo.size.width, height: 3)
                        .offset(x: min(posA, posB) * geo.size.width)
                    Circle().fill(toneColor(data.a.tone ?? "blue")).frame(width: 11, height: 11)
                        .offset(x: posA * geo.size.width - 5.5)
                    Circle().fill(toneColor(data.b.tone ?? "coral")).frame(width: 11, height: 11)
                        .offset(x: posB * geo.size.width - 5.5)
                }
            }
            .frame(height: 16)
            if let footnote = data.footnote, !footnote.isEmpty {
                Text(verbatim: footnote).font(.caption2).foregroundStyle(RelayTheme.muted)
            }
        }
    }
}

private struct TableWidgetBody: View {
    let data: TableData

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let summary = data.summary, !summary.isEmpty {
                KPIGridWidgetBody(data: KPIGridData(items: summary))
                Divider().overlay(Color.white.opacity(0.1))
            }
            ForEach(Array(data.rows.prefix(12).enumerated()), id: \.offset) { _, row in
                HStack(alignment: .top, spacing: 8) {
                    ForEach(Array(row.cells.enumerated()), id: \.offset) { idx, cell in
                        let col = idx < data.columns.count ? data.columns[idx] : nil
                        VStack(alignment: col?.align == "right" ? .trailing : .leading, spacing: 1) {
                            Text(verbatim: cell.text)
                                .font(.caption)
                                .foregroundStyle(cell.tone != nil ? toneColor(cell.tone) : .white)
                                .lineLimit(2)
                            if let sub = cell.subtext, !sub.isEmpty {
                                Text(verbatim: sub)
                                    .font(.caption2)
                                    .foregroundStyle(RelayTheme.muted)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: col?.align == "right" ? .trailing : .leading)
                    }
                }
                .padding(.vertical, 3)
            }
        }
    }
}

private struct CountdownWidgetBody: View {
    let data: CountdownData

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: data.daysRemaining > 0 ? "\(data.daysRemaining) days" : data.daysRemaining == 0 ? "Today" : "\(-data.daysRemaining)d ago")
                .font(.system(size: 36, weight: .light))
                .monospacedDigit()
                .foregroundStyle(RelayTheme.mint)
            Text(verbatim: data.date)
                .font(.caption)
                .foregroundStyle(RelayTheme.muted)
            if let caption = data.caption, !caption.isEmpty {
                Text(verbatim: caption)
                    .font(.subheadline)
                    .foregroundStyle(RelayTheme.muted)
            }
        }
    }
}
