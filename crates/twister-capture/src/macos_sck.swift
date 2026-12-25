import AudioToolbox
import CoreGraphics
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit
import VideoToolbox

// Twister v0.2 Native macOS Zero-FFmpeg Capture & Hardware Encode Engine
// Uses Apple first-party frameworks only:
//   - ScreenCaptureKit (Screen / Individual Window / Native System Audio)
//   - VideoToolbox (Hardware H.264 Baseline -> RFC 6184 RTP over localhost UDP)
//   - AudioToolbox (Native 48kHz Stereo Opus -> RFC 7587 RTP over localhost UDP)
//
// Modes:
//   --list
//   --display <index> [--window <windowID>] [--test-pattern]
//   --width <w> --height <h> --fps <fps> --bitrate <kbps>
//   --video-port <udp_port> [--audio-port <udp_port>] [--system-audio]

struct DisplayEntry: Codable {
    let index: Int
    let displayId: UInt32
    let width: Int
    let height: Int
    let name: String
}

struct WindowEntry: Codable {
    let windowId: UInt32
    let appName: String
    let title: String
    let width: Int
    let height: Int
    let name: String
}

struct ListOutput: Codable {
    let hasPermission: Bool
    let displays: [DisplayEntry]
    let windows: [WindowEntry]
}

// MARK: - Lightweight Localhost UDP RTP Sender

final class UdpRtpSender {
    private let fd: Int32
    private var addr: sockaddr_in
    private let payloadType: UInt8
    private let ssrc: UInt32
    private var seq: UInt16 = UInt16.random(in: 1000...50000)

    init(port: UInt16, payloadType: UInt8, ssrc: UInt32) {
        self.payloadType = payloadType
        self.ssrc = ssrc
        self.fd = socket(AF_INET, SOCK_DGRAM, 0)
        var sin = sockaddr_in()
        sin.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        sin.sin_family = sa_family_t(AF_INET)
        sin.sin_port = port.bigEndian
        sin.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        self.addr = sin
    }

    deinit {
        if fd >= 0 {
            close(fd)
        }
    }

    func sendPacket(timestamp: UInt32, marker: Bool, payload: UnsafeRawPointer, length: Int) {
        guard fd >= 0, length > 0 else { return }
        var packet = [UInt8](repeating: 0, count: 12 + length)
        packet[0] = 0x80
        packet[1] = (marker ? 0x80 : 0x00) | (payloadType & 0x7F)
        let curSeq = seq
        seq = seq &+ 1
        packet[2] = UInt8((curSeq >> 8) & 0xFF)
        packet[3] = UInt8(curSeq & 0xFF)
        packet[4] = UInt8((timestamp >> 24) & 0xFF)
        packet[5] = UInt8((timestamp >> 16) & 0xFF)
        packet[6] = UInt8((timestamp >> 8) & 0xFF)
        packet[7] = UInt8(timestamp & 0xFF)
        packet[8] = UInt8((ssrc >> 24) & 0xFF)
        packet[9] = UInt8((ssrc >> 16) & 0xFF)
        packet[10] = UInt8((ssrc >> 8) & 0xFF)
        packet[11] = UInt8(ssrc & 0xFF)

        packet.withUnsafeMutableBytes { dstRaw in
            guard let dst = dstRaw.baseAddress else { return }
            memcpy(dst.advanced(by: 12), payload, length)
            withUnsafePointer(to: &addr) { addrPtr in
                addrPtr.withMemoryRebound(to: sockaddr.self, capacity: 1) { saPtr in
                    _ = sendto(fd, dst, 12 + length, 0, saPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
                }
            }
        }
    }

    /// RFC 6184 H.264 NAL packetization (Single NAL or FU-A fragmentation <= 1200 bytes)
    func sendH264Nal(_ nal: UnsafePointer<UInt8>, count: Int, timestamp: UInt32, isLastNal: Bool) {
        guard count > 0 else { return }
        let maxPayload = 1200
        if count <= maxPayload {
            sendPacket(timestamp: timestamp, marker: isLastNal, payload: nal, length: count)
            return
        }

        let header = nal[0]
        let nalType = header & 0x1F
        let fuIndicator = (header & 0xE0) | 28 // FU-A
        let maxChunk = maxPayload - 2
        var offset = 1
        var chunkBuf = [UInt8](repeating: 0, count: maxPayload)

        while offset < count {
            let remaining = count - offset
            let chunkLen = min(maxChunk, remaining)
            let isFirst = (offset == 1)
            let isLastChunk = (offset + chunkLen >= count)

            var fuHeader = nalType
            if isFirst { fuHeader |= 0x80 }
            if isLastChunk { fuHeader |= 0x40 }

            chunkBuf[0] = fuIndicator
            chunkBuf[1] = fuHeader
            chunkBuf.withUnsafeMutableBytes { bufRaw in
                guard let dst = bufRaw.baseAddress else { return }
                memcpy(dst.advanced(by: 2), nal.advanced(by: offset), chunkLen)
                sendPacket(
                    timestamp: timestamp,
                    marker: isLastNal && isLastChunk,
                    payload: dst,
                    length: 2 + chunkLen
                )
            }
            offset += chunkLen
        }
    }
}

// MARK: - Native VideoToolbox H.264 Hardware Encoder

final class H264RtpEncoder {
    private var session: VTCompressionSession?
    private let rtp: UdpRtpSender
    private let fps: Int
    private let bitrateBps: Int
    private var currentWidth: Int = 0
    private var currentHeight: Int = 0
    private var frameIndex: UInt64 = 0
    private let lock = NSLock()
    private var startTimeNs: UInt64 = DispatchTime.now().uptimeNanoseconds

