import AVFoundation
import AudioToolbox
import CoreMedia
import Foundation

final class DirectAudioMixer {
    enum Source {
        case system
        case mic
    }

    static let sampleRate: Double = 48_000
    static let timescale: CMTimeScale = 48_000
    static let channelCount = 2

    private static let jitterFrames: Int64 = 4_800
    private static let chunkFrames: Int64 = 4_800

    private let mixerQueue = DispatchQueue(label: "com.porabuild.poratake.screen-recorder.direct-audio-mixer")
    private let outputQueue: AudioBufferQueue
    private let formatDescription: CMAudioFormatDescription
    private let silenceTemplate: CMSampleBuffer
    private var emittedFrame: Int64 = 0
    private var bufferStartFrame: Int64 = 0
    private var pendingSamples: [Float] = []
    private var systemActive: Bool
    private var micActive: Bool
    private var systemEndFrame: Int64 = 0
    private var micEndFrame: Int64 = 0
    private var systemLastFrame: Int64?
    private var micLastFrame: Int64?
    private var closed = false

    init?(outputQueue: AudioBufferQueue, systemActive: Bool, micActive: Bool) {
        guard let formatDescription = Self.makeOutputFormatDescription(),
              let silenceTemplate = Self.makeSilenceSampleBuffer(
                  frameCount: Int(Self.chunkFrames),
                  formatDescription: formatDescription
              ) else {
            return nil
        }
        self.outputQueue = outputQueue
        self.formatDescription = formatDescription
        self.silenceTemplate = silenceTemplate
        self.systemActive = systemActive
        self.micActive = micActive
    }

    func setSourceActive(_ source: Source, _ active: Bool) {
        mixerQueue.sync {
            guard !closed else { return }
            switch source {
            case .system:
                if active && !systemActive {
                    systemEndFrame = max(systemEndFrame, emittedFrame)
                }
                systemActive = active
            case .mic:
                if active && !micActive {
                    micEndFrame = max(micEndFrame, emittedFrame)
                }
                micActive = active
            }
            let target = flushTargetLocked()
            if target > emittedFrame {
                emitUpToLocked(target)
            }
        }
    }

    func appendSampleBuffer(_ sampleBuffer: CMSampleBuffer, at presentationTime: CMTime, source: Source) {
        guard presentationTime.isNumeric else { return }
        guard let extracted = Self.extractStereoFloatSamples(from: sampleBuffer) else {
            outputQueue.reportFailure(RecorderError.capture("Could not decode audio samples for direct muxing"))
            return
        }
        guard !extracted.samples.isEmpty else { return }

        let scaledStart = CMTimeConvertScale(presentationTime, timescale: Self.timescale, method: .roundHalfAwayFromZero)
        guard scaledStart.isNumeric else { return }
        let rawStartFrame = max(0, scaledStart.value)

        let sourceFrames = extracted.samples.count / Self.channelCount
        let nominalFrames = max(1, Int((Double(sourceFrames) * Self.sampleRate / extracted.sampleRate).rounded()))
        let duration = CMSampleBufferGetDuration(sampleBuffer)
        let rawEndFrame: Int64
        if duration.isNumeric, CMTimeCompare(duration, .zero) > 0 {
            let scaledEnd = CMTimeConvertScale(
                CMTimeAdd(presentationTime, duration),
                timescale: Self.timescale,
                method: .roundHalfAwayFromZero
            )
            rawEndFrame = (scaledEnd.isNumeric && scaledEnd.value > rawStartFrame)
                ? scaledEnd.value
                : rawStartFrame + Int64(nominalFrames)
        } else {
            rawEndFrame = rawStartFrame + Int64(nominalFrames)
        }

        mixerQueue.sync {
            guard !closed else { return }
            let previousFrame = source == .system ? systemLastFrame : micLastFrame
            let startFrame: Int64
            let targetFrames: Int
            if let previousFrame, abs(rawStartFrame - previousFrame) <= 2 {
                startFrame = previousFrame
                let span = Int(rawEndFrame - startFrame)
                targetFrames = span > 0 ? span : nominalFrames
            } else {
                startFrame = rawStartFrame
                targetFrames = nominalFrames
            }
            let resampled = Self.resampleStereo(extracted.samples, targetFrames: targetFrames)
            mixLocked(source: source, samples: resampled, at: startFrame)
        }
    }

