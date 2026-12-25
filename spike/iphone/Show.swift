// Does the path type-check and link for a phone whose oldest system is 16.4:
// the picker, then the stream.
import Foundation
import ScreenCaptureKit

@available(iOS 27.0, *)
final class Show: NSObject, SCContentSharingPickerObserver, SCStreamOutput, SCStreamDelegate {
    private var stream: SCStream?
    private let queue = DispatchQueue(label: "screen", qos: .userInteractive)

    func ask() {
        let picker = SCContentSharingPicker.shared
        picker.add(self)
        picker.isActive = true
        picker.present(using: .display)
    }

    func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {}

    func contentSharingPickerStartDidFailWithError(_ error: any Error) {}

    func contentSharingPicker(
        _ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for stream: SCStream?
    ) {
        let config = SCStreamConfiguration()
        config.width = 886
        config.height = 1920
        let stream = SCStream(filter: filter, configuration: config, delegate: self)
        try? stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        stream.startCapture { _ in }
        self.stream = stream
    }

    func stream(
        _ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType
    ) {
        _ = CMSampleBufferGetImageBuffer(buffer)
    }

    func stream(_ stream: SCStream, didStopWithError error: any Error) {}
}

@_cdecl("lumepeer_show")
public func show() -> Bool {
    if #available(iOS 27.0, *) {
        Show().ask()
        return true
    }
    return false
}
