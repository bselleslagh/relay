import SwiftUI

struct ConnectionView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""
    @State private var code = ""
    @State private var confirmDisconnect = false
    @State private var showScanner = false
    @State private var scannedNotice: String?

    private func applyInvite(_ invite: PairingInvite) {
        if model.connected {
            scannedNotice = "Disconnect this iPhone first to pair with \(invite.server.url.absoluteString)."
            return
        }
        model.selectServerKind(.relayHub)
        address = invite.server.url.absoluteString
        code = invite.code
        scannedNotice = "Connecting to \(invite.server.url.absoluteString)…"
        Task {
            await model.pair(address: invite.server.url.absoluteString, code: invite.code)
            if model.connected {
                code = ""
            }
            scannedNotice = nil
        }
    }

    private func consumePendingInvite() {
        guard let invite = model.pendingPairingInvite else { return }
        model.pendingPairingInvite = nil
        applyInvite(invite)
    }

    var body: some View {
        Form {
            if let scannedNotice {
                Section {
                    Label(scannedNotice, systemImage: "qrcode.viewfinder")
                        .font(.subheadline)
                        .foregroundStyle(model.connected ? .orange : RelayTheme.mint)
                }
            }
            if model.connected {
                Section {
                    Label("Your \(model.serverTitle) is connected", systemImage: "checkmark.circle").foregroundStyle(RelayTheme.mint)
                    Text(model.serverText).font(.footnote).textSelection(.enabled)
                    LabeledContent("This iPhone", value: model.deviceName)
                    Button("Check connection") { Task { await model.checkConnection() } }.disabled(model.isDemo)
                    LabeledContent("Reachability", value: model.serverStatus)
                } footer: { Text("Your iPhone must be able to reach this address, for example over your tailnet.") }
                if !model.healthRequested {
                    Section {
                        Button("Choose Apple Health access") { Task { await model.authorize(); if model.healthRequested { dismiss() } } }
                    }
                }
                Section {
                    Button("Disconnect this iPhone", role: .destructive) { confirmDisconnect = true }.disabled(model.busy || model.isDemo)
                } footer: { Text("Removes this iPhone’s connection and stops uploads. Server records and saved sync checkpoints stay intact.") }
            } else {
                Section {
                    Text("Give your health data a home.").font(.title2.weight(.light))
                    Text("Choose your own Relay Hub or an Open Wearables server. Existing Open Wearables connections continue working.")
                        .font(.subheadline).foregroundStyle(.secondary)
                }
                Section("Your server") {
                    Picker("Server type", selection: Binding(get: { model.serverKind }, set: model.selectServerKind)) {
                        ForEach(ServerKind.allCases) { Text($0.title).tag($0) }
                    }.pickerStyle(.menu).accessibilityIdentifier("server-kind").disabled(model.pairing || model.isDemo)
                    Text(model.isHub
                         ? "Relay Hub includes the web dashboard, MCP access and meal logging."
                         : "Use the invitation code from your Open Wearables user page. This connection uploads health records; meal logging is available with Relay Hub.")
                        .font(.footnote).foregroundStyle(.secondary)
                }
                if model.isHub {
                    Section {
                        Button {
                            showScanner = true
                        } label: {
                            Label("Scan QR code", systemImage: "qrcode.viewfinder")
                        }
                        .disabled(model.pairing || model.isDemo)
                        .accessibilityIdentifier("scan-qr-button")
                    } footer: {
                        Text("Point your camera at the QR code in Relay Hub → Setup → Pair iPhone, or enter the address and code manually below.")
                    }
                }
                Section("\(model.serverTitle) address") {
                    TextField(model.isHub ? "https://hub.your-tailnet.ts.net:8443" : "https://wearables.example.com", text: $address).textContentType(.URL).keyboardType(.URL)
                        .textInputAutocapitalization(.never).autocorrectionDisabled().accessibilityIdentifier("server-address")
                }
                Section {
                    SecureField(model.isHub ? "8-character pairing code" : "8-character invitation code", text: $code).textInputAutocapitalization(.characters)
                        .autocorrectionDisabled().privacySensitive().accessibilityIdentifier("pairing-code")
                } header: {
                    Text(model.isHub ? "Pairing code" : "Invitation code")
                } footer: {
                    Text(model.isHub
                         ? "Create a one-time pairing code on your Relay Hub. It works once, for 10 minutes. The server's own secrets never go on this iPhone."
                         : "Open your user page on your Open Wearables server and create an invitation code. Relay keeps this connection in your iPhone’s Keychain.")
                }
                Section {
                    Button {
                        Task {
                            await model.pair(address: address, code: code)
                            if model.connected {
                                code = ""
                                scannedNotice = nil
                            }
                        }
                    } label: {
                        HStack { Text(model.pairing ? "Connecting…" : "Connect securely"); Spacer(); if model.pairing { ProgressView() } }
                    }.disabled(model.pairing || code.isEmpty).accessibilityIdentifier("pair-button")
                }
            }
            if let error = model.errorMessage { Section { Text(error).foregroundStyle(.orange).font(.subheadline) } }
        }
        .navigationTitle("Connection").navigationBarTitleDisplayMode(.inline)
        .onAppear {
            address = model.serverText
            consumePendingInvite()
        }
        .onChange(of: model.pendingPairingInvite) { _, _ in consumePendingInvite() }
        .onChange(of: model.serverKind) { _, _ in
            code = ""
            scannedNotice = nil
        }
        .sheet(isPresented: $showScanner) {
            QRScannerSheet { invite in
                applyInvite(invite)
            }
        }
        .confirmationDialog("Disconnect this iPhone?", isPresented: $confirmDisconnect, titleVisibility: .visible) {
            Button("Disconnect", role: .destructive) { Task { await model.disconnectLocally(); dismiss() } }
        } message: { Text("Uploads stop. Your server keeps its records.") }
    }
}