    func advanceSilence(to endTime: CMTime) {
        guard endTime.isNumeric, CMTimeCompare(endTime, .zero) > 0 else { return }
        let scaledEnd = CMTimeConvertScale(endTime, timescale: Self.timescale, method: .roundHalfAwayFromZero)
        guard scaledEnd.isNumeric, scaledEnd.value > 0 else { return }
        mixerQueue.sync {
            guard !closed, !systemActive, !micActive else { return }
            if scaledEnd.value > emittedFrame {
                emitUpToLocked(scaledEnd.value)
            }
            systemEndFrame = max(systemEndFrame, emittedFrame)
            micEndFrame = max(micEndFrame, emittedFrame)
        }
    }

    func flushAll(upTo endTime: CMTime? = nil) {
        mixerQueue.sync {
            guard !closed else { return }
            let pendingEnd = pendingSamples.isEmpty
                ? emittedFrame
                : bufferStartFrame + Int64(pendingSamples.count / Self.channelCount)
            var finalFrame = max(emittedFrame, max(pendingEnd, max(systemEndFrame, micEndFrame)))
            if let endTime, endTime.isNumeric, CMTimeCompare(endTime, .zero) > 0 {
                let scaledEnd = CMTimeConvertScale(endTime, timescale: Self.timescale, method: .roundHalfAwayFromZero)
                if scaledEnd.isNumeric {
                    finalFrame = max(finalFrame, scaledEnd.value)
                }
            }
            if finalFrame > emittedFrame {
                emitUpToLocked(finalFrame)
            } else if emittedFrame == 0 {
                emitUpToLocked(1024)
            }
            closed = true
            pendingSamples.removeAll()
        }
    }

    func cancel() {
        mixerQueue.sync {
            closed = true
            pendingSamples.removeAll()
        }
    }

    private func mixLocked(source: Source, samples: [Float], at startFrame: Int64) {
        let frameCount = Int64(samples.count / Self.channelCount)
        guard frameCount > 0 else { return }
        let endFrame = startFrame + frameCount
        switch source {
        case .system:
            systemLastFrame = endFrame
            systemEndFrame = max(systemEndFrame, endFrame)
        case .mic:
            micLastFrame = endFrame
            micEndFrame = max(micEndFrame, endFrame)
        }

        let preFlushTarget = min(flushTargetLocked(), startFrame)
        if preFlushTarget > emittedFrame {
            emitUpToLocked(preFlushTarget)
        }

        guard !closed, endFrame > emittedFrame else { return }
        let effectiveStart = max(startFrame, emittedFrame)
        let skipFrames = Int(effectiveStart - startFrame)
        let mixFrames = Int(endFrame - effectiveStart)

        if pendingSamples.isEmpty {
            bufferStartFrame = effectiveStart
            pendingSamples = Array(repeating: 0, count: mixFrames * Self.channelCount)
        } else if effectiveStart < bufferStartFrame {
            let prependFrames = Int(bufferStartFrame - effectiveStart)
            pendingSamples.insert(
                contentsOf: repeatElement(Float(0), count: prependFrames * Self.channelCount),
                at: 0
            )
            bufferStartFrame = effectiveStart
        }

        let neededFloats = Int(endFrame - bufferStartFrame) * Self.channelCount
        if neededFloats > pendingSamples.count {
            pendingSamples.append(
                contentsOf: repeatElement(Float(0), count: neededFloats - pendingSamples.count)
            )
        }

        let dstBase = Int(effectiveStart - bufferStartFrame) * Self.channelCount
        let srcBase = skipFrames * Self.channelCount
        let sampleCount = mixFrames * Self.channelCount
        for offset in 0..<sampleCount {
            let sum = pendingSamples[dstBase + offset] + samples[srcBase + offset]
            pendingSamples[dstBase + offset] = Self.clampSample(sum)
        }

        let postFlushTarget = flushTargetLocked()
        if postFlushTarget > emittedFrame {
            emitUpToLocked(postFlushTarget)
        }
    }