    init(videoPort: UInt16, fps: Int, bitrateKbps: Int) {
        self.rtp = UdpRtpSender(port: videoPort, payloadType: 96, ssrc: 11111111)
        self.fps = max(15, min(120, fps))
        self.bitrateBps = max(500, min(30000, bitrateKbps)) * 1000
    }

    deinit {
        if let s = session {
            VTCompressionSessionInvalidate(s)
        }
    }

    private func ensureSession(width: Int, height: Int) -> VTCompressionSession? {
        if let s = session, currentWidth == width, currentHeight == height {
            return s
        }
        if let old = session {
            VTCompressionSessionInvalidate(old)
            session = nil
        }

        var newSession: VTCompressionSession?
        let refcon = Unmanaged.passUnretained(self).toOpaque()
        let status = VTCompressionSessionCreate(
            allocator: nil,
            width: Int32(width),
            height: Int32(height),
            codecType: kCMVideoCodecType_H264,
            encoderSpecification: nil,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: { outputCallbackRefCon, _, status, _, sampleBuffer in
                guard status == noErr, let ref = outputCallbackRefCon, let sb = sampleBuffer else {
                    return
                }
                let enc = Unmanaged<H264RtpEncoder>.fromOpaque(ref).takeUnretainedValue()
                enc.handleEncodedSample(sb)
            },
            refcon: refcon,
            compressionSessionOut: &newSession
        )

        guard status == noErr, let s = newSession else {
            fputs("ERROR: VTCompressionSessionCreate failed (\(status))\n", stderr)
            fflush(stderr)
            return nil
        }

        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(
            s,
            key: kVTCompressionPropertyKey_ProfileLevel,
            value: kVTProfileLevel_H264_Baseline_AutoLevel
        )
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: fps as CFNumber)
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, value: 1.0 as CFNumber)
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: fps as CFNumber)
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_AverageBitRate, value: bitrateBps as CFNumber)
        let bytesPerSec = bitrateBps / 8
        let limits: [NSNumber] = [NSNumber(value: bytesPerSec * 3 / 2), NSNumber(value: 1)]
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_DataRateLimits, value: limits as CFArray)

        VTCompressionSessionPrepareToEncodeFrames(s)
        session = s
        currentWidth = width
        currentHeight = height
        fputs("TWISTER_NATIVE_READY \(width)x\(height)\n", stderr)
        fflush(stderr)
        return s
    }

    func encode(pixelBuffer: CVPixelBuffer, forceKeyFrame: Bool = false) {
        lock.lock()
        defer { lock.unlock() }

        let w = CVPixelBufferGetWidth(pixelBuffer) & ~1
        let h = CVPixelBufferGetHeight(pixelBuffer) & ~1
        guard w >= 64, h >= 64, let s = ensureSession(width: w, height: h) else { return }

        let nowNs = DispatchTime.now().uptimeNanoseconds
        let elapsedSec = Double(nowNs &- startTimeNs) / 1_000_000_000.0
        let pts = CMTime(seconds: elapsedSec, preferredTimescale: 90000)
        let duration = CMTime(value: Int64(90000 / fps), timescale: 90000)

        let shouldForceKey = forceKeyFrame || (frameIndex % UInt64(fps) == 0)
        frameIndex &+= 1

        let frameProps: CFDictionary? = shouldForceKey
            ? ([kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue] as CFDictionary)
            : nil

        VTCompressionSessionEncodeFrame(
            s,
            imageBuffer: pixelBuffer,
            presentationTimeStamp: pts,
            duration: duration,
            frameProperties: frameProps,
            sourceFrameRefcon: nil,
            infoFlagsOut: nil
        )
    }

    private func handleEncodedSample(_ sampleBuffer: CMSampleBuffer) {
        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let rtpTimestamp: UInt32
        if pts.isValid && pts.timescale > 0 {
            let scaled = CMTimeConvertScale(pts, timescale: 90000, method: .default)
            rtpTimestamp = UInt32(truncatingIfNeeded: scaled.value)
        } else {
            rtpTimestamp = UInt32(truncatingIfNeeded: frameIndex * UInt64(90000 / fps))
        }

        // Check if sync (keyframe)
        var isKeyFrame = true
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]],
           let first = attachments.first,
           let notSync = first[kCMSampleAttachmentKey_NotSync] as? Bool
        {
            isKeyFrame = !notSync
        }

        var nalHeaderLen: Int32 = 4
        if let fmt = CMSampleBufferGetFormatDescription(sampleBuffer) {
            if isKeyFrame {
                var paramCount = 0
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmt,
                    parameterSetIndex: 0,
                    parameterSetPointerOut: nil,
                    parameterSetSizeOut: nil,
                    parameterSetCountOut: &paramCount,
                    nalUnitHeaderLengthOut: &nalHeaderLen
                )
                for idx in 0..<paramCount {
                    var ptr: UnsafePointer<UInt8>?
                    var size = 0
                    let st = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fmt,
                        parameterSetIndex: idx,
                        parameterSetPointerOut: &ptr,
                        parameterSetSizeOut: &size,
                        parameterSetCountOut: nil,
                        nalUnitHeaderLengthOut: nil
                    )
                    if st == noErr, let p = ptr, size > 0 {
                        rtp.sendH264Nal(p, count: size, timestamp: rtpTimestamp, isLastNal: false)
                    }
                }
            } else {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmt,
                    parameterSetIndex: 0,
                    parameterSetPointerOut: nil,
                    parameterSetSizeOut: nil,
                    parameterSetCountOut: nil,
                    nalUnitHeaderLengthOut: &nalHeaderLen
                )
            }
        }

        guard let blockBuffer = CMSampleBufferGetDataBuffer(sampleBuffer) else { return }
        var totalLen = 0
        var dataPtr: UnsafeMutablePointer<Int8>?
        let status = CMBlockBufferGetDataPointer(
            blockBuffer,
            atOffset: 0,
            lengthAtOffsetOut: nil,
            totalLengthOut: &totalLen,
            dataPointerOut: &dataPtr
        )
        guard status == kCMBlockBufferNoErr, let rawPtr = dataPtr, totalLen > 0 else { return }

        let u8Ptr = UnsafeRawPointer(rawPtr).assumingMemoryBound(to: UInt8.self)
        let hdrLen = max(1, Int(nalHeaderLen))

        // First collect NAL slices so we can mark only the final NAL with RTP marker=true
        var nals: [(offset: Int, length: Int)] = []
        var offset = 0
        while offset + hdrLen <= totalLen {
            var nalLen = 0
            for i in 0..<hdrLen {
                nalLen = (nalLen << 8) | Int(u8Ptr[offset + i])
            }
            offset += hdrLen
            if nalLen <= 0 || offset + nalLen > totalLen { break }
            let nalType = u8Ptr[offset] & 0x1F
            // Skip AUD (9) and filler (12)
            if nalType != 9 && nalType != 12 {
                nals.append((offset, nalLen))
            }
            offset += nalLen
        }

        for (idx, item) in nals.enumerated() {
            let isLast = (idx == nals.count - 1)
            rtp.sendH264Nal(
                u8Ptr.advanced(by: item.offset),
                count: item.length,
                timestamp: rtpTimestamp,
                isLastNal: isLast
            )
        }
    }
}

