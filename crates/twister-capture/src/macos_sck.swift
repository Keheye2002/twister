import CoreGraphics
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

// Twister native macOS ScreenCaptureKit helper.
// Modes:
//   --list
//   --display <index> --width <w> --height <h> --fps <fps>
// Outputs raw NV12 frames (Y plane W*H + UV plane W*H/2) to stdout for FFmpeg VideoToolbox ingest.

struct DisplayEntry: Codable {
    let index: Int
    let displayId: UInt32
    let width: Int
    let height: Int
    let name: String
}

struct ListOutput: Codable {
    let hasPermission: Bool
    let displays: [DisplayEntry]
}

final class FramePump: NSObject, SCStreamOutput, SCStreamDelegate {
    let width: Int
    let height: Int
    let fps: Int
    let frameSize: Int
    private let lock = NSLock()
    private var latestFrame: Data?
    private var timer: DispatchSourceTimer?
    private let writeQueue = DispatchQueue(label: "twister.sck.writer")
    private var stopped = false

    init(width: Int, height: Int, fps: Int) {
        self.width = width
        self.height = height
        self.fps = max(10, min(120, fps))
        self.frameSize = width * height * 3 / 2
        super.init()
    }

    func startHeartbeat() {
        let t = DispatchSource.makeTimerSource(queue: writeQueue)
        let intervalNs = UInt64(1_000_000_000 / fps)
        t.schedule(deadline: .now(), repeating: .nanoseconds(Int(intervalNs)))
        t.setEventHandler { [weak self] in
            self?.emitLatestFrame()
        }
        t.resume()
        self.timer = t
    }

    func stop() {
        lock.lock()
        stopped = true
        lock.unlock()
        timer?.cancel()
        timer = nil
    }

    private func emitLatestFrame() {
        lock.lock()
        let isStopped = stopped
        let frame = latestFrame
        lock.unlock()

        if isStopped { return }
        guard let data = frame, data.count == frameSize else { return }

        data.withUnsafeBytes { rawBuf in
            guard let base = rawBuf.baseAddress else { return }
            var written = 0
            while written < data.count {
                let n = Darwin.write(STDOUT_FILENO, base.advanced(by: written), data.count - written)
                if n <= 0 {
                    // Downstream pipe (ffmpeg) closed; exit cleanly
                    Darwin._exit(0)
                }
                written += n
            }
        }
    }

    func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard type == .screen else { return }
        guard let imageBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }

        CVPixelBufferLockBaseAddress(imageBuffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(imageBuffer, .readOnly) }

        let planeCount = CVPixelBufferGetPlaneCount(imageBuffer)
        guard planeCount >= 2 else { return }

        let yWidth = CVPixelBufferGetWidthOfPlane(imageBuffer, 0)
        let yHeight = CVPixelBufferGetHeightOfPlane(imageBuffer, 0)
        let yStride = CVPixelBufferGetBytesPerRowOfPlane(imageBuffer, 0)
        guard let yBase = CVPixelBufferGetBaseAddressOfPlane(imageBuffer, 0) else { return }

        let uvWidth = CVPixelBufferGetWidthOfPlane(imageBuffer, 1)
        let uvHeight = CVPixelBufferGetHeightOfPlane(imageBuffer, 1)
        let uvStride = CVPixelBufferGetBytesPerRowOfPlane(imageBuffer, 1)
        guard let uvBase = CVPixelBufferGetBaseAddressOfPlane(imageBuffer, 1) else { return }

        if yWidth != width || yHeight != height { return }

        var out = Data(count: frameSize)
        out.withUnsafeMutableBytes { dstRaw in
            guard let dst = dstRaw.baseAddress else { return }
            // Copy Y plane row by row (strips stride padding)
            for row in 0..<yHeight {
                memcpy(dst.advanced(by: row * width), yBase.advanced(by: row * yStride), width)
            }
            // Copy interleaved UV plane row by row (2 bytes per chroma sample -> uvWidth * 2 == width)
            let uvOffset = width * height
            let uvRowBytes = min(width, uvWidth * 2)
            let copyUvRows = min(height / 2, uvHeight)
            for row in 0..<copyUvRows {
                memcpy(
                    dst.advanced(by: uvOffset + row * width),
                    uvBase.advanced(by: row * uvStride),
                    uvRowBytes
                )
            }
        }

        lock.lock()
        latestFrame = out
        lock.unlock()
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fputs("ScreenCaptureKit stream stopped: \(error.localizedDescription)\n", stderr)
        Darwin._exit(1)
    }
}

func argValue(_ flag: String, default def: String) -> String {
    let args = CommandLine.arguments
    if let idx = args.firstIndex(of: flag), idx + 1 < args.count {
        return args[idx + 1]
    }
    return def
}

