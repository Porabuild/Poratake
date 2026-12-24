import AVFoundation
import CoreMedia
import Foundation
import VideoToolbox

struct EncoderCapabilityEntry: Equatable {
    let codec: String
    let backend: String
    let hardware: Bool
    let canDecodeLocally: Bool

    var dictionary: [String: Any] {
        [
            "codec": codec,
            "backend": backend,
            "hardware": hardware,
            "canDecodeLocally": canDecodeLocally,
        ]
    }
}

enum RecordingEncoding {
    static func capabilities(from entries: [[String: Any]]) -> [EncoderCapabilityEntry] {
        let codecKey = kVTVideoEncoderList_CodecType as String
        let hardwareKey = kVTVideoEncoderList_IsHardwareAccelerated as String
        var present: Set<String> = []
        var hardware: Set<String> = []

        for entry in entries {
            guard let codecType = (entry[codecKey] as? NSNumber)?.uint32Value else { continue }
            let codecName: String
            switch codecType {
            case kCMVideoCodecType_HEVC:
                codecName = "hevc"
            case kCMVideoCodecType_H264:
                codecName = "h264"
            case kCMVideoCodecType_AppleProRes422:
                codecName = "prores"
            default:
                continue
            }
            present.insert(codecName)
            if (entry[hardwareKey] as? NSNumber)?.boolValue == true {
                hardware.insert(codecName)
            }
        }

        let orderedCodecs = ["hevc", "h264", "prores"]
        let encoders = orderedCodecs.compactMap { codec -> EncoderCapabilityEntry? in
            guard present.contains(codec) else { return nil }
            return EncoderCapabilityEntry(
                codec: codec,
                backend: "videotoolbox",
                hardware: hardware.contains(codec),
                canDecodeLocally: true
            )
        }

        guard !encoders.isEmpty else {
            return [
                EncoderCapabilityEntry(
                    codec: "h264",
                    backend: "videotoolbox",
                    hardware: false,
                    canDecodeLocally: true
                )
            ]
        }
        return encoders
    }

    static func probeEncoders() -> [EncoderCapabilityEntry] {
        var encoderList: CFArray?
        let status = VTCopyVideoEncoderList(nil, &encoderList)
        guard status == noErr, let entries = encoderList as? [[String: Any]] else {
            return capabilities(from: [])
        }
        return capabilities(from: entries)
    }

    static func hasHardwareHEVC() -> Bool {
        probeEncoders().contains { $0.codec == "hevc" && $0.hardware }
    }

    static func capabilitiesPayload(encoders: [EncoderCapabilityEntry]? = nil) -> [String: Any] {
        let resolved = encoders ?? probeEncoders()
        return [
            "encoders": resolved.map(\.dictionary),
            "supportsMuxedAudio": true,
            "supportsOutputScaling": true,
            "supportsCursorCapture": true,
            "supportsFragmentedMp4": true,
            "supportsMkv": false,
        ]
    }

    static func resolveContainer(
        requested: String?,
        outputPath: String
    ) -> (fileType: AVFileType, name: String) {
        switch requested {
        case "mp4":
            return (.mp4, "mp4")
        case "mov":
            return (.mov, "mov")
        default:
            if outputPath.lowercased().hasSuffix(".mp4") {
                return (.mp4, "mp4")
            }
            return (.mov, "mov")
        }
    }

    static func resolveCodec(
        requested: String?,
        mode: String,
        container: String,
        hasHardwareHEVC: Bool
    ) -> (avCodec: AVVideoCodecType, name: String) {
        let effective = requested ?? (mode == "direct" ? "auto" : "h264")
        let autoChoice: (AVVideoCodecType, String) = hasHardwareHEVC ? (.hevc, "hevc") : (.h264, "h264")
        switch effective {
        case "hevc":
            return (.hevc, "hevc")
        case "h264":
            return (.h264, "h264")
        case "prores":
            guard container == "mov" else { return autoChoice }
            return (.proRes422, "prores")
        default:
            return autoChoice
        }
    }

    static func roundEvenAtLeastTwo(_ value: Int) -> Int {
        max(2, (value / 2) * 2)
    }

