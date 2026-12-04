import Foundation

/// Summary metadata for a custom dashboard returned by `GET /v1/dashboards`.
struct DashboardSummary: Codable, Identifiable, Equatable {
    let id: String
    let title: String
    let subtitle: String?
    let icon: String
    let position: Int
    let revision: Int
    let updatedAt: String
    let updatedBy: String?

    enum CodingKeys: String, CodingKey {
        case id, title, subtitle, icon, position, revision
        case updatedAt = "updated_at"
        case updatedBy = "updated_by"
    }
}

struct DashboardListResponse: Codable {
    let dashboardsRevision: String
    let snapshotVersion: Int
    let dashboards: [DashboardSummary]

    enum CodingKeys: String, CodingKey {
        case dashboardsRevision = "dashboards_revision"
        case snapshotVersion = "snapshot_version"
        case dashboards
    }
}

/// Render-ready evaluated dashboard snapshot returned by `GET /v1/dashboards/{id}`.
struct DashboardSnapshot: Codable, Identifiable, Equatable {
    let id: String
    let title: String
    let subtitle: String?
    let icon: String
    let specVersion: Int
    let snapshotVersion: Int
    let revision: Int
    let etag: String?
    let evaluatedAt: String
    let syncedAt: String?
    let timeZone: String
    let updatedAt: String
    let updatedBy: String?
    let warnings: [String]
    let widgets: [DashboardWidget]

    enum CodingKeys: String, CodingKey {
        case id, title, subtitle, icon, revision, etag, warnings, widgets
        case specVersion = "spec_version"
        case snapshotVersion = "snapshot_version"
        case evaluatedAt = "evaluated_at"
        case syncedAt = "synced_at"
        case timeZone = "time_zone"
        case updatedAt = "updated_at"
        case updatedBy = "updated_by"
    }
}

/// Typed widget payload decoded from a hub snapshot. Unknown future widget kinds fall back cleanly.
struct DashboardWidget: Codable, Identifiable, Equatable {
    let id: String
    let kind: String
    let title: String
    let subtitle: String?
    let span: String
    let status: String
    let coverage: String?
    let warnings: [String]
    let fallbackSummary: String
    let payload: WidgetPayload

    enum CodingKeys: String, CodingKey {
        case id, kind, title, subtitle, span, status, coverage, warnings, data
        case fallbackSummary = "fallback_summary"
    }