struct HealthAccessView: View {
    @Environment(AppModel.self) private var model
    var body: some View {
        List {
            Section {
                Label("You choose what Relay reads", systemImage: "heart").font(.title3)
                Text(model.isHub
                     ? "Choose which records Relay can read. It sends them only to your Relay Hub. Relay writes only meals you log through the hub."
                     : "Choose which records Relay can read and upload to Open Wearables. This connection does not write to Apple Health.")
            }
            Section("What Relay can transfer") {
                ForEach(HealthGroup.allCases.filter { group in model.entries.contains { $0.group == group } }) { group in Label(group.rawValue, systemImage: group.symbol) }
            }
            Section {
                Button(model.healthRequested ? "Review Health access" : "Choose Health access") { Task { await model.authorize() } }
                    .disabled(!model.connected || model.isDemo)
                if !model.connected { Text("Connect your server first.").font(.footnote).foregroundStyle(.secondary) }
            } footer: {
                Text("Apple does not tell apps which read permissions you denied. To change an existing choice, open Health → your profile → Apps → Relay. The system may not show a new permission sheet when every type has already been requested. After allowing more data, use Settings → History → Rescan to include older records.")
            }
            Section { Text(model.coverageLimits).font(.footnote).foregroundStyle(.secondary) }
            if let error = model.errorMessage { Section { Text(error).foregroundStyle(.orange) } }
        }.navigationTitle("Health access").navigationBarTitleDisplayMode(.inline)
    }
}

