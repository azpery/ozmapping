import AVFoundation
import CoreImage
import ImageIO
import SwiftUI
import UIKit

/// Caméra de l'iPad envoyée à OZ Mapping (mapping par caméra) : images JPEG par WebSocket
/// (`/camera`), à la cadence choisie. L'ordinateur y détecte les objets et les colore.
final class CameraSender: NSObject, ObservableObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    enum Lens: String, CaseIterable, Identifiable {
        case back, wide, front
        var id: String { rawValue }
        var title: String {
            switch self {
            case .back: return "Arrière"
            case .wide: return "Grand-angle"
            case .front: return "Avant"
            }
        }
    }

    @Published private(set) var running = false
    @Published private(set) var status = "Arrêtée"
    /// Images envoyées par seconde (mesurées).
    @Published private(set) var rate = 0.0
    @Published var lens: Lens = Lens(rawValue: UserDefaults.standard.string(forKey: "oz-cam-lens") ?? "") ?? .back {
        didSet {
            UserDefaults.standard.set(lens.rawValue, forKey: "oz-cam-lens")
            if running { configure() }
        }
    }
    @Published var fps: Double = UserDefaults.standard.object(forKey: "oz-cam-fps") as? Double ?? 15 {
        didSet {
            UserDefaults.standard.set(fps, forKey: "oz-cam-fps")
            let f = fps
            queue.async { self.sendFps = f }
        }
    }
    /// Exposition, mise au point et balance des blancs figées : la détection n'est pas trompée
    /// par la caméra qui se règle toute seule quand la projection change.
    @Published var locked = false {
        didSet { applyLock() }
    }

    let session = AVCaptureSession()
    private let link: Link
    private let queue = DispatchQueue(label: "oz.camera", qos: .userInitiated)
    private let ciContext = CIContext(options: [.useSoftwareRenderer: false])
    private var device: AVCaptureDevice?
    /// Liaison (file principale), et sa copie lue par la file de la caméra.
    private var socket: URLSessionWebSocketTask? {
        didSet {
            let t = socket
            queue.async { self.sendSocket = t }
        }
    }
    private var sendSocket: URLSessionWebSocketTask?
    private var sendFps = 15.0
    /// Envois en cours (sur la file de la caméra) : au-delà de 2, l'image est sautée.
    private var inFlight = 0
    private var lastSent = Date.distantPast
    private var sentCount = 0
    private var rateTimer: Timer?
    private var orientation: AVCaptureVideoOrientation = .landscapeRight

    init(link: Link) {
        self.link = link
        super.init()
        let f = fps
        queue.async { self.sendFps = f }
        NotificationCenter.default.addObserver(self, selector: #selector(rotated), name: UIDevice.orientationDidChangeNotification, object: nil)
    }

    // ------------------------------------------------------------------ marche / arrêt

    func start() {
        guard !running else { return }
        AVCaptureDevice.requestAccess(for: .video) { ok in
            DispatchQueue.main.async {
                guard ok else {
                    self.status = "Accès à la caméra refusé : Réglages › OZ Mapping › Caméra"
                    return
                }
                self.running = true
                UIApplication.shared.isIdleTimerDisabled = true
                self.configure()
                self.connect()
                self.rateTimer?.invalidate()
                self.rateTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
                    guard let self else { return }
                    self.queue.async {
                        let n = self.sentCount
                        self.sentCount = 0
                        DispatchQueue.main.async { self.rate = Double(n) }
                    }
                }
            }
        }
    }

    func stop() {
        guard running else { return }
        running = false
        UIApplication.shared.isIdleTimerDisabled = false
        rateTimer?.invalidate()
        rateTimer = nil
        rate = 0
        status = "Arrêtée"
        let s = socket
        socket = nil
        s?.cancel(with: .goingAway, reason: nil)
        queue.async { self.session.stopRunning() }
    }

    private func configure() {
        let lens = self.lens
        updateOrientation()
        let orientation = self.orientation
        queue.async {
            self.session.beginConfiguration()
            for i in self.session.inputs { self.session.removeInput(i) }
            for o in self.session.outputs { self.session.removeOutput(o) }
            self.session.sessionPreset = .hd1280x720
            let dev: AVCaptureDevice?
            switch lens {
            case .back: dev = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back)
            case .wide:
                dev = AVCaptureDevice.default(.builtInUltraWideCamera, for: .video, position: .back)
                    ?? AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back)
            case .front: dev = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .front)
            }
            guard let dev, let input = try? AVCaptureDeviceInput(device: dev), self.session.canAddInput(input) else {
                self.session.commitConfiguration()
                DispatchQueue.main.async { self.status = "Caméra indisponible" }
                return
            }
            self.session.addInput(input)
            let out = AVCaptureVideoDataOutput()
            out.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
            out.alwaysDiscardsLateVideoFrames = true
            out.setSampleBufferDelegate(self, queue: self.queue)
            if self.session.canAddOutput(out) { self.session.addOutput(out) }
            // Image droite, comme l'iPad est tenu : le calage de l'ordinateur repère les coins
            // de la projection (haut-gauche…) dans ce sens.
            if let c = out.connection(with: .video), c.isVideoOrientationSupported {
                c.videoOrientation = orientation
            }
            self.session.commitConfiguration()
            self.device = dev
            if !self.session.isRunning { self.session.startRunning() }
            DispatchQueue.main.async { self.applyLock() }
        }
    }

    private func applyLock() {
        let lock = locked
        queue.async {
            guard let d = self.device, (try? d.lockForConfiguration()) != nil else { return }
            if lock {
                if d.isExposureModeSupported(.locked) { d.exposureMode = .locked }
                if d.isFocusModeSupported(.locked) { d.focusMode = .locked }
                if d.isWhiteBalanceModeSupported(.locked) { d.whiteBalanceMode = .locked }
            } else {
                if d.isExposureModeSupported(.continuousAutoExposure) { d.exposureMode = .continuousAutoExposure }
                if d.isFocusModeSupported(.continuousAutoFocus) { d.focusMode = .continuousAutoFocus }
                if d.isWhiteBalanceModeSupported(.continuousAutoWhiteBalance) { d.whiteBalanceMode = .continuousAutoWhiteBalance }
            }
            d.unlockForConfiguration()
        }
    }

    private func updateOrientation() {
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        switch scene?.interfaceOrientation {
        case .portrait: orientation = .portrait
        case .portraitUpsideDown: orientation = .portraitUpsideDown
        case .landscapeLeft: orientation = .landscapeLeft
        default: orientation = .landscapeRight
        }
    }

    @objc private func rotated() {
        guard running else { return }
        let before = orientation
        updateOrientation()
        guard orientation != before else { return }
        let o = orientation
        queue.async {
            for out in self.session.outputs {
                if let c = out.connection(with: .video), c.isVideoOrientationSupported { c.videoOrientation = o }
            }
        }
    }

    // ------------------------------------------------------------------ envoi

    private func connect() {
        guard running else { return }
        let t = link.cameraSocket()
        socket = t
        t.resume()
        status = "Envoi à OZ Mapping…"
        listen(t)
    }

    /// Lecture (rien n'arrive) : sert à voir la connexion tomber.
    private func listen(_ t: URLSessionWebSocketTask) {
        t.receive { [weak self] result in
            DispatchQueue.main.async {
                guard let self, t === self.socket else { return }
                if case .failure = result { self.reconnect() } else { self.listen(t) }
            }
        }
    }

    private func reconnect() {
        guard running else { return }
        socket?.cancel(with: .goingAway, reason: nil)
        socket = nil
        status = "Connexion perdue, nouvelle tentative…"
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
            guard let self, self.running, self.socket == nil else { return }
            self.connect()
        }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection) {
        let now = Date()
        guard let socket = sendSocket, inFlight < 2, now.timeIntervalSince(lastSent) >= 1 / max(1, sendFps) - 0.004,
              let pixels = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        lastSent = now
        // 640 px de large au plus : c'est ce que l'ordinateur analyse.
        var image = CIImage(cvPixelBuffer: pixels)
        let scale = min(1, 640 / image.extent.width)
        if scale < 1 { image = image.transformed(by: CGAffineTransform(scaleX: scale, y: scale)) }
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let jpeg = ciContext.jpegRepresentation(of: image, colorSpace: space,
                                                      options: [CIImageRepresentationOption(rawValue: kCGImageDestinationLossyCompressionQuality as String): 0.6])
        else { return }
        inFlight += 1
        socket.send(.data(jpeg)) { [weak self] error in
            guard let self else { return }
            self.queue.async {
                self.inFlight -= 1
                if error == nil { self.sentCount += 1 }
            }
            DispatchQueue.main.async {
                guard socket === self.socket else { return }
                if error != nil {
                    self.reconnect()
                } else if self.status != "Envoi en cours" {
                    self.status = "Envoi en cours"
                }
            }
        }
    }
}