    init(id: String, kind: String, title: String, subtitle: String? = nil, span: String = "full",
         status: String = "ok", coverage: String? = nil, warnings: [String] = [],
         fallbackSummary: String = "", payload: WidgetPayload) {
        self.id = id; self.kind = kind; self.title = title; self.subtitle = subtitle
        self.span = span; self.status = status; self.coverage = coverage; self.warnings = warnings
        self.fallbackSummary = fallbackSummary; self.payload = payload
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        kind = try c.decode(String.self, forKey: .kind)
        title = try c.decode(String.self, forKey: .title)
        subtitle = try c.decodeIfPresent(String.self, forKey: .subtitle)
        span = try c.decodeIfPresent(String.self, forKey: .span) ?? "full"
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "ok"
        coverage = try c.decodeIfPresent(String.self, forKey: .coverage)
        warnings = try c.decodeIfPresent([String].self, forKey: .warnings) ?? []
        fallbackSummary = try c.decodeIfPresent(String.self, forKey: .fallbackSummary) ?? ""

        switch kind {
        case "brief":
            payload = (try? c.decode(BriefData.self, forKey: .data)).map(WidgetPayload.brief) ?? .unknown
        case "kpi_grid":
            payload = (try? c.decode(KPIGridData.self, forKey: .data)).map(WidgetPayload.kpiGrid) ?? .unknown
        case "progress":
            payload = (try? c.decode(ProgressData.self, forKey: .data)).map(WidgetPayload.progress) ?? .unknown
        case "series_chart":
            payload = (try? c.decode(SeriesChartData.self, forKey: .data)).map(WidgetPayload.seriesChart) ?? .unknown
        case "horizontal_bar":
            payload = (try? c.decode(HorizontalBarData.self, forKey: .data)).map(WidgetPayload.horizontalBar) ?? .unknown
        case "sparkline_grid":
            payload = (try? c.decode(SparklineGridData.self, forKey: .data)).map(WidgetPayload.sparklineGrid) ?? .unknown
        case "status_strip":
            payload = (try? c.decode(StatusStripData.self, forKey: .data)).map(WidgetPayload.statusStrip) ?? .unknown
        case "comparison_bar":
            payload = (try? c.decode(ComparisonBarData.self, forKey: .data)).map(WidgetPayload.comparisonBar) ?? .unknown
        case "table":
            payload = (try? c.decode(TableData.self, forKey: .data)).map(WidgetPayload.table) ?? .unknown
        case "countdown":
            payload = (try? c.decode(CountdownData.self, forKey: .data)).map(WidgetPayload.countdown) ?? .unknown
        default:
            payload = .unknown
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(kind, forKey: .kind)
        try c.encode(title, forKey: .title)
        try c.encodeIfPresent(subtitle, forKey: .subtitle)
        try c.encode(span, forKey: .span)
        try c.encode(status, forKey: .status)
        try c.encodeIfPresent(coverage, forKey: .coverage)
        try c.encode(warnings, forKey: .warnings)
        try c.encode(fallbackSummary, forKey: .fallbackSummary)
        switch payload {
        case .brief(let d): try c.encode(d, forKey: .data)
        case .kpiGrid(let d): try c.encode(d, forKey: .data)
        case .progress(let d): try c.encode(d, forKey: .data)
        case .seriesChart(let d): try c.encode(d, forKey: .data)
        case .horizontalBar(let d): try c.encode(d, forKey: .data)
        case .sparklineGrid(let d): try c.encode(d, forKey: .data)
        case .statusStrip(let d): try c.encode(d, forKey: .data)
        case .comparisonBar(let d): try c.encode(d, forKey: .data)
        case .table(let d): try c.encode(d, forKey: .data)
        case .countdown(let d): try c.encode(d, forKey: .data)
        case .unknown: try c.encode([String: String](), forKey: .data)
        }
    }
}

enum WidgetPayload: Equatable {
    case brief(BriefData)
    case kpiGrid(KPIGridData)
    case progress(ProgressData)
    case seriesChart(SeriesChartData)
    case horizontalBar(HorizontalBarData)
    case sparklineGrid(SparklineGridData)
    case statusStrip(StatusStripData)
    case comparisonBar(ComparisonBarData)
    case table(TableData)
    case countdown(CountdownData)
    case unknown
}

struct BriefLink: Codable, Equatable, Hashable {
    let label: String
    let widgetID: String
    enum CodingKeys: String, CodingKey { case label, widgetID = "widget_id" }
}

struct BriefData: Codable, Equatable {
    let status: String?
    let headline: String?
    let bullets: [String]?
    let nextStep: String?
    let links: [BriefLink]?
    let updatedAt: String?
    let actor: String?

    enum CodingKeys: String, CodingKey {
        case status, headline, bullets, links, actor
        case nextStep = "next_step"
        case updatedAt = "updated_at"
    }
}

struct KPIItem: Codable, Equatable {
    let label: String
    let formatted: String
    let caption: String?
    let delta: String?
    let tone: String?
}

struct KPIGridData: Codable, Equatable {
    let items: [KPIItem]
}

struct ProgressData: Codable, Equatable {
    let value: Double?
    let target: Double?
    let ratio: Double?
    let formattedValue: String?
    let formattedTarget: String?
    let unit: String?
    let tone: String?
    let badge: String?
    let caption: String?

    enum CodingKeys: String, CodingKey {
        case value, target, ratio, unit, tone, badge, caption
        case formattedValue = "formatted_value"
        case formattedTarget = "formatted_target"
    }
}

struct ChartHeaderStat: Codable, Equatable {
    let label: String
    let formatted: String
    let badge: String?
    let caption: String?
    let tone: String?
}

struct ChartYAxis: Codable, Equatable {
    let unit: String?
    let format: String?
    let min: Double?
    let max: Double?
}

struct ChartThreshold: Codable, Equatable {
    let above: Double?
    let below: Double?
    let tone: String?
}

struct ChartStackDef: Codable, Equatable {
    let key: String
    let label: String
    let tone: String?
}

struct ChartPoint: Codable, Equatable {
    let x: String
    let label: String?
    let value: Double?
    let low: Double?
    let high: Double?
    let components: [String: Double]?
    let partial: Bool?
}

struct ChartLayer: Codable, Equatable {
    let kind: String
    let label: String?
    let tone: String?
    let dashed: Bool?
    let points: [ChartPoint]?
    let baseline: Double?
    let value: Double?
    let min: Double?
    let max: Double?
    let thresholds: [ChartThreshold]?
    let stacks: [ChartStackDef]?
}

struct SeriesChartData: Codable, Equatable {
    let unit: String?
    let yAxis: ChartYAxis?
    let headerStats: [ChartHeaderStat]?
    let layers: [ChartLayer]

