// A trial, not the product: does an iPhone keep giving its screen, and does the
// encoder keep taking it, while another application is in front (ADR 0213).
import SwiftUI

@main
struct TrialApp: App {
    var body: some Scene { WindowGroup { Page() } }
}

struct Page: View {
    @StateObject private var screen = Screen()
    @Environment(\.scenePhase) private var phase

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { _ in
            VStack(alignment: .leading, spacing: 16) {
                Text("Проба показа экрана").font(.title2.bold())
                Button(screen.showing ? "Остановить" : "Показать экран") {
                    if screen.showing { screen.stop() } else { screen.start(size: UIScreen.main.nativeBounds.size) }
                }
                .buttonStyle(.borderedProminent)
                Text("В фоне: \(clock(Recorder.shared.backSeconds)) из 10:00").monospacedDigit()
                if !screen.showing, let url = Recorder.shared.url {
                    ShareLink("Отправить отчёт", item: url)
                }
                ScrollView {
                    Text(Recorder.shared.url == nil
                        ? "Картинка никуда не отправляется и не сохраняется. Записываются только числа."
                        : Recorder.shared.report())
                        .font(.footnote.monospaced())
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding()
        }
        .onAppear {
            UIDevice.current.isBatteryMonitoringEnabled = true
            battery()
            #if targetEnvironment(simulator)
            screen.start(size: .zero)
            #endif
        }
        .onReceive(NotificationCenter.default.publisher(for: UIDevice.batteryLevelDidChangeNotification)) { _ in battery() }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didReceiveMemoryWarningNotification)) { _ in
            Recorder.shared.event("система просит освободить память")
        }
        .onChange(of: phase) { old, new in
            if new == .background { Recorder.shared.moved(toBack: true) }
            if old == .background { Recorder.shared.moved(toBack: false) }
        }
    }

    private func battery() {
        Recorder.shared.battery("\(Int(UIDevice.current.batteryLevel * 100))%")
    }

    private func clock(_ seconds: Double) -> String {
        String(format: "%d:%02d", Int(seconds) / 60, Int(seconds) % 60)
    }
}
