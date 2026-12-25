// The session `crates/media/src/encode/macos_videotoolbox.rs` opens, with the
// same settings, and the one thing it does not do yet: a session that iOS has
// taken away is opened again with the next picture.
import Foundation
import VideoToolbox

final class Encoder {
    static let fps = 30
    static let bitsPerSecond = 8_000_000

    private var session: VTCompressionSession?
    private var width = 0
    private var height = 0
    private var last = CMTime.invalid

    /// Called on one queue only. Returns when the picture is encoded.
    func take(_ image: CVImageBuffer, at time: CMTime) {
        // iOS does not let an application ask for a frame rate, so the
        // pictures over it are dropped here, as the host would.
        if last.isValid, (time - last).seconds < 0.9 / Double(Self.fps) { return }
        last = time

        let (w, h) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image))
        if w != width || h != height {
            close()
            (width, height) = (w, h)
        }
        guard let session = session ?? open() else { return }

        let started = DispatchTime.now().uptimeNanoseconds
        var bytes = 0
        var result = noErr
        var status = VTCompressionSessionEncodeFrame(
            session, imageBuffer: image, presentationTimeStamp: time,
            duration: CMTime(value: 1, timescale: CMTimeScale(Self.fps)),
            frameProperties: nil, infoFlagsOut: nil
        ) { status, _, sample in
            result = status
            bytes = sample.map { CMSampleBufferGetTotalSampleSize($0) } ?? 0
        }
        if status == noErr {
            status = VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: time)
        }
        if status != noErr { return failed("кадр", status) }
        if result != noErr { return failed("ответ", result) }
        if bytes == 0 { return failed("пустой кадр", 0) }
        Recorder.shared.encoded(
            milliseconds: Double(DispatchTime.now().uptimeNanoseconds - started) / 1_000_000, bytes: bytes)
    }

    func close() {
        if let session { VTCompressionSessionInvalidate(session) }
        session = nil
    }

    #if targetEnvironment(simulator)
    /// What iOS is feared to do in the background, so that opening again is
    /// tried before a real phone does it.
    func invalidateBehindItsBack() {
        if let session { VTCompressionSessionInvalidate(session) }
    }
    #endif

    private func failed(_ what: String, _ status: OSStatus) {
        Recorder.shared.encoderFailed(what, status)
        close()
    }

    private func open() -> VTCompressionSession? {
        var made: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: nil, width: Int32(width), height: Int32(height),
            codecType: kCMVideoCodecType_H264, encoderSpecification: nil,
            imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &made)
        guard status == noErr, let made else {
            Recorder.shared.encoderFailed("открытие", status)
            return nil
        }
        let settings: [CFString: Any] = [
            kVTCompressionPropertyKey_RealTime: true,
            kVTCompressionPropertyKey_AllowFrameReordering: false,
            kVTCompressionPropertyKey_AverageBitRate: Self.bitsPerSecond,
            kVTCompressionPropertyKey_ProfileLevel: kVTProfileLevel_H264_Main_AutoLevel,
            kVTCompressionPropertyKey_ExpectedFrameRate: Self.fps,
            kVTCompressionPropertyKey_MaxKeyFrameInterval: Self.fps * 10,
        ]
        for (key, value) in settings {
            let status = VTSessionSetProperty(made, key: key, value: value as CFTypeRef)
            if status != noErr { Recorder.shared.event("кодировщик не взял \(key): \(status)") }
        }
        session = made
        return made
    }
}
