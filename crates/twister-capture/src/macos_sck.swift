import CoreGraphics
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

// Twister native macOS ScreenCaptureKit helper.
// Modes:
//   --list
//   --display <index> --width <w> --height <h> --fps <fps>
// Waits for the first actual CVPixelBuffer, emits:
//   TWISTER_SCK_GEOMETRY <nv12|bgra> <width>x<height>
// on stderr, then streams raw frames continuously to stdout for FFmpeg VideoToolbox ingest.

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
    let fps: Int
    private let lock = NSLock()
    private var announced = false
    private var expectedPixFmt: String = ""
    private var expectedWidth: Int = 0
    private var expectedHeight: Int = 0
    private var latestFrame: Data?
    private var timer: DispatchSourceTimer?
    private let writeQueue = DispatchQueue(label: "twister.sck.writer")
    private var stopped = false

    init(fps: Int) {
        self.fps = max(10, min(120, fps))
        super.init()
    }

    private func startHeartbeatLocked() {
        if timer != nil { return }
        let t = DispatchSource.makeTimerSource(queue: writeQueue)
        let intervalNs = UInt64(1_000_000_000 / fps)
        t.schedule(deadline: .now(), repeating: .nanoseconds(Int(intervalNs)))
        t.setEventHandler { [weak self] in
            self?.emitLatestFrame()
        }
        t.resume()
        self.timer = t
    }

    private func emitLatestFrame() {
        lock.lock()
        let isStopped = stopped
        let frame = latestFrame
        lock.unlock()

        if isStopped { return }
        guard let data = frame, !data.isEmpty else { return }

        data.withUnsafeBytes { rawBuf in
            guard let base = rawBuf.baseAddress else { return }
            var written = 0
            while written < data.count {
                let n = Darwin.write(STDOUT_FILENO, base.advanced(by: written), data.count - written)
                if n <= 0 {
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
        let pixFmt: String
        let outW: Int
        let outH: Int
        let outData: Data

        if planeCount >= 2 {
            // Bi-planar NV12 (420v / 420f)
            let yW = CVPixelBufferGetWidthOfPlane(imageBuffer, 0)
            let yH = CVPixelBufferGetHeightOfPlane(imageBuffer, 0)
            let yStride = CVPixelBufferGetBytesPerRowOfPlane(imageBuffer, 0)
            guard let yBase = CVPixelBufferGetBaseAddressOfPlane(imageBuffer, 0) else { return }

            let uvW = CVPixelBufferGetWidthOfPlane(imageBuffer, 1)
            let uvH = CVPixelBufferGetHeightOfPlane(imageBuffer, 1)
            let uvStride = CVPixelBufferGetBytesPerRowOfPlane(imageBuffer, 1)
            guard let uvBase = CVPixelBufferGetBaseAddressOfPlane(imageBuffer, 1) else { return }

            // Ensure even dimensions for NV12 rawvideo
            outW = yW & ~1
            outH = yH & ~1
            if outW < 16 || outH < 16 { return }
            pixFmt = "nv12"

            let frameBytes = outW * outH * 3 / 2
            var buf = Data(count: frameBytes)
            buf.withUnsafeMutableBytes { dstRaw in
                guard let dst = dstRaw.baseAddress else { return }
                for row in 0..<outH {
                    memcpy(dst.advanced(by: row * outW), yBase.advanced(by: row * yStride), outW)
                }
                let uvOffset = outW * outH
                let uvRowBytes = min(outW, uvW * 2)
                let uvRows = min(outH / 2, uvH)
                for row in 0..<uvRows {
                    memcpy(
                        dst.advanced(by: uvOffset + row * outW),
                        uvBase.advanced(by: row * uvStride),
                        uvRowBytes
                    )
                }
            }
            outData = buf
        } else {
            // Packed BGRA fallback
            let w = CVPixelBufferGetWidth(imageBuffer)
            let h = CVPixelBufferGetHeight(imageBuffer)
            let stride = CVPixelBufferGetBytesPerRow(imageBuffer)
            guard let base = CVPixelBufferGetBaseAddress(imageBuffer) else { return }

            outW = w & ~1
            outH = h & ~1
            if outW < 16 || outH < 16 { return }
            pixFmt = "bgra"

            let rowBytes = outW * 4
            var buf = Data(count: rowBytes * outH)
            buf.withUnsafeMutableBytes { dstRaw in
                guard let dst = dstRaw.baseAddress else { return }
                for row in 0..<outH {
                    memcpy(dst.advanced(by: row * rowBytes), base.advanced(by: row * stride), rowBytes)
                }
            }
            outData = buf
        }

        lock.lock()
        if !announced {
            announced = true
            expectedPixFmt = pixFmt
            expectedWidth = outW
            expectedHeight = outH
            latestFrame = outData
            fputs("TWISTER_SCK_GEOMETRY \(pixFmt) \(outW)x\(outH)\n", stderr)
            fflush(stderr)
            startHeartbeatLocked()
        } else if pixFmt == expectedPixFmt && outW == expectedWidth && outH == expectedHeight {
            latestFrame = outData
        }
        lock.unlock()
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fputs("ERROR: ScreenCaptureKit stream stopped: \(error.localizedDescription)\n", stderr)
        fflush(stderr)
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

// Ignore SIGPIPE so closed ffmpeg pipe terminates cleanly
signal(SIGPIPE, SIG_IGN)
signal(SIGTERM) { _ in Darwin._exit(0) }
signal(SIGINT) { _ in Darwin._exit(0) }

// Fast synchronous --list mode (never blocks on RunLoop or triggers permission dialog)
if CommandLine.arguments.contains("--list") {
    let hasPerm = CGPreflightScreenCaptureAccess()
    var entries: [DisplayEntry] = []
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
    let payload = ListOutput(hasPermission: hasPerm, displays: entries)
    if let data = try? JSONEncoder().encode(payload),
       let str = String(data: data, encoding: .utf8)
    {
        print(str)
        fflush(stdout)
    }
    Darwin._exit(0)
}

// Keep strong references alive for the duration of dispatchMain()
var activeStream: SCStream?
var activePump: FramePump?

Task {
    do {
        if !CGPreflightScreenCaptureAccess() {
            _ = CGRequestScreenCaptureAccess()
            fputs("ERROR: 尚未授予 macOS 屏幕录制权限。请在 系统设置 -> 隐私与安全性 -> 录屏与系统录音 中勾选 Twister 或 终端，然后重启应用。\n", stderr)
            fflush(stderr)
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
            fflush(stderr)
            Darwin._exit(3)
        }
        let chosen = content.displays[min(max(0, displayIdx), content.displays.count - 1)]

        let srcW = Double(chosen.width)
        let srcH = Double(chosen.height)
        let scale = min(Double(reqWidth) / srcW, Double(reqHeight) / srcH, 1.0)
        let outW = max(320, Int((srcW * scale).rounded()) & ~1)
        let outH = max(240, Int((srcH * scale).rounded()) & ~1)

        let filter = SCContentFilter(display: chosen, excludingWindows: [])
        let config = SCStreamConfiguration()
        config.width = outW
        config.height = outH
        config.scalesToFit = true
        config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(reqFps))
        config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        config.showsCursor = true
        config.queueDepth = 4

        let pump = FramePump(fps: reqFps)
        let captureQueue = DispatchQueue(label: "twister.sck.capture", qos: .userInteractive)
        let stream = SCStream(filter: filter, configuration: config, delegate: pump)
        try stream.addStreamOutput(pump, type: .screen, sampleHandlerQueue: captureQueue)
        activePump = pump
        activeStream = stream

        try await stream.startCapture()
    } catch {
        fputs("ERROR: ScreenCaptureKit 启动失败: \(error.localizedDescription)\n", stderr)
        fflush(stderr)
        Darwin._exit(1)
    }
}

// Run the main dispatch queue so macOS ScreenCaptureKit / CoreGraphics callbacks never deadlock
dispatchMain()