    static func resolveScaledDimensions(
        sourceWidth: Int,
        sourceHeight: Int,
        maxWidth: Int?,
        maxHeight: Int?
    ) -> (width: Int, height: Int) {
        guard sourceWidth > 0, sourceHeight > 0 else {
            return (2, 2)
        }
        let evenSourceWidth = roundEvenAtLeastTwo(sourceWidth)
        let evenSourceHeight = roundEvenAtLeastTwo(sourceHeight)
        let limitWidth = maxWidth.flatMap { $0 > 0 ? $0 : nil }
        let limitHeight = maxHeight.flatMap { $0 > 0 ? $0 : nil }

        var scale = 1.0
        if let limitWidth {
            scale = min(scale, Double(limitWidth) / Double(sourceWidth))
        }
        if let limitHeight {
            scale = min(scale, Double(limitHeight) / Double(sourceHeight))
        }
        guard scale < 1.0 else {
            return (evenSourceWidth, evenSourceHeight)
        }

        func scaleAxis(_ source: Int, evenSource: Int, limit: Int?) -> Int {
            let scaled = Double(source) * scale
            let rounded = max(2, Int((scaled / 2.0).rounded()) * 2)
            let capped = limit.map { min(rounded, roundEvenAtLeastTwo($0)) } ?? rounded
            return min(capped, evenSource)
        }

        return (
            scaleAxis(sourceWidth, evenSource: evenSourceWidth, limit: limitWidth),
            scaleAxis(sourceHeight, evenSource: evenSourceHeight, limit: limitHeight)
        )
    }

    static func defaultVideoBitrate(width: Int, height: Int, frameRate: Int) -> Int {
        recordingBitrateKbps(
            width: width,
            height: height,
            fps: frameRate,
            qualityPreset: "medium",
            codec: "h264"
        ) * 1000
    }

    static func recordingBitrateKbps(
        width: Int,
        height: Int,
        fps: Int,
        qualityPreset: String,
        codec: String
    ) -> Int {
        let pixels = max(1.0, Double(max(1, width)) * Double(max(1, height)))
        let pixelFactor = pow(pixels / 2_073_600.0, 0.85)
        let fpsFactor = pow(Double(min(max(fps, 1), 240)) / 60.0, 0.65)
        let baseKbps = 12_000.0 * pixelFactor * fpsFactor
        let presetMultiplier: Double
        switch qualityPreset {
        case "low":
            presetMultiplier = 0.60
        case "high":
            presetMultiplier = 1.50
        default:
            presetMultiplier = 1.0
        }
        let codecMultiplier: Double
        switch codec {
        case "av1":
            codecMultiplier = 0.58
        case "hevc":
            codecMultiplier = 0.70
        case "prores":
            codecMultiplier = 4.0
        default:
            codecMultiplier = 1.0
        }
        let kbps = (baseKbps * presetMultiplier * codecMultiplier).rounded()
        guard kbps.isFinite else { return 100_000 }
        return Int(min(max(kbps, 2_000), 100_000))
    }

    static func effectiveVideoBitrateKbps(
        width: Int,
        height: Int,
        fps: Int,
        requestedCodec: String = "h264",
        activeCodec: String,
        qualityPreset: String?,
        bitrateKbps: Int?
    ) -> Int {
        if requestedCodec == "auto", let preset = qualityPreset {
            return recordingBitrateKbps(
                width: width,
                height: height,
                fps: fps,
                qualityPreset: preset,
                codec: activeCodec
            )
        }
        if let bitrateKbps {
            return min(max(bitrateKbps, 500), 200_000)
        }
        return recordingBitrateKbps(
            width: width,
            height: height,
            fps: fps,
            qualityPreset: qualityPreset ?? "medium",
            codec: activeCodec
        )
    }

    private static func codecName(for codec: AVVideoCodecType) -> String {
        switch codec {
        case .hevc:
            return "hevc"
        case .proRes422:
            return "prores"
        default:
            return "h264"
        }
    }

    static func videoOutputSettings(
        codec: AVVideoCodecType,
        width: Int,
        height: Int,
        frameRate: Int,
        bitrateKbps: Int?,
        qualityPreset: String? = nil,
        requestedCodec: String? = nil,
        codecName overrideCodecName: String? = nil
    ) -> [String: Any] {
        if codec == .proRes422 {
            return [
                AVVideoCodecKey: AVVideoCodecType.proRes422,
                AVVideoWidthKey: width,
                AVVideoHeightKey: height,
            ]
        }
        let resolvedCodec = overrideCodecName ?? codecName(for: codec)
        let bitrate = effectiveVideoBitrateKbps(
            width: width,
            height: height,
            fps: frameRate,
            requestedCodec: requestedCodec ?? resolvedCodec,
            activeCodec: resolvedCodec,
            qualityPreset: qualityPreset,
            bitrateKbps: bitrateKbps
        ) * 1000
        var compression: [String: Any] = [
            AVVideoAverageBitRateKey: bitrate,
            AVVideoMaxKeyFrameIntervalKey: frameRate,
            AVVideoAllowFrameReorderingKey: false,
        ]
        if codec == .h264 {
            compression[AVVideoProfileLevelKey] = AVVideoProfileLevelH264HighAutoLevel
        }
        return [
            AVVideoCodecKey: codec,
            AVVideoWidthKey: width,
            AVVideoHeightKey: height,
            AVVideoCompressionPropertiesKey: compression,
        ]
    }
}
