import AVFoundation
import SwiftUI

private let yellow = Color(red: 1, green: 0.82, blue: 0.25)

@main
struct LucarneApp: App {
    @State private var model = Model()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            Group {
                if model.connected == nil { HomeView(model: model) } else { LiveView(model: model) }
            }
            .tint(yellow)
            .preferredColorScheme(.dark)
            .onChange(of: phase) { _, new in
                if new == .background { model.background() }
                if new == .active { model.foreground() }
            }
        }
    }
}

struct HomeView: View {
    @Bindable var model: Model
    @State private var scanning = false
    @State private var showSettings = false
    @State private var address = ""
    @State private var code = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    Text("Ouvre Lucarne sur ton PC, puis choisis comment te connecter. Tiens l’iPhone à l’horizontale.")
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)

                    if let error = model.error {
                        Text(error).foregroundStyle(.red)
                    }
                    if model.stopped {
                        Button("Reprendre en USB") { model.resume() }
                            .buttonStyle(.glass)
                    }

                    Button { scanning = true } label: {
                        Label("Scanner le code du PC", systemImage: "qrcode.viewfinder")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.glassProminent)
                    .foregroundStyle(.black)
                    .controlSize(.large)

                    if let last = model.lastPC {
                        Button("Reconnecter au dernier PC") { model.connect(last) }
                            .buttonStyle(.glass)
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Label("Câble USB", systemImage: "cable.connector").font(.headline)
                        Text("Branche l’iPhone : la connexion est automatique.").foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
                    .glassEffect(in: .rect(cornerRadius: 20))

                    DisclosureGroup("Saisie manuelle") {
                        VStack(spacing: 12) {
                            TextField("Adresse du PC", text: $address)
                                .keyboardType(.numbersAndPunctuation)
                            TextField("Code à 6 chiffres", text: $code)
                                .keyboardType(.numberPad)
                            Button("Se connecter") { model.connect("lucarne://\(address):47800/\(code)") }
                                .buttonStyle(.glass)
                                .disabled(address.isEmpty || code.count != 6)
                        }
                        .textFieldStyle(.roundedBorder)
                        .padding(.top, 8)
                    }
                }
                .padding()
            }
            .navigationTitle("Lucarne")
            .toolbar {
                Button("Réglages", systemImage: "slider.horizontal.3") { showSettings = true }
            }
        }
        .sheet(isPresented: $showSettings) { SettingsView(model: model) }
        .fullScreenCover(isPresented: $scanning) {
            ZStack(alignment: .topTrailing) {
                ScannerView { text in
                    scanning = false
                    model.connect(text)
                }
                .ignoresSafeArea()
                Button("Fermer", systemImage: "xmark") { scanning = false }
                    .labelStyle(.iconOnly)
                    .buttonStyle(.glass)
                    .controlSize(.large)
                    .padding()
            }
        }
    }
}

struct LiveView: View {
    @Bindable var model: Model
    @State private var showSettings = false
    @State private var pinchStart: Double?

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            Preview(camera: model.camera, lens: model.settings.lens)
                .ignoresSafeArea()
                .accessibilityLabel("Aperçu de la caméra")
                .gesture(MagnifyGesture()
                    .onChanged { pinch in
                        let start = pinchStart ?? model.settings.zoom
                        pinchStart = start
                        model.settings.zoom = min(max(start * pinch.magnification, 1), 10)
                    }
                    .onEnded { _ in pinchStart = nil })
            if model.settings.grid { Grid3x3().ignoresSafeArea() }

            VStack(spacing: 12) {
                HStack {
                    Label("En direct · \(model.connected ?? "")", systemImage: "record.circle")
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .glassEffect(.regular.tint(.red))
                    Spacer()
                }
                if let warning = model.warning {
                    Text(warning).padding(10).glassEffect(.regular.tint(.orange))
                }
                Spacer()
                GlassEffectContainer(spacing: 10) {
                    VStack(spacing: 12) {
                        HStack(spacing: 10) {
                            lensButton("ultra", "0,5×")
                            lensButton("wide", "1×")
                            lensButton("tele", "Télé")
                            lensButton("front", "Avant")
                        }
                        HStack(spacing: 10) {
                            roundButton("Torche", model.settings.torch > 0 ? "flashlight.on.fill" : "flashlight.off.fill") {
                                model.settings.torch = model.settings.torch > 0 ? 0 : 1
                            }
                            roundButton("Noircir l’écran", "moon") { model.settings.blackScreen = true }
                            roundButton("Réglages", "slider.horizontal.3") { showSettings = true }
                            Button("Arrêter") { model.stop() }
                                .buttonStyle(.glassProminent)
                                .tint(.red)
                                .controlSize(.large)
                        }
                    }
                }
            }
            .padding()