    enum CodingKeys: String, CodingKey {
        case unit, layers
        case yAxis = "y_axis"
        case headerStats = "header_stats"
    }
}

struct HorizontalBarItem: Codable, Equatable {
    let label: String
    let value: Double
    let formatted: String?
    let group: String?
    let tone: String?
}

struct HorizontalBarData: Codable, Equatable {
    let items: [HorizontalBarItem]
    let target: Double?
    let targetLabel: String?
    let unit: String?

    enum CodingKeys: String, CodingKey {
        case items, target, unit
        case targetLabel = "target_label"
    }
}

struct SparklineItem: Codable, Equatable {
    let title: String
    let deltaText: String?
    let tone: String?
    let latest: Double?
    let min: Double?
    let max: Double?
    let unit: String?
    let points: [ChartPoint]

    enum CodingKeys: String, CodingKey {
        case title, tone, latest, min, max, unit, points
        case deltaText = "delta_text"
    }
}

struct SparklineGridData: Codable, Equatable {
    let items: [SparklineItem]
}

struct StatusSummaryItem: Codable, Equatable {
    let label: String
    let value: String
    let caption: String?
}

struct StatusLegendItem: Codable, Equatable {
    let label: String
    let tone: String?
    let marker: Bool?
}

struct StatusDayItem: Codable, Equatable {
    let date: String
    let label: String?
    let tone: String?
    let marker: Bool?
    let tooltip: String?
}

struct StatusStripData: Codable, Equatable {
    let summary: [StatusSummaryItem]?
    let legend: [StatusLegendItem]?
    let days: [StatusDayItem]
}

struct ComparisonEndpoint: Codable, Equatable {
    let label: String
    let value: Double
    let formatted: String?
    let tone: String?
}

struct ComparisonBarData: Codable, Equatable {
    let headline: String?
    let min: Double?
    let max: Double?
    let unit: String?
    let a: ComparisonEndpoint
    let b: ComparisonEndpoint
    let footnote: String?
}

struct TableColumn: Codable, Equatable {
    let key: String
    let label: String
    let align: String?
}

struct TableCell: Codable, Equatable {
    let text: String
    let subtext: String?
    let tone: String?
}

struct TableRow: Codable, Equatable {
    let cells: [TableCell]
}

struct TableData: Codable, Equatable {
    let summary: [KPIItem]?
    let columns: [TableColumn]
    let rows: [TableRow]
}

struct CountdownData: Codable, Equatable {
    let date: String
    let daysRemaining: Int
    let status: String
    let caption: String?

    enum CodingKeys: String, CodingKey {
        case date, status, caption
        case daysRemaining = "days_remaining"
    }
}

/// Sample dashboards used exclusively in `--demo` preview mode.
enum DemoDashboards {
    static let summaries: [DashboardSummary] = [
        DashboardSummary(
            id: "sleep", title: "Sleep & Recovery", subtitle: "Nightly stages, HRV normal range and sleep debt",
            icon: "moon", position: 0, revision: 2, updatedAt: "2026-12-03T08:16:00+00:00", updatedBy: "Claude"
        ),
        DashboardSummary(
            id: "marathon", title: "Marathon Build", subtitle: "Weekly mileage, long run progression and race countdown",
            icon: "run", position: 1, revision: 1, updatedAt: "2026-12-03T08:16:00+00:00", updatedBy: "Claude"
        ),
    ]