// MARK: - Native AudioToolbox 48kHz Stereo Opus RTP Encoder

final class OpusRtpEncoder {
    private var converter: AudioConverterRef?
    private let rtp: UdpRtpSender
    private var pcmQueue: [Float] = []
    private var outBuffer = [UInt8](repeating: 0, count: 4000)
    private var rtpTimestamp: UInt32 = 0
    private let lock = NSLock()
    private let frameSamples = 960 // 20ms @ 48kHz

    init?(audioPort: UInt16, bitrateBps: UInt32 = 128000) {
        self.rtp = UdpRtpSender(port: audioPort, payloadType: 111, ssrc: 22222222)
        var inDesc = AudioStreamBasicDescription(
            mSampleRate: 48000,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 8,
            mFramesPerPacket: 1,
            mBytesPerFrame: 8,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 32,
            mReserved: 0
        )
        var outDesc = AudioStreamBasicDescription(
            mSampleRate: 48000,
            mFormatID: kAudioFormatOpus,
            mFormatFlags: 0,
            mBytesPerPacket: 0,
            mFramesPerPacket: 960,
            mBytesPerFrame: 0,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 0,
            mReserved: 0
        )
        var conv: AudioConverterRef?
        let st = AudioConverterNew(&inDesc, &outDesc, &conv)
        guard st == noErr, let c = conv else {
            fputs("WARN: AudioConverterNew(Opus) failed (\(st)), continuing without audio\n", stderr)
            fflush(stderr)
            return nil
        }
        var br = bitrateBps
        AudioConverterSetProperty(c, kAudioConverterEncodeBitRate, UInt32(MemoryLayout<UInt32>.size), &br)
        self.converter = c
    }

