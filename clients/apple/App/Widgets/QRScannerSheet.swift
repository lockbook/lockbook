#if os(macOS)
    @preconcurrency import AVFoundation
    import SwiftUI
    import Vision

    struct QRScannerSheet: View {
        let onScan: (String) -> Void

        @State private var scanner = QRScanner()
        @Environment(\.dismiss) private var dismiss
        @Environment(\.openURL) private var openURL

        private static let cameraSettings = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera")!

        var body: some View {
            VStack(spacing: 16) {
                Text("Scan your QR code")
                    .font(.title2)
                    .fontWeight(.semibold)

                Text("On your other device, open your account keys in Settings and hold the code up to the camera.")
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)

                viewfinder
                    .frame(width: 400, height: 300)
                    .background(.black)
                    .clipShape(.rect(cornerRadius: 12))

                HStack {
                    if scanner.cameras.count > 1 {
                        Picker("Camera", selection: $scanner.cameraID) {
                            ForEach(scanner.cameras, id: \.uniqueID) { camera in
                                Text(camera.localizedName).tag(camera.uniqueID)
                            }
                        }
                        .labelsHidden()
                        .fixedSize()
                    }

                    Spacer()

                    Button("Cancel", role: .cancel) { dismiss() }
                        .keyboardShortcut(.cancelAction)
                }
            }
            .padding(20)
            .frame(width: 440)
            .task {
                scanner.onScan = onScan
                await scanner.start()
            }
            .onChange(of: scanner.cameraID) { scanner.useSelectedCamera() }
            .onDisappear { scanner.stop() }
        }

        @ViewBuilder private var viewfinder: some View {
            switch scanner.status {
            case .starting:
                ProgressView()
                    .colorScheme(.dark)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .running:
                CameraPreview(session: scanner.session)
            case .denied:
                problem("Lockbook can’t use the camera", "Allow it in System Settings, then try again.") {
                    Button("Open System Settings") { openURL(Self.cameraSettings) }
                }
            case .unavailable:
                problem("No camera found", "Connect one, or enter your key instead.") {}
            case .failed:
                problem("Couldn’t start the camera", "Try another camera, or enter your key instead.") {}
            }
        }

        private func problem(_ title: String, _ detail: String, @ViewBuilder action: () -> some View) -> some View {
            VStack(spacing: 8) {
                Text(title).font(.headline)
                Text(detail).foregroundStyle(.secondary)
                action().padding(.top, 4)
            }
            .colorScheme(.dark)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    @MainActor @Observable private final class QRScanner: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
        enum Status {
            case starting
            case running
            case denied
            case unavailable
            case failed
        }

        private(set) var status = Status.starting
        private(set) var cameras: [AVCaptureDevice] = []
        var cameraID = ""

        @ObservationIgnored let session = AVCaptureSession()
        @ObservationIgnored var onScan: ((String) -> Void)?
        @ObservationIgnored private let queue = DispatchQueue(label: "app.lockbook.qr-scanner")
        @ObservationIgnored private var stopped = false

        func start() async {
            guard await AVCaptureDevice.requestAccess(for: .video) else {
                status = .denied
                return
            }
            guard !stopped else { return }

            let found = AVCaptureDevice.DiscoverySession(
                deviceTypes: [.builtInWideAngleCamera, .external, .continuityCamera],
                mediaType: .video,
                position: .unspecified
            ).devices
            cameras = found.filter { !$0.isContinuityCamera } + found.filter(\.isContinuityCamera)

            guard let first = cameras.first else {
                status = .unavailable
                return
            }
            cameraID = first.uniqueID
        }

        func useSelectedCamera() {
            guard !stopped, let camera = cameras.first(where: { $0.uniqueID == cameraID }) else { return }
            let session = session, queue = queue

            queue.async { [weak self] in
                let ready = Self.configure(session, camera: camera, delegate: self, queue: queue)
                if ready, !session.isRunning {
                    session.startRunning()
                }
                DispatchQueue.main.async {
                    self?.status = ready ? .running : .failed
                }
            }
        }

        func stop() {
            stopped = true
            onScan = nil
            let session = session
            queue.async { session.stopRunning() }
        }

        private nonisolated static func configure(
            _ session: AVCaptureSession, camera: AVCaptureDevice,
            delegate: AVCaptureVideoDataOutputSampleBufferDelegate?, queue: DispatchQueue
        ) -> Bool {
            session.beginConfiguration()
            defer { session.commitConfiguration() }

            session.inputs.forEach(session.removeInput)
            session.outputs.forEach(session.removeOutput)

            guard let input = try? AVCaptureDeviceInput(device: camera), session.canAddInput(input) else { return false }
            session.addInput(input)

            let output = AVCaptureVideoDataOutput()
            output.alwaysDiscardsLateVideoFrames = true
            output.setSampleBufferDelegate(delegate, queue: queue)
            guard session.canAddOutput(output) else { return false }
            session.addOutput(output)
            return true
        }

        nonisolated func captureOutput(
            _: AVCaptureOutput, didOutput buffer: CMSampleBuffer, from _: AVCaptureConnection
        ) {
            guard let image = CMSampleBufferGetImageBuffer(buffer), let text = Self.readQRCode(in: image) else { return }

            DispatchQueue.main.async { [weak self] in
                guard let self, !stopped, let onScan else { return }
                stop()
                onScan(text)
            }
        }

        private nonisolated static func readQRCode(in image: CVPixelBuffer) -> String? {
            let request = VNDetectBarcodesRequest()
            request.symbologies = [.qr]
            try? VNImageRequestHandler(cvPixelBuffer: image).perform([request])
            return request.results?.lazy.compactMap(\.payloadStringValue).first
        }
    }

    private struct CameraPreview: NSViewRepresentable {
        let session: AVCaptureSession

        func makeNSView(context _: Context) -> NSView {
            let layer = AVCaptureVideoPreviewLayer(session: session)
            layer.videoGravity = .resizeAspectFill

            let view = NSView()
            view.layer = layer
            view.wantsLayer = true
            return view
        }

        func updateNSView(_: NSView, context _: Context) {}
    }
#endif