    static let snapshots: [String: DashboardSnapshot] = [
        "sleep": DashboardSnapshot(
            id: "sleep", title: "Sleep & Recovery", subtitle: "Nightly stages, HRV normal range and sleep debt",
            icon: "moon", specVersion: 1, snapshotVersion: 1, revision: 2, etag: "\"demo-sleep\"",
            evaluatedAt: "2026-12-03T08:16:00+00:00", syncedAt: "2026-12-03T08:12:00+00:00",
            timeZone: "Europe/Brussels", updatedAt: "2026-12-03T08:16:00+00:00", updatedBy: "Claude",
            warnings: [],
            widgets: [
                DashboardWidget(
                    id: "brief", kind: "brief", title: "AI analysis · Sleep & recovery",
                    payload: .brief(BriefData(
                        status: "good",
                        headline: "HRV is trending up (+5 ms vs last month); bedtime consistency is your main lever.",
                        bullets: [
                            "7-day HRV averages 54 ms vs 49 ms over the prior 30 days.",
                            "Sleep averages 7h11 against your 7h30 target (1h56 short this week).",
                        ],
                        nextStep: "Hold lights-out at 22:20 on weeknights to clear this week's sleep debt.",
                        links: nil, updatedAt: "2026-12-03T08:16:00+00:00", actor: "Claude"
                    ))
                ),
                DashboardWidget(
                    id: "sleep_stages", kind: "series_chart", title: "Sleep stages", subtitle: "Last 7 nights · 7h30 target",
                    payload: .seriesChart(SeriesChartData(
                        unit: "min",
                        yAxis: ChartYAxis(unit: "min", format: "duration_min", min: 0, max: 540),
                        headerStats: [ChartHeaderStat(label: "7-night avg", formatted: "7h14", badge: nil, caption: nil, tone: "accent")],
                        layers: [
                            ChartLayer(
                                kind: "stacked_bars", label: "Stages", tone: "accent", dashed: false,
                                points: [
                                    ChartPoint(x: "2026-11-27", label: "27 Nov", value: 425, low: nil, high: nil, components: ["deep": 78, "rem": 102, "light": 245], partial: false),
                                    ChartPoint(x: "2026-11-28", label: "28 Nov", value: 468, low: nil, high: nil, components: ["deep": 92, "rem": 116, "light": 260], partial: false),
                                    ChartPoint(x: "2026-11-29", label: "29 Nov", value: 410, low: nil, high: nil, components: ["deep": 70, "rem": 95, "light": 245], partial: false),
                                    ChartPoint(x: "2026-11-30", label: "30 Nov", value: 445, low: nil, high: nil, components: ["deep": 88, "rem": 110, "light": 247], partial: false),
                                    ChartPoint(x: "2026-12-01", label: "1 Dec", value: 462, low: nil, high: nil, components: ["deep": 96, "rem": 114, "light": 252], partial: false),
                                    ChartPoint(x: "2026-12-02", label: "2 Dec", value: 438, low: nil, high: nil, components: ["deep": 84, "rem": 104, "light": 250], partial: false),
                                    ChartPoint(x: "2026-12-03", label: "3 Dec", value: 454, low: nil, high: nil, components: ["deep": 91, "rem": 115, "light": 248], partial: false),
                                ],
                                baseline: nil, value: nil, min: nil, max: nil, thresholds: nil,
                                stacks: [
                                    ChartStackDef(key: "deep", label: "Deep", tone: "blue"),
                                    ChartStackDef(key: "rem", label: "REM", tone: "coral"),
                                    ChartStackDef(key: "light", label: "Light", tone: "accent"),
                                ]
                            ),
                            ChartLayer(kind: "reference_line", label: "7h30 target", tone: "muted", dashed: true, points: nil, baseline: nil, value: 450, min: nil, max: nil, thresholds: nil, stacks: nil),
                        ]
                    ))
                ),
            ]
        ),
        "marathon": DashboardSnapshot(
            id: "marathon", title: "Marathon Build", subtitle: "Weekly mileage, long run progression and race countdown",
            icon: "run", specVersion: 1, snapshotVersion: 1, revision: 1, etag: "\"demo-marathon\"",
            evaluatedAt: "2026-12-03T08:16:00+00:00", syncedAt: "2026-12-03T08:12:00+00:00",
            timeZone: "Europe/Brussels", updatedAt: "2026-12-03T08:16:00+00:00", updatedBy: "Claude",
            warnings: [],
            widgets: [
                DashboardWidget(
                    id: "weekly_km", kind: "progress", title: "Running this week",
                    payload: .progress(ProgressData(
                        value: 34.2, target: 45, ratio: 0.76, formattedValue: "34.2 km",
                        formattedTarget: "45 km", unit: "km", tone: "warn", badge: "10.8 km short",
                        caption: "3 of 4 runs completed this week"
                    ))
                ),
                DashboardWidget(
                    id: "race_day", kind: "countdown", title: "Spring Marathon",
                    payload: .countdown(CountdownData(
                        date: "2027-04-18", daysRemaining: 136, status: "upcoming",
                        caption: "Base build · 19 weeks to go"
                    ))
                ),
            ]
        ),
    ]
}
