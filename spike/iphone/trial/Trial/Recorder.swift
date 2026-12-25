// What the trial writes down. Numbers only: no picture is kept anywhere.
import Foundation

struct Numbers {
    var seconds = 0.0
    var frames = 0
    var lags: [Double] = []
    var encodes: [Double] = []
    var bytes = 0
    var beatWorst = 0.0
    var beatsOverQuarter = 0
    var beatsOverSecond = 0
    var encoderErrors = 0
    var memoryPeak = 0.0

    var line: String {
        let span = max(seconds, 0.001)
        return String(
            format: "%.0f с | кадров %.1f/с | закодировано %.1f/с, %.1f Мбит/с | "
                + "отставание p50 %.0f, p95 %.0f, макс %.0f мс | кодирование p95 %.0f, макс %.0f мс | "
                + "замирания >0,25 с: %d, >1 с: %d, худшее %.2f с | ошибок кодировщика %d | память до %.0f МБ",
            seconds, Double(frames) / span, Double(encodes.count) / span,
            Double(bytes) * 8 / 1_000_000 / span,
            at(lags, 0.5), at(lags, 0.95), lags.max() ?? 0,
            at(encodes, 0.95), encodes.max() ?? 0,
            beatsOverQuarter, beatsOverSecond, beatWorst, encoderErrors, memoryPeak)
    }

    private func at(_ values: [Double], _ share: Double) -> Double {
        guard !values.isEmpty else { return 0 }
        return values.sorted()[Int(Double(values.count - 1) * share)]
    }
}

final class Recorder {
    static let shared = Recorder()

    private let lock = NSLock()
    private var front = Numbers()
    private var back = Numbers()
    private var slice = Numbers()
    private var inBack = false
    private var file: FileHandle?
    private(set) var url: URL?
    private var started = 0.0
    private var lastBeat = 0.0
    private var encoderDown = false
    private var battery = "?"
    private var events: [String] = []
    private var pulse: DispatchSourceTimer?

    /// Seconds that go on while the process, or the phone, sleeps.
    private static func now() -> Double {
        Double(clock_gettime_nsec_np(CLOCK_MONOTONIC)) / 1_000_000_000
    }

    func begin() {
        lock.withLock {
            front = Numbers()
            back = Numbers()
            slice = Numbers()
            events = []
            encoderDown = false
            started = Self.now()
            lastBeat = started
            let name = "trial-\(Int(Date().timeIntervalSince1970)).txt"
            let to = URL.documentsDirectory.appending(path: name)
            FileManager.default.createFile(atPath: to.path, contents: nil)
            file = try? FileHandle(forWritingTo: to)
            url = to
        }
        event("система \(ProcessInfo.processInfo.operatingSystemVersionString), \(Self.model())")
        // Whoever signs the application again may drop it, and then the stream
        // ends in the background for a reason that is not the phone's.
        let modes = Bundle.main.object(forInfoDictionaryKey: "UIBackgroundModes") as? [String] ?? []
        event(modes.contains("screen-capture") ? "показ в фоне разрешён" : "ОШИБКА УСТАНОВКИ: показ в фоне не разрешён, замер не годится")
        // A queue of its own: a beat that comes late means that the process did
        // not run, not that an encode was slow.
        let timer = DispatchSource.makeTimerSource(queue: DispatchQueue(label: "pulse", qos: .userInteractive))
        timer.schedule(deadline: .now(), repeating: .milliseconds(100), leeway: .milliseconds(5))
        timer.setEventHandler { [weak self] in self?.beat() }
        timer.resume()
        pulse = timer
    }

    func end(_ why: String) {
        guard pulse != nil else { return }
        pulse?.cancel()
        pulse = nil
        event("конец: \(why)")
        let last = report()
        lock.withLock {
            write("\n" + last)
            try? file?.close()
            file = nil
        }
    }

    func moved(toBack: Bool) {
        lock.withLock { inBack = toBack }
        event(toBack ? "впереди другое приложение" : "приложение снова впереди")
    }

    func battery(_ text: String) { lock.withLock { battery = text } }

    func frame(lag: Double) {
        lock.withLock { count { $0.frames += 1; $0.lags.append(lag) } }
    }

    func encoded(milliseconds: Double, bytes: Int) {
        let back = lock.withLock {
            count { $0.encodes.append(milliseconds); $0.bytes += bytes }
            defer { encoderDown = false }
            return encoderDown
        }
        if back { event("кодировщик открыт заново и работает") }
    }

    func encoderFailed(_ what: String, _ status: OSStatus) {
        let first = lock.withLock {
            count { $0.encoderErrors += 1 }
            defer { encoderDown = true }
            return !encoderDown
        }
        // Every picture after it fails the same way; one line says it.
        if first { event("кодировщик отказал: \(what), код \(status)") }
    }

    func event(_ text: String) {
        lock.withLock {
            let line = "\(stamp()) \(inBack ? "[фон]" : "[впереди]") \(text)"
            events.append(line)
            write(line)
        }
    }

    func report() -> String {
        lock.withLock {
            """
            ВПЕРЕДИ: \(front.line)

            В ФОНЕ: \(back.line)

            СОБЫТИЯ:
            \(events.joined(separator: "\n"))
            """
        }
    }

    var backSeconds: Double { lock.withLock { back.seconds } }

    // Everything below is called with the lock held.

    private func count(_ change: (inout Numbers) -> Void) {
        change(&slice)
        if inBack { change(&back) } else { change(&front) }
    }

    private func stamp() -> String {
        let s = Int(Self.now() - started)
        return String(format: "%02d:%02d", s / 60, s % 60)
    }

    private func write(_ line: String) {
        try? file?.write(contentsOf: Data((line + "\n").utf8))
    }

    private func beat() {
        let memory = Self.footprint()
        lock.withLock {
            let now = Self.now()
            let gap = now - lastBeat
            lastBeat = now
            count {
                $0.seconds += gap
                $0.beatWorst = max($0.beatWorst, gap)
                if gap > 0.25 { $0.beatsOverQuarter += 1 }
                if gap > 1 { $0.beatsOverSecond += 1 }
                $0.memoryPeak = max($0.memoryPeak, memory)
            }
            if gap > 1 {
                let line = "\(stamp()) \(inBack ? "[фон]" : "[впереди]") процесс замирал на \(String(format: "%.2f", gap)) с"
                events.append(line)
                write(line)
            }
            if slice.seconds >= 10 {
                write("\(stamp()) \(inBack ? "[фон]" : "[впереди]") \(slice.line) | нагрев \(Self.heat()) | батарея \(battery)")
                slice = Numbers()
            }
        }
    }

    private static func heat() -> String {
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: "нет"
        case .fair: "слабый"
        case .serious: "сильный"
        case .critical: "предельный"
        @unknown default: "?"
        }
    }

    private static func model() -> String {
        var name = utsname()
        uname(&name)
        return withUnsafeBytes(of: &name.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
    }

    /// `phys_footprint` in megabytes: the number iOS holds a process to.
    private static func footprint() -> Double {
        var info = task_vm_info_data_t()
        var size = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
        let status = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(size)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &size)
            }
        }
        return status == KERN_SUCCESS ? Double(info.phys_footprint) / 1_048_576 : 0
    }
}