    private func flushTargetLocked() -> Int64 {
        let horizon = max(systemEndFrame, micEndFrame)
        switch (systemActive, micActive) {
        case (true, true):
            return max(min(systemEndFrame, micEndFrame), max(0, horizon - Self.jitterFrames))
        case (true, false), (false, true), (false, false):
            return horizon
        }
    }

    private func emitUpToLocked(_ targetFrame: Int64) {
        guard !closed, targetFrame > emittedFrame else { return }

        if bufferStartFrame > emittedFrame {
            let silenceEnd = min(targetFrame, bufferStartFrame)
            guard outputQueue.enqueueSilence(
                silenceTemplate,
                from: CMTime(value: emittedFrame, timescale: Self.timescale),
                until: CMTime(value: silenceEnd, timescale: Self.timescale)
            ) else {
                closed = true
                return
            }
            emittedFrame = silenceEnd
        }

        if emittedFrame < targetFrame, !pendingSamples.isEmpty {
            let availableFrames = Int64(pendingSamples.count / Self.channelCount)
            let framesToEmit = min(targetFrame - emittedFrame, availableFrames)
            var frameOffset = 0
            while Int64(frameOffset) < framesToEmit {
                let count = Int(min(Self.chunkFrames, framesToEmit - Int64(frameOffset)))
                let startIdx = frameOffset * Self.channelCount
                let endIdx = startIdx + count * Self.channelCount
                guard let buffer = Self.makeStereoFloatSampleBuffer(
                    samples: pendingSamples[startIdx..<endIdx],
                    startFrame: emittedFrame,
                    formatDescription: formatDescription
                ) else {
                    outputQueue.reportFailure(RecorderError.capture("Could not create mixed audio sample buffer"))
                    closed = true
                    return
                }
                guard outputQueue.enqueue(buffer) else {
                    closed = true
                    return
                }
                emittedFrame += Int64(count)
                frameOffset += count
            }
            pendingSamples.removeFirst(Int(framesToEmit) * Self.channelCount)
            bufferStartFrame = emittedFrame
        }

        if emittedFrame < targetFrame {
            guard outputQueue.enqueueSilence(
                silenceTemplate,
                from: CMTime(value: emittedFrame, timescale: Self.timescale),
                until: CMTime(value: targetFrame, timescale: Self.timescale)
            ) else {
                closed = true
                return
            }
            emittedFrame = targetFrame
            bufferStartFrame = emittedFrame
        }
    }

    private static func clampSample(_ value: Float) -> Float {
        guard value.isFinite else { return 0 }
        return max(-1.0, min(1.0, value))
    }

    static func mixStereoSamples(_ primary: [Float], _ secondary: [Float]) -> [Float] {
        let count = max(primary.count, secondary.count)
        var result = [Float](repeating: 0, count: count)
        for index in 0..<count {
            let a = index < primary.count ? primary[index] : 0
            let b = index < secondary.count ? secondary[index] : 0
            result[index] = clampSample(a + b)
        }
        return result
    }

    static func resampleStereo(_ input: [Float], targetFrames: Int) -> [Float] {
        let sourceFrames = input.count / channelCount
        guard sourceFrames > 0, targetFrames > 0 else { return [] }
        if targetFrames == sourceFrames {
            return input
        }
        var output = [Float](repeating: 0, count: targetFrames * channelCount)
        let ratio = Double(sourceFrames) / Double(targetFrames)
        for dstFrame in 0..<targetFrames {
            let srcPos = Double(dstFrame) * ratio
            let idx0 = min(Int(srcPos), sourceFrames - 1)
            let idx1 = min(idx0 + 1, sourceFrames - 1)
            let frac = Float(srcPos - Double(idx0))
            let base0 = idx0 * channelCount
            let base1 = idx1 * channelCount
            let dstBase = dstFrame * channelCount
            output[dstBase] = input[base0] + (input[base1] - input[base0]) * frac
            output[dstBase + 1] = input[base0 + 1] + (input[base1 + 1] - input[base0 + 1]) * frac
        }
        return output
    }