            if model.settings.blackScreen {
                Button { model.settings.blackScreen = false } label: {
                    Color.black.overlay(Text("Touche pour réveiller").foregroundStyle(.gray))
                }
                .buttonStyle(.plain)
                .ignoresSafeArea()
            }
        }
        .statusBarHidden()
        .sheet(isPresented: $showSettings) { SettingsView(model: model) }
        // Restarts each time the screen is woken up.
        .task(id: "\(model.settings.autoBlack)\(model.settings.blackScreen)") {
            guard model.settings.autoBlack, !model.settings.blackScreen else { return }
            guard (try? await Task.sleep(for: .seconds(60))) != nil else { return }
            model.settings.blackScreen = true
        }
    }

    @ViewBuilder
    private func lensButton(_ lens: String, _ title: String) -> some View {
        if Camera.lenses.contains(lens) {
            if model.settings.lens == lens {
                Button(title) { model.settings.lens = lens }
                    .buttonStyle(.glassProminent)
                    .foregroundStyle(.black)
                    .accessibilityAddTraits(.isSelected)
            } else {
                Button(title) { model.settings.lens = lens }.buttonStyle(.glass)
            }
        }
    }

    private func roundButton(_ title: String, _ symbol: String, action: @escaping () -> Void) -> some View {
        Button(title, systemImage: symbol, action: action)
            .labelStyle(.iconOnly)
            .buttonStyle(.glass)
            .controlSize(.large)
    }
}

struct SettingsView: View {
    @Bindable var model: Model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section("Vidéo") {
                    // Only what this lens can do.
                    let modes = Camera.modes(for: model.settings.lens)
                    Picker("Résolution", selection: $model.settings.resolution) {
                        ForEach(["720p", "1080p", "4k"].filter { modes[$0] != nil }, id: \.self) {
                            Text($0 == "4k" ? "4K" : $0).tag($0)
                        }
                    }
                    Picker("Images par seconde", selection: $model.settings.fps) {
                        ForEach(modes[model.settings.resolution] ?? [24, 30, 60], id: \.self) { Text("\($0)").tag($0) }
                    }
                    Picker("Qualité", selection: $model.settings.quality) {
                        Text("Éco").tag("eco")
                        Text("Moyenne").tag("medium")
                        Text("Élevée").tag("high")
                        Text("Maximale").tag("max")
                    }
                    Picker("Rotation", selection: $model.settings.rotation) {
                        ForEach([0, 90, 180, 270], id: \.self) { Text("\($0)°").tag($0) }
                    }
                    Toggle("Miroir", isOn: $model.settings.mirror)
                }
                Section("Caméra") {
                    Picker("Objectif", selection: $model.settings.lens) {
                        ForEach(Camera.lenses, id: \.self) { lens in
                            Text(["ultra": "Ultra grand-angle", "wide": "Principal", "tele": "Téléobjectif", "front": "Avant"][lens] ?? lens).tag(lens)
                        }
                    }
                    slider("Zoom", $model.settings.zoom, 1...10)
                    Picker("Stabilisation", selection: $model.settings.stabilization) {
                        Text("Désactivée").tag("off")
                        Text("Standard").tag("standard")
                        Text("Cinéma (ajoute du retard)").tag("cinema")
                    }
                    Picker("Mise au point", selection: $model.settings.focusMode) {
                        Text("Auto").tag("auto")
                        Text("Manuelle").tag("manual")
                    }
                    if model.settings.focusMode == "manual" {
                        slider("Distance", $model.settings.focus, 0...1)
                    }
                    Toggle("Verrouiller l’exposition", isOn: $model.settings.exposureLocked)
                    slider("Luminosité", $model.settings.exposureBias, -3...3)
                    Picker("Balance des blancs", selection: $model.settings.wbMode) {
                        Text("Auto").tag("auto")
                        Text("Manuelle").tag("manual")
                    }
                    if model.settings.wbMode == "manual" {
                        slider("Température", $model.settings.temperature, 2500...8000)
                    }
                    slider("Torche", $model.settings.torch, 0...1)
                    Toggle("Grille de cadrage", isOn: $model.settings.grid)
                }
                Section("Pendant le direct") {
                    Toggle("Noircir l’écran après 1 min", isOn: $model.settings.autoBlack)
                    Toggle("Empêcher le verrouillage", isOn: $model.settings.keepAwake)
                    Toggle("Alerte batterie faible", isOn: $model.settings.batteryAlert)
                    Toggle("Alerte surchauffe", isOn: $model.settings.thermalAlert)
                }
                Section("Connexion") {
                    Toggle("Reconnexion automatique", isOn: $model.settings.autoReconnect)
                    Toggle("Autoriser les réglages depuis le PC", isOn: $model.settings.remoteAllowed)
                    if model.lastPC != nil {
                        Button("Oublier le dernier PC", role: .destructive) { model.forgetPC() }
                    }
                }
                Section {
                    Button("Réinitialiser l’image", role: .destructive) { model.settings = model.settings.reset() }
                } footer: {
                    Text("Gratuit, sans publicité ni filigrane. La vidéo va directement de ton iPhone à ton PC.")
                }
            }
            .navigationTitle("Réglages")
            .toolbar {
                Button("OK") { dismiss() }
            }
        }
    }

    private func slider(_ title: String, _ value: Binding<Double>, _ range: ClosedRange<Double>) -> some View {
        VStack(alignment: .leading) {
            Text(title)
            Slider(value: value, in: range) { Text(title) }
        }
    }
}

