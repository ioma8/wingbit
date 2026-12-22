// macOS fallback for games that never load DirectDraw. Capture one explicitly
// selected window, without recording audio or the rest of the desktop.
import Foundation
import ScreenCaptureKit
import CoreImage

final class Feed: NSObject, SCStreamOutput, SCStreamDelegate {
    let path: URL
    let context = CIContext()
    let space = CGColorSpaceCreateDeviceRGB()
    init(_ url: URL) { path = url }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fputs("Capture stopped: \(error)\n", stderr)
        exit(1)
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer,
                of type: SCStreamOutputType) {
        guard type == .screen, sample.isValid, let buffer = sample.imageBuffer,
              let entries = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]], let info = entries.first,
              let status = info[SCStreamFrameInfo.status] as? Int,
              status == SCFrameStatus.complete.rawValue else { return }
        let image = CIImage(cvPixelBuffer: buffer)
        let w = CVPixelBufferGetWidth(buffer), h = CVPixelBufferGetHeight(buffer)
        var data = Data("RGSNAP1\0".utf8)
        for dimension in [w,h] {
            var word = UInt32(dimension).littleEndian
            withUnsafeBytes(of: &word) { data.append(contentsOf: $0) }
        }
        data.count = 16 + w*h*4
        data.withUnsafeMutableBytes { bytes in
            context.render(image, toBitmap: bytes.baseAddress!.advanced(by: 16),
                           rowBytes: w*4, bounds: image.extent, format: .RGBA8, colorSpace: space)
        }
        do { try data.write(to: path, options: .atomic) }
        catch { fputs("Writing snapshot: \(error)\n", stderr); exit(1) }
    }
}

@main struct WindowFeed {
    static func main() async throws {
        let windows = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true).windows
        let args = CommandLine.arguments
        if args.count == 2 && args[1] == "--list" {
            for w in windows where w.windowLayer >= 0 && w.frame.width >= 64 && w.frame.height >= 48 {
                print(w.windowID, w.owningApplication?.applicationName ?? "", w.title ?? "")
            }
            return
        }
        guard args.count == 3, let id = UInt32(args[1]),
              let window = windows.first(where: { $0.windowID == id }) else {
            fputs("Usage: window-feed --list | WINDOW_ID SNAP_PATH\n", stderr)
            exit(2)
        }
        let config = SCStreamConfiguration()
        let scale = min(1.0, 4096 / max(window.frame.width, window.frame.height))
        config.width = Int(window.frame.width * scale)
        config.height = Int(window.frame.height * scale)
        config.minimumFrameInterval = CMTime(value: 1, timescale: 60)
        config.showsCursor = false
        config.ignoreShadowsSingleWindow = true
        let feed = Feed(URL(fileURLWithPath: args[2]))
        let stream = SCStream(filter: SCContentFilter(desktopIndependentWindow: window),
                              configuration: config, delegate: feed)
        try stream.addStreamOutput(feed, type: .screen, sampleHandlerQueue: DispatchQueue(label: "frames"))
        try await stream.startCapture()
        defer { withExtendedLifetime((stream, feed)) {} }
        while true { try await Task.sleep(for: .seconds(60)) }
    }
}