    static func resampleStereo(
        _ input: [Float],
        fromRate sourceRate: Double,
        toRate targetRate: Double = sampleRate
    ) -> [Float] {
        let sourceFrames = input.count / channelCount
        guard sourceFrames > 0, sourceRate > 0, targetRate > 0 else { return [] }
        if abs(sourceRate - targetRate) < 0.5 {
            return input
        }
        let targetFrames = max(1, Int((Double(sourceFrames) * targetRate / sourceRate).rounded()))
        return resampleStereo(input, targetFrames: targetFrames)
    }

    static func extractStereoFloatSamples(from sampleBuffer: CMSampleBuffer) -> (samples: [Float], sampleRate: Double)? {
        guard let formatDescription = CMSampleBufferGetFormatDescription(sampleBuffer),
              let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(formatDescription)?.pointee,
              asbd.mFormatID == kAudioFormatLinearPCM,
              asbd.mSampleRate > 0,
              asbd.mChannelsPerFrame > 0,
              asbd.mBytesPerFrame > 0,
              asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0,
              asbd.mFormatFlags & kAudioFormatFlagIsBigEndian == 0,
              let blockBuffer = CMSampleBufferGetDataBuffer(sampleBuffer) else {
            return nil
        }

        let frameCount = CMSampleBufferGetNumSamples(sampleBuffer)
        guard frameCount > 0 else { return ([], asbd.mSampleRate) }

        let channels = Int(asbd.mChannelsPerFrame)
        let bytesPerFrame = Int(asbd.mBytesPerFrame)
        let bytesPerSample = bytesPerFrame / channels
        guard bytesPerSample * channels == bytesPerFrame else { return nil }

        let totalBytes = frameCount * bytesPerFrame
        guard CMBlockBufferGetDataLength(blockBuffer) >= totalBytes else { return nil }

        var rawBytes = [UInt8](repeating: 0, count: totalBytes)
        let copyStatus = rawBytes.withUnsafeMutableBytes { dst -> OSStatus in
            guard let baseAddress = dst.baseAddress else { return kCMBlockBufferBadLengthParameterErr }
            return CMBlockBufferCopyDataBytes(
                blockBuffer,
                atOffset: 0,
                dataLength: totalBytes,
                destination: baseAddress
            )
        }
        guard copyStatus == kCMBlockBufferNoErr else { return nil }

        let isFloat = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0
        let isSignedInt = asbd.mFormatFlags & kAudioFormatFlagIsSignedInteger != 0
        let bits = Int(asbd.mBitsPerChannel)

        var stereo = [Float](repeating: 0, count: frameCount * channelCount)
        let decoded = rawBytes.withUnsafeBytes { raw -> Bool in
            func readSample(at byteOffset: Int) -> Float? {
                switch (isFloat, isSignedInt, bits, bytesPerSample) {
                case (true, _, 32, 4):
                    return raw.loadUnaligned(fromByteOffset: byteOffset, as: Float.self)
                case (true, _, 64, 8):
                    return Float(raw.loadUnaligned(fromByteOffset: byteOffset, as: Double.self))
                case (false, true, 16, 2):
                    return Float(raw.loadUnaligned(fromByteOffset: byteOffset, as: Int16.self)) / 32_768.0
                case (false, true, 24, 3):
                    let b0 = Int32(raw[byteOffset])
                    let b1 = Int32(raw[byteOffset + 1]) << 8
                    let b2 = Int32(Int8(bitPattern: raw[byteOffset + 2])) << 16
                    return Float(b0 | b1 | b2) / 8_388_608.0
                case (false, true, 32, 4):
                    return Float(Double(raw.loadUnaligned(fromByteOffset: byteOffset, as: Int32.self)) / 2_147_483_648.0)
                default:
                    return nil
                }
            }

            for frame in 0..<frameCount {
                let frameOffset = frame * bytesPerFrame
                guard let left = readSample(at: frameOffset) else { return false }
                let right: Float
                if channels >= 2 {
                    guard let ch1 = readSample(at: frameOffset + bytesPerSample) else { return false }
                    right = ch1
                } else {
                    right = left
                }
                stereo[frame * channelCount] = left
                stereo[frame * channelCount + 1] = right
            }
            return true
        }
        guard decoded else { return nil }
        return (stereo, asbd.mSampleRate)
    }

