import AVFoundation
import SwiftUI

/// Full-screen QR scanner sheet for Relay Hub pairing codes (`relay://pair?url=...&code=...`).
struct QRScannerSheet: View {
    let onScan: (PairingInvite) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var permission: AVAuthorizationStatus = AVCaptureDevice.authorizationStatus(for: .video)
    @State private var scanMessage: String?

    private var cameraAvailable: Bool {
        AVCaptureDevice.default(for: .video) != nil
    }

    var body: some View {
        NavigationStack {
            ZStack {
                RelayTheme.ink.ignoresSafeArea()
                if !cameraAvailable {
                    statusCard(
                        symbol: "camera.metering.unknown",
                        title: "Camera unavailable",
                        message: "This device does not have a camera available for scanning. Enter your Relay Hub address and pairing code manually."
                    )
                } else if permission == .authorized {
                    scannerContent
                } else if permission == .denied || permission == .restricted {
                    statusCard(
                        symbol: "camera.fill",
                        title: "Camera access needed",
                        message: "Allow camera access in Settings to scan your Relay Hub pairing QR code, or close this screen and enter the code manually.",
                        showSettings: true
                    )
                } else {
                    ProgressView("Requesting camera access…")
                        .tint(RelayTheme.mint)
                }
            }
            .navigationTitle("Scan QR code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
        .preferredColorScheme(.dark)
        .tint(RelayTheme.mint)
        .task {
            if cameraAvailable && permission == .notDetermined {
                let granted = await AVCaptureDevice.requestAccess(for: .video)
                permission = granted ? .authorized : .denied
            }
        }
    }

    private var scannerContent: some View {
        ZStack {
            QRCodeCameraView { raw in
                if let invite = PairingInvite(raw: raw) {
                    UINotificationFeedbackGenerator().notificationOccurred(.success)
                    onScan(invite)
                    dismiss()
                    return true
                }
                scanMessage = "That QR code isn’t a Relay Hub pairing code. Generate one in Relay Hub → Setup → Pair iPhone."
                return false
            }
            .ignoresSafeArea()

            VStack(spacing: 24) {
                Spacer()
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .stroke(RelayTheme.mint.opacity(0.9), lineWidth: 2.5)
                    .frame(width: 240, height: 240)
                    .shadow(color: RelayTheme.mint.opacity(0.25), radius: 14)
                VStack(spacing: 8) {
                    Text("Point at the QR code in Relay Hub")
                        .font(.subheadline.weight(.medium))
                    if let scanMessage {
                        Text(scanMessage)
                            .font(.caption)
                            .foregroundStyle(.orange)
                            .multilineTextAlignment(.center)
                    } else {
                        Text("Connects automatically using your Tailscale URL and pairing code.")
                            .font(.caption)
                            .foregroundStyle(RelayTheme.muted)
                            .multilineTextAlignment(.center)
                    }
                }
                .padding(.horizontal, 18)
                .padding(.vertical, 14)
                .smoked(18)
                .padding(.horizontal, 24)
                Spacer()
            }
        }
    }

    private func statusCard(symbol: String, title: String, message: String, showSettings: Bool = false) -> some View {
        VStack(spacing: 14) {
            Image(systemName: symbol)
                .font(.system(size: 32, weight: .light))
                .foregroundStyle(RelayTheme.mint)
            Text(title).font(.headline)
            Text(message)
                .font(.subheadline)
                .foregroundStyle(RelayTheme.muted)
                .multilineTextAlignment(.center)
            if showSettings, let settingsURL = URL(string: UIApplication.openSettingsURLString) {
                Button("Open Settings") { UIApplication.shared.open(settingsURL) }
                    .buttonStyle(.borderedProminent)
                    .padding(.top, 4)
            }
        }
        .padding(24)
        .smoked()
        .padding(.horizontal, 24)
    }
}

private struct QRCodeCameraView: UIViewControllerRepresentable {
    /// Returns `true` when a valid pairing payload was handled and scanning should stop.
    let onCode: (String) -> Bool

    func makeUIViewController(context: Context) -> QRCodeScannerController {
        let controller = QRCodeScannerController()
        controller.onCode = onCode
        return controller
    }

    func updateUIViewController(_ uiViewController: QRCodeScannerController, context: Context) {
        uiViewController.onCode = onCode
    }
}

private final class QRCodeScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: ((String) -> Bool)?

    private let session = AVCaptureSession()
    private let sessionQueue = DispatchQueue(label: "\(AppIdentity.bundleID).qr-scanner")
    private var previewLayer: AVCaptureVideoPreviewLayer?
    private var configured = false
    private var handled = false
    private var lastRejected: String?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        let layer = AVCaptureVideoPreviewLayer(session: session)
        layer.videoGravity = .resizeAspectFill
        layer.frame = view.bounds
        view.layer.addSublayer(layer)
        previewLayer = layer
        configureSession()
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        previewLayer?.frame = view.bounds
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        handled = false
        sessionQueue.async { [weak self] in
            guard let self, self.configured, !self.session.isRunning else { return }
            self.session.startRunning()
        }
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        sessionQueue.async { [weak self] in
            guard let self, self.session.isRunning else { return }
            self.session.stopRunning()
        }
    }

    private func configureSession() {
        sessionQueue.async { [weak self] in
            guard let self else { return }
            let ok: Bool = {
                self.session.beginConfiguration()
                defer { self.session.commitConfiguration() }
                guard let device = AVCaptureDevice.default(for: .video),
                      let input = try? AVCaptureDeviceInput(device: device),
                      self.session.canAddInput(input)
                else { return false }
                self.session.addInput(input)

                let output = AVCaptureMetadataOutput()
                guard self.session.canAddOutput(output) else { return false }
                self.session.addOutput(output)
                output.setMetadataObjectsDelegate(self, queue: .main)
                if output.availableMetadataObjectTypes.contains(.qr) {
                    output.metadataObjectTypes = [.qr]
                }
                return true
            }()
            guard ok else { return }
            self.configured = true
            self.session.startRunning()
        }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard !handled,
              let object = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
              object.type == .qr,
              let value = object.stringValue
        else { return }
        if value == lastRejected { return }
        if onCode?(value) == true {
            handled = true
            sessionQueue.async { [weak self] in self?.session.stopRunning() }
        } else {
            lastRejected = value
        }
    }
}