    deinit {
        if let c = converter {
            AudioConverterDispose(c)
        }
    }

    func pushInterleavedStereoFloat(_ samples: [Float]) {
        lock.lock()
        defer { lock.unlock() }
        pcmQueue.append(contentsOf: samples)
        drainAndEncodeLocked()
    }

    func pushSampleBuffer(_ sampleBuffer: CMSampleBuffer) {
        guard let fmt = CMSampleBufferGetFormatDescription(sampleBuffer),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(fmt)
        else { return }

        let asbd = asbdPtr.pointee
        let numFrames = CMSampleBufferGetNumSamples(sampleBuffer)
        guard numFrames > 0 else { return }

        let isNonInterleaved = (asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0
        let channels = max(1, Int(asbd.mChannelsPerFrame))
        let isFloat = (asbd.mFormatFlags & kAudioFormatFlagIsFloat) != 0
        guard isFloat else { return }

        var blockBuf: CMBlockBuffer?
        let listSize = MemoryLayout<AudioBufferList>.size + max(0, channels - 1) * MemoryLayout<AudioBuffer>.size
        let rawList = UnsafeMutableRawPointer.allocate(byteCount: listSize, alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { rawList.deallocate() }
        let ablPtr = rawList.assumingMemoryBound(to: AudioBufferList.self)

        let st = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: nil,
            bufferListOut: ablPtr,
            bufferListSize: listSize,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &blockBuf
        )
        guard st == noErr else { return }

        let buffers = UnsafeMutableAudioBufferListPointer(ablPtr)
        var interleaved = [Float](repeating: 0, count: numFrames * 2)

        if isNonInterleaved {
            guard let leftData = buffers.first?.mData?.assumingMemoryBound(to: Float.self) else { return }
            let rightData = (buffers.count >= 2 ? buffers[1].mData : buffers[0].mData)?
                .assumingMemoryBound(to: Float.self) ?? leftData
            for i in 0..<numFrames {
                interleaved[i * 2] = leftData[i]
                interleaved[i * 2 + 1] = rightData[i]
            }
        } else {
            guard let ptr = buffers.first?.mData?.assumingMemoryBound(to: Float.self) else { return }
            if channels >= 2 {
                for i in 0..<numFrames {
                    interleaved[i * 2] = ptr[i * channels]
                    interleaved[i * 2 + 1] = ptr[i * channels + 1]
                }
            } else {
                for i in 0..<numFrames {
                    let v = ptr[i]
                    interleaved[i * 2] = v
                    interleaved[i * 2 + 1] = v
                }
            }
        }

        lock.lock()
        pcmQueue.append(contentsOf: interleaved)
        drainAndEncodeLocked()
        lock.unlock()
    }

    private func drainAndEncodeLocked() {
        guard let conv = converter else { return }
        let chunkFloats = frameSamples * 2
        while pcmQueue.count >= chunkFloats {
            var chunk = Array(pcmQueue[0..<chunkFloats])
            pcmQueue.removeFirst(chunkFloats)

            var pktCount: UInt32 = 1
            var pktDesc = AudioStreamPacketDescription()
            let encodeStatus = chunk.withUnsafeMutableBytes { pcmPtr in
                outBuffer.withUnsafeMutableBytes { outPtr in
                    var abl = AudioBufferList(
                        mNumberBuffers: 1,
                        mBuffers: AudioBuffer(
                            mNumberChannels: 2,
                            mDataByteSize: UInt32(outPtr.count),
                            mData: outPtr.baseAddress
                        )
                    )
                    var ctx = (pcmPtr.baseAddress!, UInt32(pcmPtr.count), false)
                    return withUnsafeMutablePointer(to: &ctx) { ctxPtr in
                        AudioConverterFillComplexBuffer(
                            conv,
                            { _, ioNumPkts, ioData, _, userData in
                                let p = userData!.assumingMemoryBound(
                                    to: (UnsafeMutableRawPointer, UInt32, Bool).self
                                )
                                if p.pointee.2 {
                                    ioNumPkts.pointee = 0
                                    return -1
                                }
                                p.pointee.2 = true
                                ioNumPkts.pointee = 960
                                ioData.pointee.mNumberBuffers = 1
                                ioData.pointee.mBuffers.mNumberChannels = 2
                                ioData.pointee.mBuffers.mData = p.pointee.0
                                ioData.pointee.mBuffers.mDataByteSize = p.pointee.1
                                return noErr
                            },
                            ctxPtr,
                            &pktCount,
                            &abl,
                            &pktDesc
                        )
                    }
                }
            }

            if encodeStatus == noErr && pktCount > 0 && pktDesc.mDataByteSize > 0 {
                let len = Int(pktDesc.mDataByteSize)
                outBuffer.withUnsafeBytes { raw in
                    guard let base = raw.baseAddress else { return }
                    rtp.sendPacket(
                        timestamp: rtpTimestamp,
                        marker: false,
                        payload: base.advanced(by: Int(pktDesc.mStartOffset)),
                        length: len
                    )
                }
                rtpTimestamp = rtpTimestamp &+ UInt32(frameSamples)
            }
        }
    }
}

// MARK: - ScreenCaptureKit Delegate (Zero-Copy Video + Native System Audio + Static Heartbeat)

final class CaptureBridge: NSObject, SCStreamOutput, SCStreamDelegate {
    private let videoEncoder: H264RtpEncoder
    private let audioEncoder: OpusRtpEncoder?
    private let fps: Int
    private let lock = NSLock()
    private var latestPixelBuffer: CVPixelBuffer?
    private var lastFrameNs: UInt64 = 0
    private var heartbeat: DispatchSourceTimer?
    private let encodeQueue = DispatchQueue(label: "twister.vt.encode", qos: .userInteractive)

