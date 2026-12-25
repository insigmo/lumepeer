// The screen of the phone: the system's question, then the stream. The
// simulator has no ScreenCaptureKit, so there a made-up picture stands in.
import AVFoundation
import Combine

/// The longer side of the picture, as the recon measured it (ADR 0213).
private let longSide = 1920.0

#if targetEnvironment(simulator)

final class Screen: NSObject, ObservableObject {
    @Published private(set) var showing = false
    private let encoder = Encoder()
    private var timer: DispatchSourceTimer?

    func start(size _: CGSize) {
        Recorder.shared.begin()
        showing = true
        var made: CVPixelBuffer?
        CVPixelBufferCreate(
            nil, 886, 1920, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary, &made)
        guard let image = made else { return }
        var count = 0
        let timer = DispatchSource.makeTimerSource(queue: DispatchQueue(label: "screen"))
        timer.schedule(deadline: .now(), repeating: .milliseconds(16))
        timer.setEventHandler { [encoder] in
            count += 1
            CVPixelBufferLockBaseAddress(image, [])
            memset(CVPixelBufferGetBaseAddressOfPlane(image, 0), Int32(count % 200), 886 * 400)
            CVPixelBufferUnlockBaseAddress(image, [])
            if count == 300 { encoder.invalidateBehindItsBack() }
            Recorder.shared.frame(lag: 0)
            encoder.take(image, at: CMClockGetTime(CMClockGetHostTimeClock()))
        }
        timer.resume()
        self.timer = timer
    }

    func stop() {
        timer?.cancel()
        Recorder.shared.end("остановлено кнопкой")
        showing = false
    }
}

#else

import ScreenCaptureKit

final class Screen: NSObject, ObservableObject, SCContentSharingPickerObserver, SCStreamOutput, SCStreamDelegate {
    @Published private(set) var showing = false
    private let queue = DispatchQueue(label: "screen", qos: .userInteractive)
    private let encoder = Encoder()
    private var stream: SCStream?
    private var size = CGSize.zero
    private var described = false

    func start(size: CGSize) {
        self.size = size
        let picker = SCContentSharingPicker.shared
        picker.add(self)
        picker.isActive = true
        picker.present(using: .display)
    }

    func stop() {
        stream?.stopCapture { _ in }
        ended("остановлено кнопкой")
    }

    func contentSharingPicker(_: SCContentSharingPicker, didCancelFor _: SCStream?) {}

    func contentSharingPickerStartDidFailWithError(_ error: any Error) {
        Recorder.shared.begin()
        Recorder.shared.end("система не показала вопрос: \(describe(error))")
    }

    func contentSharingPicker(
        _: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for _: SCStream?
    ) {
        DispatchQueue.main.async { self.open(filter) }
    }

    private func open(_ filter: SCContentFilter) {
        guard stream == nil else { return }
        Recorder.shared.begin()
        described = false
        let config = SCStreamConfiguration()
        let scale = min(1, longSide / max(size.width, size.height))
        config.width = Int(size.width * scale / 2) * 2
        config.height = Int(size.height * scale / 2) * 2
        let stream = SCStream(filter: filter, configuration: config, delegate: self)
        do {
            try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        } catch {
            return Recorder.shared.end("поток не принял выход: \(describe(error))")
        }
        self.stream = stream
        showing = true
        stream.startCapture { error in
            if let error {
                self.ended("показ не начался: \(describe(error))")
            } else {
                Recorder.shared.event("показ начался, просили \(config.width)x\(config.height)")
            }
        }
    }

    func stream(_: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType) {
        // A buffer without a picture says that nothing on the screen changed.
        guard type == .screen, let image = CMSampleBufferGetImageBuffer(buffer) else { return }
        let time = CMSampleBufferGetPresentationTimeStamp(buffer)
        let lag = (CMClockGetTime(CMClockGetHostTimeClock()) - time).seconds * 1000
        if !described {
            described = true
            let format = withUnsafeBytes(of: CVPixelBufferGetPixelFormatType(image).bigEndian) {
                String(decoding: $0, as: UTF8.self)
            }
            Recorder.shared.event(
                "первый кадр \(CVPixelBufferGetWidth(image))x\(CVPixelBufferGetHeight(image)), "
                    + "формат \(format), отставание \(Int(lag)) мс")
        }
        Recorder.shared.frame(lag: lag)
        encoder.take(image, at: time)
    }

    func stream(_: SCStream, didStopWithError error: any Error) {
        ended("поток остановлен системой: \(describe(error))")
    }

    private func ended(_ why: String) {
        DispatchQueue.main.async {
            guard self.stream != nil else { return }
            self.stream = nil
            self.showing = false
            Recorder.shared.end(why)
            self.queue.async { self.encoder.close() }
        }
    }
}

private func describe(_ error: any Error) -> String {
    let error = error as NSError
    return "\(error.domain) \(error.code), \(error.localizedDescription)"
}

#endif