struct Grid3x3: View {
    var body: some View {
        Canvas { context, size in
            var lines = Path()
            for i in [1.0 / 3, 2.0 / 3] {
                lines.move(to: CGPoint(x: size.width * i, y: 0))
                lines.addLine(to: CGPoint(x: size.width * i, y: size.height))
                lines.move(to: CGPoint(x: 0, y: size.height * i))
                lines.addLine(to: CGPoint(x: size.width, y: size.height * i))
            }
            context.stroke(lines, with: .color(.white.opacity(0.4)), lineWidth: 1)
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

/// What the camera sees, kept upright on the iPhone screen.
struct Preview: UIViewRepresentable {
    let camera: Camera
    /// Only here so that a lens change redraws the view.
    let lens: String

    final class PreviewView: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        var video: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }

        override func layoutSubviews() {
            super.layoutSubviews()
            guard let device = (video.session?.inputs.first as? AVCaptureDeviceInput)?.device,
                  let connection = video.connection else { return }
            let angle = AVCaptureDevice.RotationCoordinator(device: device, previewLayer: video)
                .videoRotationAngleForHorizonLevelPreview
            if connection.isVideoRotationAngleSupported(angle) { connection.videoRotationAngle = angle }
        }
    }

    func makeUIView(context: Context) -> PreviewView {
        let view = PreviewView()
        view.video.session = camera.session
        view.video.videoGravity = .resizeAspect
        return view
    }

    func updateUIView(_ view: PreviewView, context: Context) {
        // The camera switches on its own queue: lay out again once it is done.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { view.setNeedsLayout() }
    }
}

struct ScannerView: UIViewControllerRepresentable {
    let found: (String) -> Void

    func makeUIViewController(context: Context) -> Scanner { Scanner(found: found) }
    func updateUIViewController(_ controller: Scanner, context: Context) {}

    final class Scanner: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
        private let found: (String) -> Void
        private let session = AVCaptureSession()
        private var done = false

        init(found: @escaping (String) -> Void) {
            self.found = found
            super.init(nibName: nil, bundle: nil)
        }

        required init?(coder: NSCoder) { fatalError("not used") }

        override func viewDidLoad() {
            super.viewDidLoad()
            guard let device = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: device),
                  session.canAddInput(input) else { return }
            session.addInput(input)
            let output = AVCaptureMetadataOutput()
            guard session.canAddOutput(output) else { return }
            session.addOutput(output)
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]
            let preview = AVCaptureVideoPreviewLayer(session: session)
            preview.videoGravity = .resizeAspectFill
            preview.frame = view.bounds
            view.layer.addSublayer(preview)
            DispatchQueue.global(qos: .userInitiated).async { [session] in session.startRunning() }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            view.layer.sublayers?.first?.frame = view.bounds
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            session.stopRunning()
        }

        func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) {
            guard !done, let text = (objects.first as? AVMetadataMachineReadableCodeObject)?.stringValue,
                  text.hasPrefix("lucarne://") else { return }
            done = true
            found(text)
        }
    }
}