    init(videoEncoder: H264RtpEncoder, audioEncoder: OpusRtpEncoder?, fps: Int) {
        self.videoEncoder = videoEncoder
        self.audioEncoder = audioEncoder
        self.fps = max(15, min(120, fps))
        super.init()
    }

    func startHeartbeat() {
        let timer = DispatchSource.makeTimerSource(queue: encodeQueue)
        let intervalNs = UInt64(1_000_000_000 / fps)
        timer.schedule(deadline: .now() + .milliseconds(200), repeating: .nanoseconds(Int(intervalNs)))
        timer.setEventHandler { [weak self] in
            self?.tickStaticFrame()
        }
        timer.resume()
        heartbeat = timer
    }

    private func tickStaticFrame() {
        lock.lock()
        let pb = latestPixelBuffer
        let lastNs = lastFrameNs
        lock.unlock()

        guard let pixelBuffer = pb else { return }
        let nowNs = DispatchTime.now().uptimeNanoseconds
        let thresholdNs = UInt64(1_500_000_000 / fps)
        if nowNs &- lastNs >= thresholdNs {
            videoEncoder.encode(pixelBuffer: pixelBuffer)
        }
    }

    func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        switch type {
        case .screen:
            guard let pb = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
            let nowNs = DispatchTime.now().uptimeNanoseconds
            lock.lock()
            latestPixelBuffer = pb
            lastFrameNs = nowNs
            lock.unlock()
            encodeQueue.async { [weak self] in
                self?.videoEncoder.encode(pixelBuffer: pb)
            }
        case .audio:
            audioEncoder?.pushSampleBuffer(sampleBuffer)
        @unknown default:
            break
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fputs("ERROR: ScreenCaptureKit stream stopped: \(error.localizedDescription)\n", stderr)
        fflush(stderr)
        Darwin._exit(1)
    }
}

// MARK: - Helpers & CLI Entry

func argValue(_ flag: String, default def: String) -> String {
    let args = CommandLine.arguments
    if let idx = args.firstIndex(of: flag), idx + 1 < args.count {
        return args[idx + 1]
    }
    return def
}

func hasFlag(_ flag: String) -> Bool {
    CommandLine.arguments.contains(flag)
}

func enumerateWindows() -> [WindowEntry] {
    var result: [WindowEntry] = []
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    guard let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
        return result
    }
    let selfPid = ProcessInfo.processInfo.processIdentifier
    for info in list {
        guard let layer = info[kCGWindowLayer as String] as? Int, layer == 0 else { continue }
        guard let wid = info[kCGWindowNumber as String] as? UInt32 else { continue }
        if let ownerPid = info[kCGWindowOwnerPID as String] as? Int32, ownerPid == selfPid {
            continue
        }
        guard let boundsDict = info[kCGWindowBounds as String] as? [String: Any],
              let wNum = boundsDict["Width"] as? Double,
              let hNum = boundsDict["Height"] as? Double
        else { continue }
        let w = Int(wNum.rounded())
        let h = Int(hNum.rounded())
        if w < 220 || h < 160 { continue }

        let owner = (info[kCGWindowOwnerName as String] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let title = (info[kCGWindowName as String] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if owner.isEmpty || owner == "Window Server" || owner == "Control Center" || owner == "Dock" {
            continue
        }
        let label = title.isEmpty ? "\(owner) (\(w)×\(h))" : "\(owner) — \(title) (\(w)×\(h))"
        result.append(WindowEntry(windowId: wid, appName: owner, title: title, width: w, height: h, name: label))
        if result.count >= 25 { break }
    }
    return result
}

func runNativeTestPattern(width: Int, height: Int, fps: Int, bitrateKbps: Int, videoPort: UInt16, audioPort: UInt16) {
    let w = max(320, width & ~1)
    let h = max(240, height & ~1)
    let videoEnc = H264RtpEncoder(videoPort: videoPort, fps: fps, bitrateKbps: bitrateKbps)
    let audioEnc = audioPort > 0 ? OpusRtpEncoder(audioPort: audioPort) : nil

    var pbOpt: CVPixelBuffer?
    let attrs: [CFString: Any] = [
        kCVPixelBufferCGImageCompatibilityKey: true,
        kCVPixelBufferCGBitmapContextCompatibilityKey: true,
        kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
    ]
    CVPixelBufferCreate(nil, w, h, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, attrs as CFDictionary, &pbOpt)
    guard let pb = pbOpt else {
        fputs("ERROR: Failed to create test pattern CVPixelBuffer\n", stderr)
        fflush(stderr)
        Darwin._exit(1)
    }

    var frameNo = 0
    var phase: Double = 0.0
    let queue = DispatchQueue(label: "twister.testpattern", qos: .userInteractive)
    let videoTimer = DispatchSource.makeTimerSource(queue: queue)
    videoTimer.schedule(deadline: .now(), repeating: .nanoseconds(1_000_000_000 / max(15, fps)))
    videoTimer.setEventHandler {
        CVPixelBufferLockBaseAddress(pb, [])
        if let yBase = CVPixelBufferGetBaseAddressOfPlane(pb, 0)?.assumingMemoryBound(to: UInt8.self),
           let uvBase = CVPixelBufferGetBaseAddressOfPlane(pb, 1)?.assumingMemoryBound(to: UInt8.self)
        {
            let yStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0)
            let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1)
            let barW = max(1, w / 8)
            let shift = (frameNo * 4) % w
            let lumaBars: [UInt8] = [235, 210, 170, 145, 106, 81, 41, 16]
            let uBars: [UInt8] = [128, 16, 166, 54, 202, 90, 240, 128]
            let vBars: [UInt8] = [128, 146, 16, 34, 222, 240, 110, 128]

            for y in 0..<h {
                let row = yBase.advanced(by: y * yStride)
                for x in 0..<w {
                    let b = ((x + shift) / barW) % 8
                    row[x] = lumaBars[b]
                }
            }
            for y in 0..<(h / 2) {
                let row = uvBase.advanced(by: y * uvStride)
                for x in 0..<(w / 2) {
                    let b = (((x * 2) + shift) / barW) % 8
                    row[x * 2] = uBars[b]
                    row[x * 2 + 1] = vBars[b]
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pb, [])
        videoEnc.encode(pixelBuffer: pb)
        frameNo &+= 1
    }
    videoTimer.resume()

    var audioTimer: DispatchSourceTimer?
    if let aEnc = audioEnc {
        let at = DispatchSource.makeTimerSource(queue: queue)
        at.schedule(deadline: .now(), repeating: .milliseconds(20))
        at.setEventHandler {
            var samples = [Float](repeating: 0, count: 960 * 2)
            let step = 2.0 * Double.pi * 440.0 / 48000.0
            for i in 0..<960 {
                let v = Float(sin(phase) * 0.12)
                samples[i * 2] = v
                samples[i * 2 + 1] = v
                phase += step
            }
            aEnc.pushInterleavedStereoFloat(samples)
        }
        at.resume()
        audioTimer = at
    }

    withExtendedLifetime((videoTimer, audioTimer, videoEnc, audioEnc)) {
        dispatchMain()
    }
}

signal(SIGPIPE, SIG_IGN)
signal(SIGTERM) { _ in Darwin._exit(0) }
signal(SIGINT) { _ in Darwin._exit(0) }

// 1. Synchronous --list mode (displays + windows in < 5ms)
if hasFlag("--list") {
    let hasPerm = CGPreflightScreenCaptureAccess()
    var displays: [DisplayEntry] = []
    var displayIds = [CGDirectDisplayID](repeating: 0, count: 16)
    var count: UInt32 = 0
    if CGGetActiveDisplayList(16, &displayIds, &count) == .success {
        for idx in 0..<Int(count) {
            let did = displayIds[idx]
            let w = CGDisplayPixelsWide(did)
            let h = CGDisplayPixelsHigh(did)
            displays.append(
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
    let windows = enumerateWindows()
    let payload = ListOutput(hasPermission: hasPerm, displays: displays, windows: windows)
    if let data = try? JSONEncoder().encode(payload),
       let str = String(data: data, encoding: .utf8)
    {
        print(str)
        fflush(stdout)
    }
    Darwin._exit(0)
}

let reqWidth = max(320, (Int(argValue("--width", default: "1920")) ?? 1920) & ~1)
let reqHeight = max(240, (Int(argValue("--height", default: "1080")) ?? 1080) & ~1)
let reqFps = max(15, min(120, Int(argValue("--fps", default: "60")) ?? 60))
let reqBitrate = max(500, min(30000, Int(argValue("--bitrate", default: "6000")) ?? 6000))
let videoPort = UInt16(argValue("--video-port", default: "0")) ?? 0
let audioPort = UInt16(argValue("--audio-port", default: "0")) ?? 0
let captureSystemAudio = hasFlag("--system-audio")

guard videoPort > 0 else {
    fputs("ERROR: --video-port is required\n", stderr)
    fflush(stderr)
    Darwin._exit(1)
}

// 2. Native zero-FFmpeg test pattern mode
if hasFlag("--test-pattern") {
    runNativeTestPattern(
        width: reqWidth,
        height: reqHeight,
        fps: reqFps,
        bitrateKbps: reqBitrate,
        videoPort: videoPort,
        audioPort: audioPort
    )
}

// 3. Native ScreenCaptureKit (Display or Window) + VideoToolbox + AudioToolbox
var activeStream: SCStream?
var activeBridge: CaptureBridge?

Task {
    do {
        if !CGPreflightScreenCaptureAccess() {
            _ = CGRequestScreenCaptureAccess()
            fputs("ERROR: 尚未授予 macOS 屏幕录制权限。请在 系统设置 -> 隐私与安全性 -> 录屏与系统录音 中勾选 Twister 或 终端，然后重启应用。\n", stderr)
            fflush(stderr)
            Darwin._exit(2)
        }

        let content = try await SCShareableContent.excludingDesktopWindows(
            false,
            onScreenWindowsOnly: true
        )

        let filter: SCContentFilter
        let srcW: Double
        let srcH: Double

        let windowArg = argValue("--window", default: "")
        if !windowArg.isEmpty, let targetWid = UInt32(windowArg) {
            guard let win = content.windows.first(where: { $0.windowID == targetWid }) else {
                fputs("ERROR: 目标窗口已关闭或不可共享 (windowID=\(targetWid))\n", stderr)
                fflush(stderr)
                Darwin._exit(3)
            }
            filter = SCContentFilter(desktopIndependentWindow: win)
            srcW = max(320.0, Double(win.frame.width))
            srcH = max(240.0, Double(win.frame.height))
        } else {
            let displayIdx = Int(argValue("--display", default: "0")) ?? 0
            guard !content.displays.isEmpty else {
                fputs("ERROR: 未找到可用显示器\n", stderr)
                fflush(stderr)
                Darwin._exit(3)
            }
            let chosen = content.displays[min(max(0, displayIdx), content.displays.count - 1)]
            filter = SCContentFilter(display: chosen, excludingWindows: [])
            srcW = Double(chosen.width)
            srcH = Double(chosen.height)
        }

        let scale = min(Double(reqWidth) / srcW, Double(reqHeight) / srcH, 1.0)
        let outW = max(320, Int((srcW * scale).rounded()) & ~1)
        let outH = max(240, Int((srcH * scale).rounded()) & ~1)

        let config = SCStreamConfiguration()
        config.width = outW
        config.height = outH
        config.scalesToFit = true
        config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(reqFps))
        config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        config.showsCursor = true
        config.queueDepth = 4

        let audioEncoder: OpusRtpEncoder?
        if captureSystemAudio && audioPort > 0 {
            config.capturesAudio = true
            config.sampleRate = 48000
            config.channelCount = 2
            config.excludesCurrentProcessAudio = true
            audioEncoder = OpusRtpEncoder(audioPort: audioPort)
        } else {
            audioEncoder = nil
        }

        let videoEncoder = H264RtpEncoder(videoPort: videoPort, fps: reqFps, bitrateKbps: reqBitrate)
        let bridge = CaptureBridge(videoEncoder: videoEncoder, audioEncoder: audioEncoder, fps: reqFps)

        let captureQueue = DispatchQueue(label: "twister.sck.capture", qos: .userInteractive)
        let stream = SCStream(filter: filter, configuration: config, delegate: bridge)
        try stream.addStreamOutput(bridge, type: .screen, sampleHandlerQueue: captureQueue)
        if audioEncoder != nil {
            let audioQueue = DispatchQueue(label: "twister.sck.audio", qos: .userInteractive)
            try stream.addStreamOutput(bridge, type: .audio, sampleHandlerQueue: audioQueue)
        }

        activeBridge = bridge
        activeStream = stream
        try await stream.startCapture()
        bridge.startHeartbeat()
    } catch {
        fputs("ERROR: ScreenCaptureKit 启动失败: \(error.localizedDescription)\n", stderr)
        fflush(stderr)
        Darwin._exit(1)
    }
}

dispatchMain()