struct CoverageView: View {
    @Environment(AppModel.self) private var model
    var body: some View {
        List {
            Section {
                Label("\(model.entries.count) available types", systemImage: "checklist").font(.headline)
                Text("Every type this iOS version offers in Relay's catalog. Availability does not mean you have records or have granted read access.")
                    .font(.subheadline).foregroundStyle(.secondary)
            }
            if !model.typeIssues.isEmpty {
                Section("Needs attention") {
                    ForEach(model.entries.filter { model.typeIssues[$0.id] != nil }) { entry in
                        VStack(alignment: .leading, spacing: 6) {
                            Text(entry.title).font(.headline)
                            Text(model.typeIssues[entry.id] ?? "").font(.subheadline).foregroundStyle(.orange)
                        }
                    }
                    Text("Relay will retry these types on the next sync. Their saved progress has not advanced past the affected page.")
                        .font(.footnote).foregroundStyle(.secondary)
                }
            }
            ForEach(HealthGroup.allCases.filter { group in model.entries.contains { $0.group == group } }) { group in
                Section(group.rawValue) {
                    ForEach(model.entries.filter { $0.group == group }) { entry in
                        VStack(alignment: .leading, spacing: 4) {
                            Text(entry.title)
                            if let issue = model.typeIssues[entry.id] { Text(issue).font(.caption).foregroundStyle(.orange) }
                        }
                    }
                }
            }
            if !model.notShared.isEmpty {
                Section {
                    ForEach(model.entries.filter { model.notShared.contains($0.id) }) { Text($0.title).foregroundStyle(.secondary) }
                } header: {
                    Text("Not shared with Relay")
                } footer: {
                    Text("Apple Health has not granted these types. If Relay never asked for them, use Health access → Review Health access. Otherwise open Health → your profile → Apps → Relay.")
                }
            }
            Section("Coverage limits") { Text(model.coverageLimits).font(.subheadline) }
            Section("Data fidelity") {
                Text(model.isHub
                     ? "Records keep their HealthKit IDs, timestamps, time zones, sources and units. Deletions are mirrored. Daily totals come from HealthKit's statistics. Workout routes and high-frequency series are not sent."
                     : "Records keep their HealthKit IDs, timestamps, sources and units. Open Wearables deletions are recorded on this iPhone but cannot be removed from the server by Relay. Nutrition and meal logging are not supported by this connection.")
                    .font(.footnote).foregroundStyle(.secondary)
            }
        }.navigationTitle("Data coverage").navigationBarTitleDisplayMode(.inline)
    }
}

struct HistoryView: View {
    @Environment(AppModel.self) private var model
    @State private var window = HistoryWindow.month
    var body: some View {
        List {
            Section {
                Label(model.state.window.title, systemImage: "clock.arrow.circlepath").font(.headline)
                Text("The first import reads this far back. Relay then keeps syncing new records from its saved position.")
                LabeledContent("Types scanned in this import", value: "\(model.state.initialScanCompleted.count) / \(model.entries.count)")
                LabeledContent("Total records sent", value: model.state.totalSent.formatted())
            } footer: {
                Text("An initial import can take several sessions. Keep Relay open and your phone charged for the first import. Interrupted progress resumes automatically; after an iOS force-quit, reopen Relay. Empty results cannot distinguish missing data from denied access.")
            }
            Section {
                Picker("Import", selection: $window) {
                    ForEach(HistoryWindow.allCases) { Text($0.title).tag($0) }
                }
                Button("Continue import") { Task { _ = await model.sync() } }.disabled(model.busy || !model.connected || !model.healthRequested || model.isDemo)
                Button("Rescan \(window.title.lowercased())") { Task { await model.rescanHistory(window: window) } }
                    .disabled(model.busy || !model.connected || !model.healthRequested || model.isDemo)
            } footer: {
                Text("Rescan after allowing more Health access or to import further back. Records are sent again with the same IDs, so nothing is duplicated, and older records on your server stay there.")
            }
            if let error = model.errorMessage { Section { Text(error).foregroundStyle(.orange) } }
        }
        .navigationTitle("History").navigationBarTitleDisplayMode(.inline)
        .onAppear { window = model.state.window }
    }
}

struct TransferDetailsView: View {
    @Environment(AppModel.self) private var model
    var body: some View {
        List {
            Section("On this iPhone") {
                LabeledContent("Records in current batch", value: model.pendingCount.formatted())
                LabeledContent("Records sent today", value: model.sentToday.formatted())
                LabeledContent("Accepted batches", value: model.state.acceptedBatches.formatted())
                if model.state.rejected > 0 { LabeledContent("Rejected by Relay Hub", value: model.state.rejected.formatted()) }
                if let date = model.state.lastAccepted { LabeledContent("Last upload", value: date.formatted()) }
                if let date = model.state.lastScan { LabeledContent("Last complete scan", value: date.formatted()) }
            }
            Section("What these numbers mean") {
                Text("Sent means your server accepted the upload. Relay Hub reports rejected records separately; Open Wearables rejected batches stay queued for retry.")
                Text("Waiting to send counts the batch already collected on this iPhone. During history import, more records may remain in Apple Health.")
                Text("An interrupted request can be retried. Record IDs and saved batches stay stable across retries.")
            }.font(.subheadline)
            if let error = model.errorMessage { Section("Last issue") { Text(error).foregroundStyle(.orange) } }
        }.navigationTitle("Transfer details").navigationBarTitleDisplayMode(.inline)
    }
}