    static func makeOutputFormatDescription() -> CMAudioFormatDescription? {
        var asbd = AudioStreamBasicDescription(
            mSampleRate: sampleRate,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 8,
            mFramesPerPacket: 1,
            mBytesPerFrame: 8,
            mChannelsPerFrame: UInt32(channelCount),
            mBitsPerChannel: 32,
            mReserved: 0
        )
        var formatDescription: CMAudioFormatDescription?
        let status = CMAudioFormatDescriptionCreate(
            allocator: kCFAllocatorDefault,
            asbd: &asbd,
            layoutSize: 0,
            layout: nil,
            magicCookieSize: 0,
            magicCookie: nil,
            extensions: nil,
            formatDescriptionOut: &formatDescription
        )
        guard status == noErr else { return nil }
        return formatDescription
    }

    static func makeSilenceSampleBuffer(
        frameCount: Int,
        formatDescription: CMAudioFormatDescription
    ) -> CMSampleBuffer? {
        guard frameCount > 0 else { return nil }
        let byteCount = frameCount * 8
        var blockBuffer: CMBlockBuffer?
        let createStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: byteCount,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: byteCount,
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &blockBuffer
        )
        guard createStatus == kCMBlockBufferNoErr, let blockBuffer else { return nil }
        let fillStatus = CMBlockBufferFillDataBytes(
            with: 0,
            blockBuffer: blockBuffer,
            offsetIntoDestination: 0,
            dataLength: byteCount
        )
        guard fillStatus == kCMBlockBufferNoErr else { return nil }
        return makeSampleBuffer(
            blockBuffer: blockBuffer,
            frameCount: frameCount,
            startFrame: 0,
            formatDescription: formatDescription
        )
    }

    static func makeStereoFloatSampleBuffer(
        samples: ArraySlice<Float>,
        startFrame: Int64,
        formatDescription: CMAudioFormatDescription
    ) -> CMSampleBuffer? {
        let frameCount = samples.count / channelCount
        guard frameCount > 0 else { return nil }
        let byteCount = frameCount * 8
        var blockBuffer: CMBlockBuffer?
        let createStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: byteCount,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: byteCount,
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &blockBuffer
        )
        guard createStatus == kCMBlockBufferNoErr, let blockBuffer else { return nil }
        let copyStatus = samples.withUnsafeBytes { bytes -> OSStatus in
            guard let baseAddress = bytes.baseAddress else { return kCMBlockBufferBadLengthParameterErr }
            return CMBlockBufferReplaceDataBytes(
                with: baseAddress,
                blockBuffer: blockBuffer,
                offsetIntoDestination: 0,
                dataLength: byteCount
            )
        }
        guard copyStatus == kCMBlockBufferNoErr else { return nil }
        return makeSampleBuffer(
            blockBuffer: blockBuffer,
            frameCount: frameCount,
            startFrame: startFrame,
            formatDescription: formatDescription
        )
    }

    private static func makeSampleBuffer(
        blockBuffer: CMBlockBuffer,
        frameCount: Int,
        startFrame: Int64,
        formatDescription: CMAudioFormatDescription
    ) -> CMSampleBuffer? {
        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: timescale),
            presentationTimeStamp: CMTime(value: startFrame, timescale: timescale),
            decodeTimeStamp: .invalid
        )
        var sampleSize = 8
        var sampleBuffer: CMSampleBuffer?
        let status = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: formatDescription,
            sampleCount: frameCount,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard status == noErr else { return nil }
        return sampleBuffer
    }
}