// Ignore SIGPIPE so closed ffmpeg pipe terminates gracefully via write() <= 0
signal(SIGPIPE, SIG_IGN)
signal(SIGTERM) { _ in Darwin._exit(0) }
signal(SIGINT) { _ in Darwin._exit(0) }

let isList = CommandLine.arguments.contains("--list")
let semaphore = DispatchSemaphore(value: 0)

Task {
    do {
        let hasPerm = CGPreflightScreenCaptureAccess()
        if isList {
            var entries: [DisplayEntry] = []
            if hasPerm {
                if let content = try? await SCShareableContent.excludingDesktopWindows(
                    false,
                    onScreenWindowsOnly: true
                ) {
                    for (idx, d) in content.displays.enumerated() {
                        entries.append(
                            DisplayEntry(
                                index: idx,
                                displayId: d.displayID,
                                width: d.width,
                                height: d.height,
                                name: "屏幕 \(idx + 1) (\(d.width)×\(d.height))"
                            )
                        )
                    }
                }
            } else {
                // Fallback display list via CGGetActiveDisplayList without prompting during listing
                var displayIds = [CGDirectDisplayID](repeating: 0, count: 16)
                var count: UInt32 = 0
                if CGGetActiveDisplayList(16, &displayIds, &count) == .success {
                    for idx in 0..<Int(count) {
                        let did = displayIds[idx]
                        let w = CGDisplayPixelsWide(did)
                        let h = CGDisplayPixelsHigh(did)
                        entries.append(
                            DisplayEntry(
                                index: idx,
                                displayId: did,
                                width: w,
                                height: h,
                                name: "屏幕 \(idx + 1) (\(w)×\(h))"
                            )
                        )
                    }
                }
            }
            let payload = ListOutput(hasPermission: hasPerm, displays: entries)
            let data = try JSONEncoder().encode(payload)
            if let str = String(data: data, encoding: .utf8) {
                print(str)
            }
            semaphore.signal()
            return
        }

        if !hasPerm {
            // Trigger native macOS permission dialog
            _ = CGRequestScreenCaptureAccess()
            fputs("ERROR: 尚未授予 macOS 屏幕录制权限。请在 系统设置 -> 隐私与安全性 -> 录屏与系统录音 中勾选 Twister 或 终端，然后重新开播。\n", stderr)
            Darwin._exit(2)
        }

        let displayIdx = Int(argValue("--display", default: "0")) ?? 0
        let reqWidth = max(320, (Int(argValue("--width", default: "1920")) ?? 1920) & ~1)
        let reqHeight = max(240, (Int(argValue("--height", default: "1080")) ?? 1080) & ~1)
        let reqFps = max(15, min(120, Int(argValue("--fps", default: "60")) ?? 60))

        let content = try await SCShareableContent.excludingDesktopWindows(
            false,
            onScreenWindowsOnly: true
        )
        guard !content.displays.isEmpty else {
            fputs("ERROR: 未找到可用显示器\n", stderr)
            Darwin._exit(3)
        }
        let chosen = content.displays[min(max(0, displayIdx), content.displays.count - 1)]

        // Maintain aspect ratio within reqWidth x reqHeight, even dimensions for NV12
        let srcW = Double(chosen.width)
        let srcH = Double(chosen.height)
        let scale = min(Double(reqWidth) / srcW, Double(reqHeight) / srcH, 1.0)
        let outW = max(320, Int((srcW * scale).rounded()) & ~1)
        let outH = max(240, Int((srcH * scale).rounded()) & ~1)

        // Emit resolved dimensions on stderr so parent knows exact frame geometry
        fputs("TWISTER_SCK_GEOMETRY \(outW)x\(outH)\n", stderr)
        fflush(stderr)

        let filter = SCContentFilter(display: chosen, excludingWindows: [])
        let config = SCStreamConfiguration()
        config.width = outW
        config.height = outH
        config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(reqFps))
        config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        config.showsCursor = true
        config.queueDepth = 4

        let pump = FramePump(width: outW, height: outH, fps: reqFps)
        let captureQueue = DispatchQueue(label: "twister.sck.capture", qos: .userInteractive)
        let stream = SCStream(filter: filter, configuration: config, delegate: pump)
        try stream.addStreamOutput(pump, type: .screen, sampleHandlerQueue: captureQueue)
        try await stream.startCapture()
        pump.startHeartbeat()

        // Keep process alive until killed or pipe closes
        while true {
            try await Task.sleep(nanoseconds: 60_000_000_000)
        }
    } catch {
        fputs("ERROR: ScreenCaptureKit 启动失败: \(error.localizedDescription)\n", stderr)
        Darwin._exit(1)
    }
}

semaphore.wait()