/// Aperçu de la caméra.
struct CameraPreview: UIViewRepresentable {
    let session: AVCaptureSession

    final class PreviewView: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        var preview: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
    }

    func makeUIView(context: Context) -> PreviewView {
        let v = PreviewView()
        v.preview.session = session
        v.preview.videoGravity = .resizeAspect
        v.backgroundColor = .black
        return v
    }

    func updateUIView(_ v: PreviewView, context: Context) {
        let scene = v.window?.windowScene ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        if let c = v.preview.connection, c.isVideoOrientationSupported {
            switch scene?.interfaceOrientation {
            case .portrait: c.videoOrientation = .portrait
            case .portraitUpsideDown: c.videoOrientation = .portraitUpsideDown
            case .landscapeLeft: c.videoOrientation = .landscapeLeft
            default: c.videoOrientation = .landscapeRight
            }
        }
    }
}

/// Onglet Caméra : l'iPad, posé face à la scène, sert de caméra au mapping.
struct CameraPanel: View {
    @EnvironmentObject var model: Model
    @ObservedObject var camera: CameraSender

    var body: some View {
        HStack(spacing: 0) {
            ZStack {
                Color.black
                CameraPreview(session: camera.session)
                if !camera.running {
                    VStack(spacing: 10) {
                        Image(systemName: "video").font(.system(size: 40)).foregroundStyle(Theme.weak)
                        Text("Caméra arrêtée").foregroundStyle(Theme.weak)
                    }
                }
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) { side }
                    .padding(.horizontal, 12)
                    .padding(.bottom, 24)
            }
            .frame(width: 330)
            .background(Theme.panel)
        }
    }

    @ViewBuilder private var side: some View {
        SectionTitle("Caméra pour le mapping")
        Hint("Posez l'iPad sur un pied, face à la scène, sans le bouger. OZ Mapping détecte les objets et les personnes et les colore en direct.")
        Button {
            if camera.running { camera.stop() } else { camera.start() }
        } label: {
            Label(camera.running ? "Arrêter l'envoi" : "Envoyer la caméra", systemImage: camera.running ? "stop.fill" : "video.fill")
        }
        .buttonStyle(Chip(on: camera.running, height: 48))
        .padding(.top, 8)
        Text(camera.running ? "\(camera.status) · \(Int(camera.rate)) im/s" : camera.status)
            .font(.system(size: 12))
            .foregroundStyle(camera.running ? Theme.accent : Theme.weak)
            .padding(.top, 6)

        SectionTitle("Objectif")
        Choices(options: CameraSender.Lens.allCases.map { ($0, $0.title) }, value: $camera.lens)
        SectionTitle("Images par seconde")
        Choices(options: [(10.0, "10"), (15.0, "15"), (25.0, "25"), (30.0, "30")], value: $camera.fps, min: 60)
        Hint("Moins d'images : moins de Wi-Fi et de calcul sur l'ordinateur.")
        SectionTitle("Réglages de l'image")
        Toggle(isOn: $camera.locked) {
            Text("Figer l'exposition et la mise au point").font(.system(size: 14))
        }
        .tint(Theme.accent)
        .padding(.top, 4)
        Hint("Une fois la scène éclairée comme pendant le spectacle : la caméra ne se règle plus toute seule quand la projection change.")

        SectionTitle("Sur l'ordinateur")
        Hint("Onglet Caméra › source « iPad ». Puis Calage (repérer l'image projetée), Détection (mémoriser la scène vide) et Couleurs.")
    }
}
