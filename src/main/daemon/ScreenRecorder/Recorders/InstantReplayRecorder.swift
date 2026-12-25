import AVFoundation
import AppKit
import AudioToolbox
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit
import UniformTypeIdentifiers

struct InstantReplayConfig: Sendable {
    var displayID: CGDirectDisplayID? = nil
    var captureMode: String = "display"
    var excludedPids: [UInt32] = []
    var frameRate: Int = 60
    var codec: String? = nil
    var container: String? = nil
    var bitrateKbps: Int? = nil
    var qualityLevel: Int? = nil
    var qualityPreset: String? = nil
    var outputWidth: Int? = nil
    var outputHeight: Int? = nil
    var includeAudio: Bool = true
    var micEnabled: Bool = false
    var micDeviceId: String? = nil
    var micDeviceName: String? = nil
    var captureCursor: Bool = true
    var bufferDurationSeconds: Int = 30
    var maxRamMb: Int = 1024
    var diskSpillEnabled: Bool = false
    var hudMode: ReplayHudMode = .pillAndToast
    var hudCorner: ReplayHudCorner = .topRight
    var dark: Bool = true
    var accentColor: String? = nil
}

struct InstantReplayConfigureUpdate: Sendable {
    var bufferDurationSeconds: Int? = nil
    var maxRamMb: Int? = nil
    var diskSpillEnabled: Bool? = nil
    var hudMode: ReplayHudMode? = nil
    var hudCorner: ReplayHudCorner? = nil
    var dark: Bool? = nil
    var accentColor: String? = nil
    var clearAccentColor: Bool = false
    var includeAudio: Bool? = nil
    var micEnabled: Bool? = nil
    var micDeviceId: String? = nil
    var clearMicDeviceId: Bool = false
    var micDeviceName: String? = nil
    var clearMicDeviceName: Bool = false
}

struct InstantReplayHudUpdate: Sendable {
    var visible: Bool
    var hudMode: ReplayHudMode? = nil
    var hudCorner: ReplayHudCorner? = nil
    var label: String? = nil
    var savedFlash: Bool = false
    var dark: Bool? = nil
    var accentColor: String? = nil
    var clearAccentColor: Bool = false
}

struct InstantReplayStatusPayload: Sendable {
    let active: Bool
    let bufferedSeconds: Double
    let targetDurationSeconds: Int
    let ramBytes: UInt64
    let diskBytes: UInt64
    let codec: String?
    let hardware: Bool
    let saving: Bool

    var dictionary: [String: Any] {
        var result: [String: Any] = [
            "active": active,
            "bufferedSeconds": bufferedSeconds,
            "targetDurationSeconds": targetDurationSeconds,
            "ramBytes": Int(clamping: ramBytes),
            "diskBytes": Int(clamping: diskBytes),
            "hardware": hardware,
            "saving": saving,
        ]
        if let codec {
            result["codec"] = codec
        }
        return result
    }
}

struct InstantReplaySaveResultPayload: Sendable {
    let outputPath: String
    let durationMs: UInt64
    let bytesWritten: UInt64
    let codec: String?

    var dictionary: [String: Any] {
        var result: [String: Any] = [
            "outputPath": outputPath,
            "durationMs": Int(clamping: durationMs),
            "bytesWritten": Int(clamping: bytesWritten),
        ]
        if let codec {
            result["codec"] = codec
        }
        return result
    }
}

struct ReplayWindowCandidate: Equatable, Sendable {
    let windowID: CGWindowID
    let ownerPID: pid_t
    let layer: Int
    let isOnScreen: Bool
    let width: CGFloat
    let height: CGFloat
}

enum InstantReplayWindowSelection {
    static func selectActiveWindow(
        from candidates: [ReplayWindowCandidate],
        activePID: pid_t,
        excludedPIDs: Set<pid_t>,
        excludedWindowIDs: Set<CGWindowID>
    ) -> ReplayWindowCandidate? {
        guard activePID > 0, !excludedPIDs.contains(activePID) else { return nil }
        return candidates
            .filter { candidate in
                candidate.ownerPID == activePID
                    && candidate.layer == 0
                    && candidate.isOnScreen
                    && candidate.width >= 2
                    && candidate.height >= 2
                    && !excludedWindowIDs.contains(candidate.windowID)
            }
            .max(by: { ($0.width * $0.height) < ($1.width * $1.height) })
    }
}

@available(macOS 12.3, *)
final class InstantReplayRecorder: NSObject, SCStreamDelegate, SCStreamOutput, AVAssetWriterDelegate, AVCaptureAudioDataOutputSampleBufferDelegate {
    private struct SharedState {
        var active = false
        var starting = false
        var stopping = false
        var saving = false
        var acceptingStartupFrames = false
        var sessionStarted = false
        var firstFrameTime: CMTime?
        var lastFrameTime: CMTime = .zero
        var videoFrameCount = 0
        var lastVideoTime: CMTime = .zero
        var stream: SCStream?
        var activeWriterID: ObjectIdentifier?
        var ringBuffer: InstantReplayRingBuffer?
        var audioEnabled = false
        var audioSessionStarted = false
        var audioStartClaimed = false
        var audioInput: AVAssetWriterInput?
        var audioBufferQueue: AudioBufferQueue?
        var directAudioMixer: DirectAudioMixer?
        var systemAudioActive = false
        var micAudioActive = false
        var codecName: String?
        var hardwareAccelerated = false
        var targetDurationSeconds = 30
        var sessionID: UInt64 = 0
    }

    private static let segmentInterval = CMTime(seconds: 2, preferredTimescale: 600)
    private static var audioOutputSettings: [String: Any] {
        [
            AVFormatIDKey: kAudioFormatMPEG4AAC,
            AVSampleRateKey: 48000,
            AVNumberOfChannelsKey: 2,
            AVEncoderBitRateKey: 192000,
        ]
    }

    private let stateLock = NSLock()
    private var shared = SharedState()
    private let streamFailures = StreamFailureInbox()
    private let hudPanel = ReplayHudPanel()
    private var appActivationObserver: NSObjectProtocol?
    private var activeWindowID: CGWindowID?
    private var activeWindowUpdateGeneration: UInt64 = 0
    private var activeWindowExcludedPIDs: Set<pid_t> = []
    private var activeWindowExcludedIDs: Set<CGWindowID> = []

    deinit {
        if let observer = appActivationObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(observer)
        }
    }

    private var config = InstantReplayConfig()
    private var assetWriter: AVAssetWriter?
    private var videoInput: AVAssetWriterInput?
    private var pixelBufferAdaptor: AVAssetWriterInputPixelBufferAdaptor?

    private var startupFrame: AsyncThrowingStream<Void, Error>.Continuation?
    private var lastVideoFrame: CVPixelBuffer?
    private var pendingVideoFrame: (frame: CVPixelBuffer, time: CMTime)?
    private var idleFrameTimer: DispatchSourceTimer?

    private var lastSystemAudioEndTime: CMTime = .zero
    private let silenceFormatDescription = DirectAudioMixer.makeOutputFormatDescription()
    private var cachedSilenceBuffer: (frameCount: Int, buffer: CMSampleBuffer)?

    private let micCaptureSessionLock = NSLock()
    private var micCaptureSessionStorage: AVCaptureSession?
    private var micCaptureSession: AVCaptureSession? {
        get {
            micCaptureSessionLock.lock()
            defer { micCaptureSessionLock.unlock() }
            return micCaptureSessionStorage
        }
        set {
            micCaptureSessionLock.lock()
            defer { micCaptureSessionLock.unlock() }
            micCaptureSessionStorage = newValue
        }
    }
    private var micAudioOutput: AVCaptureAudioDataOutput?
    private var micPendingStartTime: CMTime?
    private var firstMicTime: CMTime?
    private var lastMicWriteEndTime: CMTime?

    private let videoQueue = DispatchQueue(label: "com.porabuild.poratake.instant-replay.video")
    private let audioQueue = DispatchQueue(label: "com.porabuild.poratake.instant-replay.audio")
    private let micQueue = DispatchQueue(label: "com.porabuild.poratake.instant-replay.mic")
    private let writerQueue = DispatchQueue(label: "com.porabuild.poratake.instant-replay.writer")
    private let saveQueue = DispatchQueue(label: "com.porabuild.poratake.instant-replay.save", qos: .utility)

    var onStateChanged: (@MainActor (InstantReplayStatusPayload) -> Void)?
    var onError: (@MainActor (String, String, Bool) -> Void)?

    private func withStateLock<T>(_ body: () throws -> T) rethrows -> T {
        stateLock.lock()
        defer { stateLock.unlock() }
        return try body()
    }

    func getStatus() -> InstantReplayStatusPayload {
        let snapshot = withStateLock {
            (
                active: shared.active,
                ring: shared.ringBuffer,
                targetDuration: shared.targetDurationSeconds,
                codec: shared.codecName,
                hardware: shared.hardwareAccelerated,
                saving: shared.saving
            )
        }
        let ringStats = snapshot.ring?.stats
        return InstantReplayStatusPayload(
            active: snapshot.active,
            bufferedSeconds: ringStats?.bufferedSeconds ?? 0,
            targetDurationSeconds: snapshot.targetDuration,
            ramBytes: ringStats?.ramBytes ?? 0,
            diskBytes: ringStats?.diskBytes ?? 0,
            codec: snapshot.codec,
            hardware: snapshot.hardware,
            saving: snapshot.saving
        )
    }

    @MainActor private var activeStartTask: Task<InstantReplayStatusPayload, Error>?
    @MainActor private var recoveryTask: Task<Void, Never>?
    @MainActor private var recovery = InstantReplayRecovery()
    @MainActor private var startupFailure: Error?
    @MainActor private lazy var systemChanges = SystemChangeObserver()

    @MainActor
    func start(_ requestedConfig: InstantReplayConfig) async throws -> InstantReplayStatusPayload {
        guard activeStartTask == nil else {
            throw RecorderError.invalidState("Instant replay is already starting")
        }
        cancelRecovery()
        let pendingRecovery = recoveryTask
        let startTask: Task<InstantReplayStatusPayload, Error> = Task { @MainActor in
            await pendingRecovery?.value
            return try await self.beginSession(requestedConfig)
        }
        activeStartTask = startTask
        defer {
            activeStartTask = nil
        }
        return try await startTask.value
    }

    @MainActor
    func stop() async -> InstantReplayStatusPayload {
        cancelRecovery()
        let pendingStart = activeStartTask
        await recoveryTask?.value
        _ = try? await pendingStart?.value
        return await endSession()
    }

    func discardBuffer() {
        withStateLock { shared.ringBuffer }?.reset()
    }

    @MainActor
    private func beginSession(_ requestedConfig: InstantReplayConfig) async throws -> InstantReplayStatusPayload {
        let canStart = withStateLock { () -> Bool in
            guard !shared.active, !shared.starting, !shared.stopping else { return false }
            shared.starting = true
            shared.sessionID &+= 1
            shared.targetDurationSeconds = requestedConfig.bufferDurationSeconds
            return true
        }
        guard canStart else {
            throw RecorderError.invalidState("Instant replay is already starting, active, or stopping")
        }

        config = requestedConfig
        startupFailure = nil
        do {
            try await startCapture(requestedConfig)
        } catch {
            await rollbackFailedStart()
            throw error
        }
        let currentStatus = getStatus()
        onStateChanged?(currentStatus)
        return currentStatus
    }

    @MainActor
    private func endSession() async -> InstantReplayStatusPayload {
        guard claimSessionEnd() else { return getStatus() }
        return await finishSession()
    }

    private func claimSessionEnd() -> Bool {
        withStateLock {
            guard shared.active, !shared.stopping else { return false }
            shared.stopping = true
            shared.active = false
            return true
        }
    }

    @MainActor
    private func finishSession() async -> InstantReplayStatusPayload {
        streamFailures.markStopping()
        await teardownActiveCapture()
        hudPanel.hide()

        let finalStatus = getStatus()
        onStateChanged?(finalStatus)
        return finalStatus
    }

    @MainActor
    private func cancelRecovery() {
        recovery.cancel()
        systemChanges.stop()
    }

    @MainActor
    private func handleSystemChange() {
        guard recovery.systemChanged() else { return }
        recoveryTask = Task { @MainActor in
            await self.runRecovery()
        }
    }

    @MainActor
    private func runRecovery() async {
        while recovery.takeAttempt() {
            await attemptRecovery()
        }
        recoveryTask = nil
    }

    @MainActor
    private func attemptRecovery() async {
        do {
            _ = try await beginSession(config)
            guard recovery.succeeded(at: ProcessInfo.processInfo.systemUptime) else {
                _ = await endSession()
                return
            }
            systemChanges.stop()
        } catch {
            guard recovery.isPending,
                  InstantReplayFailureDisposition(error: error, source: .stream) == .fatal else { return }
            cancelRecovery()
            onError?("CAPTURE_ERROR", error.localizedDescription, true)
        }
    }

    @MainActor
    func save(outputPath: String, durationSeconds: Int?) async throws -> InstantReplaySaveResultPayload {
        let prepared = try withStateLock { () -> (InstantReplayRingBuffer, String?) in
            guard shared.active, !shared.stopping, let ring = shared.ringBuffer else {
                throw RecorderError.invalidState("Instant replay is not active")
            }
            guard !shared.saving else {
                throw RecorderError.invalidState("A replay save is already in progress")
            }
            shared.saving = true
            return (ring, shared.codecName)
        }
        defer {
            withStateLock { shared.saving = false }
        }

        let snapshot: InstantReplaySaveSnapshot
        do {
            snapshot = try prepared.0.snapshotForSave(durationOverrideSeconds: durationSeconds)
        } catch {
            throw RecorderError.invalidState(error.localizedDescription)
        }

        let outputURL = URL(fileURLWithPath: outputPath)
        let savedFile: InstantReplaySavedFile = try await withCheckedThrowingContinuation { continuation in
            saveQueue.async {
                do {
                    let result = try snapshot.write(to: outputURL)
                    continuation.resume(returning: result)
                } catch {
                    continuation.resume(throwing: RecorderError.capture(error.localizedDescription))
                }
            }
        }

        hudPanel.triggerSavedFlash()
        return InstantReplaySaveResultPayload(
            outputPath: outputPath,
            durationMs: savedFile.durationMilliseconds,
            bytesWritten: savedFile.bytesWritten,
            codec: prepared.1
        )
    }

    @MainActor
    func configure(_ update: InstantReplayConfigureUpdate) throws -> InstantReplayStatusPayload {
        applyConfigUpdate(update)

        let (isActive, ring, audioEnabled) = withStateLock {
            (shared.active, shared.ringBuffer, shared.audioEnabled)
        }

        if isActive {
            ring?.reconfigure(
                maxDurationSeconds: config.bufferDurationSeconds,
                maxRamBytes: config.maxRamMb * 1024 * 1024,
                diskSpillEnabled: config.diskSpillEnabled
            )
            withStateLock {
                shared.targetDurationSeconds = config.bufferDurationSeconds
            }

            if audioEnabled {
                if let includeAudio = update.includeAudio {
                    let mixer = withStateLock { () -> DirectAudioMixer? in
                        shared.systemAudioActive = includeAudio
                        return shared.directAudioMixer
                    }
                    mixer?.setSourceActive(.system, includeAudio)
                }
                let micChanged = update.micEnabled != nil
                    || update.micDeviceId != nil
                    || update.clearMicDeviceId
                    || update.micDeviceName != nil
                    || update.clearMicDeviceName
                if micChanged {
                    try applyLiveMicrophoneConfig()
                }
            }

            hudPanel.update(
                visible: true,
                mode: config.hudMode,
                corner: config.hudCorner,
                label: ReplayHudState.defaultLabel(durationSeconds: config.bufferDurationSeconds),
                dark: config.dark,
                accentColorHex: config.accentColor,
                clearAccentColor: update.clearAccentColor
            )
            let updatedStatus = getStatus()
            onStateChanged?(updatedStatus)
            return updatedStatus
        }

        withStateLock {
            shared.targetDurationSeconds = config.bufferDurationSeconds
        }
        hudPanel.update(
            visible: false,
            mode: config.hudMode,
            corner: config.hudCorner,
            label: ReplayHudState.defaultLabel(durationSeconds: config.bufferDurationSeconds),
            dark: config.dark,
            accentColorHex: config.accentColor,
            clearAccentColor: update.clearAccentColor
        )
        return getStatus()
    }

    @MainActor
    func setHud(_ update: InstantReplayHudUpdate) -> Bool {
        if let mode = update.hudMode {
            config.hudMode = mode
        }
        if let corner = update.hudCorner {
            config.hudCorner = corner
        }
        if let dark = update.dark {
            config.dark = dark
        }
        if update.clearAccentColor {
            config.accentColor = nil
        } else if let accentColor = update.accentColor {
            config.accentColor = accentColor
        }

        hudPanel.update(
            visible: update.visible,
            mode: update.hudMode,
            corner: update.hudCorner,
            label: update.label,
            dark: update.dark,
            accentColorHex: update.accentColor,
            clearAccentColor: update.clearAccentColor,
            savedFlash: update.savedFlash
        )
        return hudPanel.isPanelVisible
    }

    private func applyConfigUpdate(_ update: InstantReplayConfigureUpdate) {
        if let seconds = update.bufferDurationSeconds {
            config.bufferDurationSeconds = seconds
        }
        if let ramMb = update.maxRamMb {
            config.maxRamMb = ramMb
        }
        if let spill = update.diskSpillEnabled {
            config.diskSpillEnabled = spill
        }
        if let mode = update.hudMode {
            config.hudMode = mode
        }
        if let corner = update.hudCorner {
            config.hudCorner = corner
        }
        if let dark = update.dark {
            config.dark = dark
        }
        if update.clearAccentColor {
            config.accentColor = nil
        } else if let accentColor = update.accentColor {
            config.accentColor = accentColor
        }
        if let includeAudio = update.includeAudio {
            config.includeAudio = includeAudio
        }
        if let micEnabled = update.micEnabled {
            config.micEnabled = micEnabled
        }
        if update.clearMicDeviceId {
            config.micDeviceId = nil
        } else if let micDeviceId = update.micDeviceId {
            config.micDeviceId = micDeviceId
        }
        if update.clearMicDeviceName {
            config.micDeviceName = nil
        } else if let micDeviceName = update.micDeviceName {
            config.micDeviceName = micDeviceName
        }
    }

    private func applyLiveMicrophoneConfig() throws {
        if !config.micEnabled {
            stopMicrophoneCapture()
            let mixer = withStateLock { () -> DirectAudioMixer? in
                shared.micAudioActive = false
                return shared.directAudioMixer
            }
            mixer?.setSourceActive(.mic, false)
            return
        }

        if micCaptureSession != nil {
            try swapMicrophoneDevice(deviceId: config.micDeviceId, deviceName: config.micDeviceName)
        } else {
            let startPosition = currentScreenTimelinePosition()
            try setupMicrophoneCaptureForReplay(at: startPosition) {
                try setupMicrophoneCapture(deviceId: config.micDeviceId, deviceName: config.micDeviceName)
            }
        }
        let mixer = withStateLock { () -> DirectAudioMixer? in
            shared.micAudioActive = true
            return shared.directAudioMixer
        }
        mixer?.setSourceActive(.mic, true)
    }

    @MainActor
    private func startCapture(_ config: InstantReplayConfig) async throws {
        #if RECORDING_TIMELINE_TEST
        if let testCapture {
            try await testCapture(config)
            return try activateSession()
        }
        #endif
        let hudWindowID = hudPanel.prepare()
        let content = try await SCShareableContent.excludingDesktopWindows(
            false,
            onScreenWindowsOnly: false
        )
        let displayID = try recordingDisplayID(
            available: content.displays.map(\.displayID),
            windowDisplayID: nil,
            requestedDisplayID: config.displayID,
            mainDisplayID: CGMainDisplayID()
        )
        guard let display = content.displays.first(where: { $0.displayID == displayID }) else {
            throw RecorderError.configuration("No display found")
        }

        let targetScreen = NSScreen.screens.first { screen in
            (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID) == display.displayID
        }
        let scaleFactor = targetScreen?.backingScaleFactor ?? 2.0
        let frameRate = effectiveFrameRate(
            configured: config.frameRate,
            maximum: targetScreen?.maximumFramesPerSecond
        )

        let nativeWidth = Int(CGFloat(display.width) * scaleFactor)
        let nativeHeight = Int(CGFloat(display.height) * scaleFactor)
        let scaled = RecordingEncoding.resolveScaledDimensions(
            sourceWidth: nativeWidth,
            sourceHeight: nativeHeight,
            maxWidth: config.outputWidth,
            maxHeight: config.outputHeight
        )
        let isDownscaled = scaled.width < RecordingEncoding.roundEvenAtLeastTwo(nativeWidth)
            || scaled.height < RecordingEncoding.roundEvenAtLeastTwo(nativeHeight)

        hudPanel.update(
            visible: true,
            mode: config.hudMode,
            corner: config.hudCorner,
            label: ReplayHudState.defaultLabel(durationSeconds: config.bufferDurationSeconds),
            dark: config.dark,
            accentColorHex: config.accentColor,
            clearAccentColor: config.accentColor == nil,
            displayID: display.displayID,
            updateDisplayID: true
        )

        let excludedWindowIDs = Set(RecordingCaptureWindowRegistry.shared.currentWindowIDs() + [hudWindowID].compactMap { $0 })
        let excludedWindows = content.windows.filter { excludedWindowIDs.contains($0.windowID) }
        let useActiveWindow = config.captureMode == "active-window"
        let excludedPIDs = Set(config.excludedPids.map { pid_t($0) } + [ProcessInfo.processInfo.processIdentifier])
        let filter: SCContentFilter
        if useActiveWindow,
           let frontmost = NSWorkspace.shared.frontmostApplication,
           let window = Self.resolveEligibleWindow(
               from: content.windows,
               activePID: frontmost.processIdentifier,
               excludedPIDs: excludedPIDs,
               excludedWindowIDs: excludedWindowIDs
           ) {
            filter = SCContentFilter(desktopIndependentWindow: window)
            activeWindowID = window.windowID
        } else {
            filter = SCContentFilter(display: display, excludingWindows: excludedWindows)
            activeWindowID = nil
        }

        let needsAudio = config.includeAudio || config.micEnabled
        let streamConfig = SCStreamConfiguration()
        streamConfig.width = scaled.width
        streamConfig.height = scaled.height
        streamConfig.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(frameRate))
        streamConfig.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        streamConfig.showsCursor = config.captureCursor
        streamConfig.queueDepth = 8
        streamConfig.colorSpaceName = CGColorSpace.sRGB
        streamConfig.colorMatrix = kCVImageBufferYCbCrMatrix_ITU_R_709_2
        if #available(macOS 14.0, *) {
            streamConfig.captureResolution = .best
            if useActiveWindow {
                streamConfig.preservesAspectRatio = true
            }
        }
        if #available(macOS 13.0, *) {
            streamConfig.capturesAudio = needsAudio
            streamConfig.sampleRate = 48000
            streamConfig.channelCount = 2
            streamConfig.scalesToFit = isDownscaled || useActiveWindow
        }

        let encoders = RecordingEncoding.probeEncoders()
        let hasHardwareHEVC = encoders.contains { $0.codec == "hevc" && $0.hardware }
        let resolvedCodec = RecordingEncoding.resolveCodec(
            requested: config.codec,
            mode: "direct",
            container: "mp4",
            hasHardwareHEVC: hasHardwareHEVC
        )
        let isHardware = encoders.contains { $0.codec == resolvedCodec.name && $0.hardware }

        var videoSettings = RecordingEncoding.videoOutputSettings(
            codec: resolvedCodec.avCodec,
            width: scaled.width,
            height: scaled.height,
            frameRate: frameRate,
            bitrateKbps: config.bitrateKbps,
            qualityPreset: config.qualityPreset,
            requestedCodec: config.codec ?? "auto",
            codecName: resolvedCodec.name
        )
        if var compression = videoSettings[AVVideoCompressionPropertiesKey] as? [String: Any] {
            compression[AVVideoMaxKeyFrameIntervalKey] = frameRate * 2
            compression[AVVideoAllowFrameReorderingKey] = false
            videoSettings[AVVideoCompressionPropertiesKey] = compression
        }

        let writer = AVAssetWriter(contentType: .mpeg4Movie)
        writer.outputFileTypeProfile = .mpeg4AppleHLS
        writer.preferredOutputSegmentInterval = Self.segmentInterval
        writer.initialSegmentStartTime = .zero
        writer.delegate = self

        let createdVideoInput = AVAssetWriterInput(mediaType: .video, outputSettings: videoSettings)
        createdVideoInput.expectsMediaDataInRealTime = true
        guard writer.canAdd(createdVideoInput) else {
            throw RecorderError.configuration("Cannot configure video input for instant replay")
        }
        writer.add(createdVideoInput)

        let createdAdaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: createdVideoInput,
            sourcePixelBufferAttributes: nil
        )

        var createdAudioInput: AVAssetWriterInput?
        if needsAudio {
            let input = AVAssetWriterInput(mediaType: .audio, outputSettings: Self.audioOutputSettings)
            input.expectsMediaDataInRealTime = true
            guard writer.canAdd(input) else {
                throw RecorderError.configuration("Cannot configure audio input for instant replay")
            }
            writer.add(input)
            createdAudioInput = input
        }

        let ringBuffer = InstantReplayRingBuffer(
            maxDurationSeconds: config.bufferDurationSeconds,
            maxRamBytes: config.maxRamMb * 1024 * 1024,
            diskSpillEnabled: config.diskSpillEnabled
        )

        assetWriter = writer
        videoInput = createdVideoInput
        pixelBufferAdaptor = createdAdaptor
        lastVideoFrame = nil
        pendingVideoFrame = nil
        lastSystemAudioEndTime = .zero
        micPendingStartTime = nil
        firstMicTime = nil
        lastMicWriteEndTime = nil

        withStateLock {
            shared.activeWriterID = ObjectIdentifier(writer)
            shared.ringBuffer = ringBuffer
            shared.audioEnabled = needsAudio
            shared.audioInput = createdAudioInput
            shared.audioSessionStarted = false
            shared.audioStartClaimed = false
            shared.systemAudioActive = config.includeAudio
            shared.micAudioActive = config.micEnabled
            shared.codecName = resolvedCodec.name
            shared.hardwareAccelerated = isHardware
            shared.targetDurationSeconds = config.bufferDurationSeconds
            shared.sessionStarted = false
            shared.firstFrameTime = nil
            shared.lastFrameTime = .zero
            shared.videoFrameCount = 0
            shared.lastVideoTime = .zero
        }

        guard writer.startWriting() else {
            throw RecorderError.capture(
                "Failed to start instant replay writer: \(writer.error?.localizedDescription ?? "unknown error")"
            )
        }

        if config.micEnabled {
            try setupMicrophoneCaptureForReplay(at: .zero) {
                try setupMicrophoneCapture(deviceId: config.micDeviceId, deviceName: config.micDeviceName)
            }
        }

        let preparedStream = SCStream(filter: filter, configuration: streamConfig, delegate: self)
        withStateLock { shared.stream = preparedStream }
        streamFailures.activate(ObjectIdentifier(preparedStream))

        try preparedStream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
        if needsAudio {
            if #available(macOS 13.0, *) {
                try preparedStream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
            }
        }

        try await startScreenStream {
            try await preparedStream.startCapture()
        }

        if useActiveWindow {
            startActiveWindowObserver(
                initialWindowID: activeWindowID,
                excludedPIDs: excludedPIDs,
                excludedWindowIDs: excludedWindowIDs
            )
        }
        startIdleFrameTimer()
    }

    @MainActor
    private static func resolveEligibleWindow(
        from windows: [SCWindow],
        activePID: pid_t,
        excludedPIDs: Set<pid_t>,
        excludedWindowIDs: Set<CGWindowID>
    ) -> SCWindow? {
        let candidates = windows.compactMap { window -> ReplayWindowCandidate? in
            guard let pid = window.owningApplication?.processID else { return nil }
            return ReplayWindowCandidate(
                windowID: window.windowID,
                ownerPID: pid,
                layer: window.windowLayer,
                isOnScreen: window.isOnScreen,
                width: window.frame.width,
                height: window.frame.height
            )
        }
        guard let selected = InstantReplayWindowSelection.selectActiveWindow(
            from: candidates,
            activePID: activePID,
            excludedPIDs: excludedPIDs,
            excludedWindowIDs: excludedWindowIDs
        ) else {
            return nil
        }
        return windows.first(where: { $0.windowID == selected.windowID })
    }

    @MainActor
    private func startActiveWindowObserver(
        initialWindowID: CGWindowID?,
        excludedPIDs: Set<pid_t>,
        excludedWindowIDs: Set<CGWindowID>
    ) {
        stopActiveWindowObserver()
        activeWindowID = initialWindowID
        activeWindowExcludedPIDs = excludedPIDs
        activeWindowExcludedIDs = excludedWindowIDs
        appActivationObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let app = notification.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication else {
                return
            }
            let pid = app.processIdentifier
            Task { @MainActor [weak self] in
                await self?.updateActiveWindowFilter(for: pid)
            }
        }
    }

    @MainActor
    private func stopActiveWindowObserver() {
        activeWindowUpdateGeneration &+= 1
        if let observer = appActivationObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(observer)
            appActivationObserver = nil
        }
        activeWindowID = nil
        activeWindowExcludedPIDs = []
        activeWindowExcludedIDs = []
    }

    @MainActor
    private func updateActiveWindowFilter(for pid: pid_t) async {
        guard appActivationObserver != nil,
              !activeWindowExcludedPIDs.contains(pid),
              let stream = withStateLock({ shared.stream }) else {
            return
        }
        activeWindowUpdateGeneration &+= 1
        let generation = activeWindowUpdateGeneration
        guard let content = try? await SCShareableContent.excludingDesktopWindows(
            false,
            onScreenWindowsOnly: true
        ) else {
            return
        }
        guard generation == activeWindowUpdateGeneration,
              appActivationObserver != nil,
              withStateLock({ shared.stream }) === stream,
              let window = Self.resolveEligibleWindow(
                  from: content.windows,
                  activePID: pid,
                  excludedPIDs: activeWindowExcludedPIDs,
                  excludedWindowIDs: activeWindowExcludedIDs
              ),
              window.windowID != activeWindowID else {
            return
        }
        do {
            try await stream.updateContentFilter(SCContentFilter(desktopIndependentWindow: window))
            guard generation == activeWindowUpdateGeneration, appActivationObserver != nil else {
                return
            }
            activeWindowID = window.windowID
        } catch {
            return
        }
    }

    @MainActor
    private func startScreenStream(_ start: @MainActor () async throws -> Void) async throws {
        let (frames, signal) = AsyncThrowingStream<Void, Error>.makeStream(bufferingPolicy: .bufferingNewest(1))
        videoQueue.sync {
            startupFrame = signal
            withStateLock { shared.acceptingStartupFrames = true }
        }
        defer {
            videoQueue.sync {
                startupFrame?.finish()
                startupFrame = nil
                withStateLock { shared.acceptingStartupFrames = false }
            }
        }
        try await start()
        try await withThrowingTaskGroup(of: Void.self) { group in
            group.addTask {
                var iterator = frames.makeAsyncIterator()
                guard try await iterator.next() != nil else { throw CancellationError() }
            }
            group.addTask {
                try await Task.sleep(nanoseconds: 8_000_000_000)
                throw RecorderError.capture("Timed out waiting for the first instant replay frame")
            }
            defer { group.cancelAll() }
            try await group.next()
        }
        try activateSession()
    }

    @MainActor
    private func activateSession() throws {
        if let startupFailure { throw startupFailure }
        withStateLock {
            shared.starting = false
            shared.active = true
        }
    }

    private func startIdleFrameTimer() {
        videoQueue.sync {
            idleFrameTimer?.cancel()
            let timer = DispatchSource.makeTimerSource(queue: videoQueue)
            timer.schedule(deadline: .now() + 1.0, repeating: 1.0, leeway: .milliseconds(100))
            timer.setEventHandler { [weak self] in
                self?.appendIdleFrameIfNeeded()
            }
            idleFrameTimer = timer
            timer.resume()
        }
    }

    private func stopIdleFrameTimer() {
        videoQueue.sync {
            idleFrameTimer?.cancel()
            idleFrameTimer = nil
        }
    }

    private func appendIdleFrameIfNeeded() {
        guard #available(macOS 13.0, *) else { return }
        let snapshot = withStateLock {
            (
                active: shared.active,
                sessionStarted: shared.sessionStarted,
                firstTime: shared.firstFrameTime,
                lastVideoTime: shared.lastVideoTime,
                stream: shared.stream
            )
        }
        guard snapshot.active,
              snapshot.sessionStarted,
              let origin = snapshot.firstTime,
              let clock = snapshot.stream?.synchronizationClock,
              let frame = lastVideoFrame else {
            return
        }
        let now = CMClockGetTime(clock)
        guard now.isNumeric else { return }
        let rawPts = CMTimeSubtract(now, origin)
        guard rawPts.isNumeric else { return }
        let candidatePts = CMTimeSubtract(rawPts, CMTime(value: 50, timescale: 1000))
        let threshold = CMTimeAdd(snapshot.lastVideoTime, CMTime(value: 900, timescale: 1000))
        guard CMTimeCompare(candidatePts, threshold) >= 0 else { return }
        appendPixelBufferToWriter(frame, at: candidatePts)
    }

    @MainActor
    private func rollbackFailedStart() async {
        withStateLock {
            shared.starting = false
            shared.active = false
            shared.stopping = true
        }
        await teardownActiveCapture()
        hudPanel.hide()
    }

    @MainActor
    private func teardownActiveCapture() async {
        stopActiveWindowObserver()
        stopIdleFrameTimer()
        stopMicrophoneCapture()

        let activeStream = withStateLock { () -> SCStream? in
            let current = shared.stream
            shared.stream = nil
            shared.activeWriterID = nil
            return current
        }
        try? await activeStream?.stopCapture()

        waitForPendingSamples()

        let (mixerToCancel, audioQueueToCancel, ringToReset) = withStateLock {
            (shared.directAudioMixer, shared.audioBufferQueue, shared.ringBuffer)
        }
        mixerToCancel?.cancel()
        audioQueueToCancel?.cancel()

        if assetWriter?.status == .writing {
            assetWriter?.cancelWriting()
        }

        ringToReset?.reset()
        resetState()
    }

    private func waitForPendingSamples() {
        videoQueue.sync {}
        audioQueue.sync {}
        micQueue.sync {}
        writerQueue.sync {}
    }

    private func resetState() {
        assetWriter = nil
        videoInput = nil
        pixelBufferAdaptor = nil
        lastVideoFrame = nil
        pendingVideoFrame = nil
        lastSystemAudioEndTime = .zero
        cachedSilenceBuffer = nil
        micPendingStartTime = nil
        firstMicTime = nil
        lastMicWriteEndTime = nil
        _ = streamFailures.close()
        withStateLock {
            let targetDuration = shared.targetDurationSeconds
            let nextSession = shared.sessionID
            shared = SharedState()
            shared.targetDurationSeconds = targetDuration
            shared.sessionID = nextSession
        }
    }

    func assetWriter(
        _ writer: AVAssetWriter,
        didOutputSegmentData segmentData: Data,
        segmentType: AVAssetSegmentType,
        segmentReport: AVAssetSegmentReport?
    ) {
        let ring = withStateLock { () -> InstantReplayRingBuffer? in
            guard shared.activeWriterID == ObjectIdentifier(writer) else { return nil }
            return shared.ringBuffer
        }
        guard let ring else { return }

        switch segmentType {
        case .initialization:
            ring.setInitSegment(segmentData)
        case .separable:
            let hint = Self.segmentDurationMsHint(from: segmentReport)
            ring.pushFragment(segmentData, durationMsHint: hint)
        @unknown default:
            return
        }
    }

    private static func segmentDurationMsHint(from report: AVAssetSegmentReport?) -> UInt64? {
        guard let trackReports = report?.trackReports, !trackReports.isEmpty else { return nil }
        var maxMs: UInt64 = 0
        for trackReport in trackReports {
            let duration = trackReport.duration
            guard duration.isNumeric, CMTimeCompare(duration, .zero) > 0 else { continue }
            let seconds = CMTimeGetSeconds(duration)
            guard seconds.isFinite, seconds > 0 else { continue }
            let ms = UInt64((seconds * 1000.0).rounded())
            if ms > maxMs {
                maxMs = ms
            }
        }
        return maxMs > 0 ? maxMs : nil
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        let streamID = ObjectIdentifier(stream)
        guard streamFailures.enqueue(error, from: streamID) else { return }
        Task { @MainActor [weak self] in
            guard let self else { return }
            for failure in self.streamFailures.drain(from: streamID) where !failure.duringStop {
                self.handleFailure(failure.error, source: .stream)
            }
        }
    }

    private func reportPipelineFailure(_ error: Error, sessionID: UInt64) {
        Task { @MainActor [weak self] in
            guard let self, self.withStateLock({ self.shared.sessionID }) == sessionID else { return }
            self.handleFailure(error, source: .pipeline)
        }
    }

    @MainActor
    private func handleFailure(_ error: Error, source: InstantReplayFailureSource) {
        if withStateLock({ shared.starting }) {
            startupFailure = startupFailure ?? error
            videoQueue.sync {
                startupFrame?.finish(throwing: error)
                startupFrame = nil
            }
            return
        }
        guard claimSessionEnd() else { return }

        let disposition = InstantReplayFailureDisposition(error: error, source: source)
        switch disposition {
        case .fatal:
            cancelRecovery()
        case .interrupted:
            let isActiveWindow = config.captureMode == "active-window"
            recovery.interrupted(at: ProcessInfo.processInfo.systemUptime, bypassCooldown: isActiveWindow)
            systemChanges.start(includeAppActivation: isActiveWindow) { [weak self] in self?.handleSystemChange() }
        }
        onError?("CAPTURE_ERROR", error.localizedDescription, disposition == .fatal)
        recoveryTask = Task { @MainActor in
            _ = await self.finishSession()
            await self.runRecovery()
        }
    }

    func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard streamFailures.isCurrent(ObjectIdentifier(stream)) else { return }
        guard CMSampleBufferDataIsReady(sampleBuffer) else { return }
        switch type {
        case .screen:
            handleScreenSample(sampleBuffer)
        case .audio:
            if #available(macOS 13.0, *) {
                handleAudioSample(sampleBuffer)
            }
        @unknown default:
            return
        }
    }

    private func handleScreenSample(_ sampleBuffer: CMSampleBuffer) {
        guard !ScreenCaptureFrame.isStopped(sampleBuffer) else { return }
        let currentTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        guard currentTime.isNumeric else { return }

        let action = withStateLock { () -> (isFirst: Bool, firstTime: CMTime)? in
            guard shared.active || shared.acceptingStartupFrames else { return nil }
            if !shared.sessionStarted {
                guard ScreenCaptureFrame.canAnchorTimeline(sampleBuffer, type: .screen) else { return nil }
                shared.firstFrameTime = currentTime
                shared.sessionStarted = true
                return (true, currentTime)
            }
            guard let first = shared.firstFrameTime else { return nil }
            return (false, first)
        }
        guard let action else { return }

        if action.isFirst {
            assetWriter?.startSession(atSourceTime: .zero)
            startAudioMixerIfReady()
        }

        var presentationTime = CMTimeSubtract(currentTime, action.firstTime)
        if CMTimeCompare(presentationTime, .zero) < 0 {
            presentationTime = .zero
        }
        withStateLock {
            shared.lastFrameTime = currentTime
        }

        guard let imageBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        appendPixelBufferToWriter(imageBuffer, at: presentationTime)

        if let startup = startupFrame {
            if let writer = assetWriter, writer.status == .failed {
                startup.finish(throwing: RecorderError.capture(
                    writer.error?.localizedDescription ?? "Failed to write first instant replay frame"
                ))
            } else {
                startup.yield(())
                startup.finish()
            }
            startupFrame = nil
        }
    }

    private func appendPixelBufferToWriter(_ frame: CVPixelBuffer, at presentationTime: CMTime) {
        guard presentationTime.isNumeric, CMTimeCompare(presentationTime, .zero) >= 0 else { return }
        guard let videoInput, let pixelBufferAdaptor else { return }

        let (frameCount, lastTime) = withStateLock {
            (shared.videoFrameCount, shared.lastVideoTime)
        }
        if frameCount > 0 && CMTimeCompare(presentationTime, lastTime) <= 0 {
            return
        }
        if let pending = pendingVideoFrame, CMTimeCompare(presentationTime, pending.time) <= 0 {
            return
        }

        writerQueue.sync {
            if let pending = pendingVideoFrame {
                guard appendVideoFrame(pending.frame, at: pending.time, input: videoInput, adaptor: pixelBufferAdaptor) else {
                    pendingVideoFrame = (frame, presentationTime)
                    return
                }
                pendingVideoFrame = nil
            }
            if !appendVideoFrame(frame, at: presentationTime, input: videoInput, adaptor: pixelBufferAdaptor) {
                pendingVideoFrame = (frame, presentationTime)
            }
        }
        reportFailedVideoWriter()
    }

    private func reportFailedVideoWriter() {
        guard let writer = assetWriter, writer.status == .failed else { return }
        let sessionID = withStateLock { shared.sessionID }
        reportPipelineFailure(
            writer.error ?? RecorderError.capture("Instant replay video writer stopped unexpectedly"),
            sessionID: sessionID
        )
    }

    private func appendVideoFrame(
        _ frame: CVPixelBuffer,
        at time: CMTime,
        input: AVAssetWriterInput,
        adaptor: AVAssetWriterInputPixelBufferAdaptor
    ) -> Bool {
        guard assetWriter?.status == .writing,
              input.isReadyForMoreMediaData,
              adaptor.append(frame, withPresentationTime: time) else {
            return false
        }
        withStateLock {
            shared.videoFrameCount += 1
            shared.lastVideoTime = time
        }
        lastVideoFrame = frame
        return true
    }

    private func startAudioMixerIfReady() {
        guard let writer = assetWriter else { return }
        let claim = withStateLock { () -> (AVAssetWriterInput, Bool, Bool, UInt64)? in
            guard shared.sessionStarted,
                  shared.audioEnabled,
                  !shared.audioStartClaimed,
                  let input = shared.audioInput else {
                return nil
            }
            shared.audioStartClaimed = true
            return (input, shared.systemAudioActive, shared.micAudioActive, shared.sessionID)
        }
        guard let (input, systemActive, micActive, sessionID) = claim else { return }

        let queue = AudioBufferQueue(
            writer: writer,
            input: input,
            prefix: { [weak self] buffer, duration in self?.silencePrefix(buffer, fitting: duration) },
            adjust: { [weak self] buffer, time in self?.createAdjustedSampleBuffer(buffer, newTime: time) },
            onWrite: { _ in },
            onFailure: { [weak self] error in
                self?.reportPipelineFailure(error, sessionID: sessionID)
            }
        )
        guard let mixer = DirectAudioMixer(
            outputQueue: queue,
            systemActive: systemActive,
            micActive: micActive
        ) else {
            queue.reportFailure(RecorderError.capture("Could not initialize instant replay audio mixer"))
            return
        }

        let (latestSystem, latestMic) = withStateLock { () -> (Bool, Bool) in
            shared.audioBufferQueue = queue
            shared.directAudioMixer = mixer
            shared.audioSessionStarted = true
            return (shared.systemAudioActive, shared.micAudioActive)
        }
        if latestSystem != systemActive {
            mixer.setSourceActive(.system, latestSystem)
        }
        if latestMic != micActive {
            mixer.setSourceActive(.mic, latestMic)
        }
    }

    @available(macOS 13.0, *)
    private func handleAudioSample(_ sampleBuffer: CMSampleBuffer) {
        let currentTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        guard currentTime.isNumeric else { return }

        let stateSnapshot = withStateLock {
            (
                accepting: shared.active || shared.acceptingStartupFrames,
                sessionStarted: shared.sessionStarted,
                firstTime: shared.firstFrameTime,
                audioEnabled: shared.audioEnabled,
                systemActive: shared.systemAudioActive,
                micActive: shared.micAudioActive
            )
        }
        guard stateSnapshot.accepting,
              stateSnapshot.sessionStarted,
              stateSnapshot.audioEnabled,
              let firstTime = stateSnapshot.firstTime else {
            return
        }

        startAudioMixerIfReady()
        let (errorQueue, mixer) = withStateLock { (shared.audioBufferQueue, shared.directAudioMixer) }
        guard let errorQueue, let mixer else { return }

        if !stateSnapshot.systemActive {
            if !stateSnapshot.micActive {
                var silenceTime = CMTimeSubtract(currentTime, firstTime)
                if CMTimeCompare(silenceTime, .zero) < 0 {
                    silenceTime = .zero
                }
                appendMutedSystemAudioPlaceholder(for: sampleBuffer, at: silenceTime, mixer: mixer)
            }
            return
        }

        guard let interleaved = interleavedAudioSampleBuffer(sampleBuffer) else {
            errorQueue.reportFailure(RecorderError.capture("Could not normalize system audio for instant replay"))
            return
        }

        var presentationTime = CMTimeSubtract(currentTime, firstTime)
        var timedSample = interleaved
        if CMTimeCompare(presentationTime, .zero) < 0 {
            do {
                guard let suffix = try audioSuffix(interleaved, atOrAfter: firstTime) else { return }
                timedSample = suffix
                presentationTime = CMTimeSubtract(CMSampleBufferGetPresentationTimeStamp(suffix), firstTime)
            } catch {
                errorQueue.reportFailure(error)
                return
            }
        }
        appendDirectSystemAudio(timedSample, at: presentationTime, mixer: mixer, errorQueue: errorQueue)
    }

    private func appendMutedSystemAudioPlaceholder(
        for sampleBuffer: CMSampleBuffer,
        at time: CMTime,
        mixer: DirectAudioMixer
    ) {
        guard time.isNumeric, CMTimeCompare(time, .zero) >= 0 else { return }
        guard let format = silenceFormatDescription else { return }
        let sampleDuration = CMSampleBufferGetDuration(sampleBuffer)
        let scaledFrames: Int
        if sampleDuration.isNumeric, CMTimeCompare(sampleDuration, .zero) > 0 {
            let converted = CMTimeConvertScale(
                sampleDuration,
                timescale: DirectAudioMixer.timescale,
                method: .roundHalfAwayFromZero
            )
            scaledFrames = converted.isNumeric && converted.value > 0
                ? Int(converted.value)
                : CMSampleBufferGetNumSamples(sampleBuffer)
        } else {
            scaledFrames = CMSampleBufferGetNumSamples(sampleBuffer)
        }
        let rawFrameCount = min(max(scaledFrames, 1), Int(DirectAudioMixer.timescale))
        let rawDuration = CMTime(value: Int64(rawFrameCount), timescale: DirectAudioMixer.timescale)
        let end = CMTimeAdd(time, rawDuration)
        guard end.isNumeric, CMTimeCompare(end, lastSystemAudioEndTime) > 0 else { return }
        let start = CMTimeMaximum(time, lastSystemAudioEndTime)
        let remainingDuration = CMTimeSubtract(end, start)
        let remainingConverted = CMTimeConvertScale(
            remainingDuration,
            timescale: DirectAudioMixer.timescale,
            method: .roundHalfAwayFromZero
        )
        guard remainingConverted.isNumeric, remainingConverted.value > 0 else { return }
        let frameCount = min(max(Int(remainingConverted.value), 1), Int(DirectAudioMixer.timescale))
        let duration = CMTime(value: Int64(frameCount), timescale: DirectAudioMixer.timescale)

        let silence: CMSampleBuffer
        if let cached = cachedSilenceBuffer, cached.frameCount == frameCount {
            silence = cached.buffer
        } else if let created = DirectAudioMixer.makeSilenceSampleBuffer(frameCount: frameCount, formatDescription: format) {
            cachedSilenceBuffer = (frameCount, created)
            silence = created
        } else {
            return
        }
        mixer.appendSampleBuffer(silence, at: start, source: .system)
        lastSystemAudioEndTime = CMTimeAdd(start, duration)
    }

    private func appendDirectSystemAudio(
        _ sampleBuffer: CMSampleBuffer,
        at time: CMTime,
        mixer: DirectAudioMixer,
        errorQueue: AudioBufferQueue
    ) {
        guard time.isNumeric, CMTimeCompare(time, .zero) >= 0 else { return }
        let duration = CMSampleBufferGetDuration(sampleBuffer)
        guard duration.isNumeric, CMTimeCompare(duration, .zero) > 0 else { return }
        let end = CMTimeAdd(time, duration)
        guard end.isNumeric, CMTimeCompare(end, lastSystemAudioEndTime) > 0 else { return }

        let remaining: CMSampleBuffer
        let effectiveStart: CMTime
        if CMTimeCompare(time, lastSystemAudioEndTime) < 0 {
            guard let adjusted = createAdjustedSampleBuffer(sampleBuffer, newTime: time) else { return }
            do {
                guard let suffix = try audioSuffix(adjusted, atOrAfter: lastSystemAudioEndTime) else { return }
                remaining = suffix
                effectiveStart = CMSampleBufferGetPresentationTimeStamp(suffix)
            } catch {
                errorQueue.reportFailure(error)
                return
            }
        } else {
            remaining = sampleBuffer
            effectiveStart = time
        }

        let remainingDuration = CMSampleBufferGetDuration(remaining)
        guard effectiveStart.isNumeric,
              remainingDuration.isNumeric,
              CMTimeCompare(remainingDuration, .zero) > 0 else {
            return
        }
        mixer.appendSampleBuffer(remaining, at: effectiveStart, source: .system)
        lastSystemAudioEndTime = CMTimeAdd(effectiveStart, remainingDuration)
    }

    func captureOutput(
        _ output: AVCaptureOutput,
        didOutput sampleBuffer: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        let target = withStateLock {
            (
                accepting: (shared.active || shared.acceptingStartupFrames)
                    && shared.sessionStarted
                    && shared.audioSessionStarted
                    && shared.micAudioActive,
                queue: shared.audioBufferQueue,
                mixer: shared.directAudioMixer,
                firstTime: shared.firstFrameTime,
                stream: shared.stream
            )
        }
        guard target.accepting,
              let errorQueue = target.queue,
              let mixer = target.mixer else {
            return
        }
        guard let interleaved = interleavedAudioSampleBuffer(sampleBuffer) else {
            errorQueue.reportFailure(RecorderError.capture("Could not normalize microphone audio for instant replay"))
            return
        }

        let micTime = CMSampleBufferGetPresentationTimeStamp(interleaved)
        guard micTime.isNumeric else { return }

        var capturedPosition: CMTime?
        if #available(macOS 13.0, *),
           (micPendingStartTime != nil || firstMicTime == nil),
           let sourceClock = micCaptureSession?.synchronizationClock,
           let screenClock = target.stream?.synchronizationClock,
           let origin = target.firstTime,
           origin.isNumeric {
            let screenTime = CMSyncConvertTime(micTime, from: sourceClock, to: screenClock)
            let position = CMTimeSubtract(screenTime, origin)
            if position.isNumeric {
                capturedPosition = CMTimeMaximum(position, .zero)
            }
        }

        if let pendingStart = micPendingStartTime {
            micPendingStartTime = nil
            let start = CMTimeMaximum(CMTimeMaximum(pendingStart, capturedPosition ?? .zero), lastMicWriteEndTime ?? .zero)
            firstMicTime = CMTimeSubtract(micTime, start)
            lastMicWriteEndTime = start
        } else if firstMicTime == nil {
            let start = CMTimeMaximum(capturedPosition ?? .zero, lastMicWriteEndTime ?? .zero)
            firstMicTime = CMTimeSubtract(micTime, start)
            lastMicWriteEndTime = start
        }

        guard let originMic = firstMicTime else { return }
        var adjustedTime = CMTimeSubtract(micTime, originMic)
        if CMTimeCompare(adjustedTime, .zero) < 0 {
            adjustedTime = .zero
        }
        let maxTime = CMTimeAdd(currentScreenTimelinePosition(), CMTime(value: 1, timescale: 10))
        if CMTimeCompare(adjustedTime, maxTime) > 0 {
            adjustedTime = maxTime
        }
        if let endTime = lastMicWriteEndTime, CMTimeCompare(adjustedTime, endTime) < 0 {
            adjustedTime = endTime
        }

        mixer.appendSampleBuffer(interleaved, at: adjustedTime, source: .mic)
        let duration = CMSampleBufferGetDuration(interleaved)
        if duration.isNumeric, CMTimeCompare(duration, .zero) > 0 {
            lastMicWriteEndTime = CMTimeAdd(adjustedTime, duration)
        }
    }

    private func currentScreenTimelinePosition() -> CMTime {
        let snapshot = withStateLock {
            (
                sessionStarted: shared.sessionStarted,
                firstTime: shared.firstFrameTime,
                lastVideoTime: shared.lastVideoTime,
                stream: shared.stream
            )
        }
        guard snapshot.sessionStarted, let origin = snapshot.firstTime, origin.isNumeric else {
            return snapshot.lastVideoTime
        }
        if #available(macOS 13.0, *), let clock = snapshot.stream?.synchronizationClock {
            let now = CMClockGetTime(clock)
            let position = CMTimeSubtract(now, origin)
            if position.isNumeric {
                return CMTimeMaximum(snapshot.lastVideoTime, CMTimeMaximum(position, .zero))
            }
        }
        return snapshot.lastVideoTime
    }

    private func setupMicrophoneCaptureForReplay(at start: CMTime, setup: () throws -> Void) throws {
        micQueue.sync { micPendingStartTime = start }
        do {
            try setup()
        } catch {
            micQueue.sync { micPendingStartTime = nil }
            stopMicrophoneCapture()
            throw error
        }
    }

    private func resolveMicrophoneDevice(deviceId: String?, deviceName: String?) throws -> AVCaptureDevice {
        let discoverySession: AVCaptureDevice.DiscoverySession
        if #available(macOS 14.0, *) {
            discoverySession = AVCaptureDevice.DiscoverySession(
                deviceTypes: [.microphone, .external, .continuityCamera],
                mediaType: .audio,
                position: .unspecified
            )
        } else {
            discoverySession = AVCaptureDevice.DiscoverySession(
                deviceTypes: [.builtInMicrophone, .externalUnknown],
                mediaType: .audio,
                position: .unspecified
            )
        }

        if let deviceName {
            if let exact = discoverySession.devices.first(where: { $0.localizedName == deviceName }) {
                return exact
            }
            if let fuzzy = discoverySession.devices.first(where: { device in
                deviceName.contains(device.localizedName) || device.localizedName.contains(deviceName)
            }) {
                return fuzzy
            }
        }

        if let deviceId,
           let byId = discoverySession.devices.first(where: { $0.uniqueID == deviceId }) {
            return byId
        }

        guard let fallback = AVCaptureDevice.default(for: .audio) else {
            throw RecorderError.configuration("No microphone found")
        }
        return fallback
    }

    private func setupMicrophoneCapture(deviceId: String?, deviceName: String?) throws {
        let session = AVCaptureSession()
        let mic = try resolveMicrophoneDevice(deviceId: deviceId, deviceName: deviceName)
        let micInput = try AVCaptureDeviceInput(device: mic)
        guard session.canAddInput(micInput) else {
            throw RecorderError.configuration("Cannot add microphone input to capture session")
        }
        session.addInput(micInput)

        let output = AVCaptureAudioDataOutput()
        output.setSampleBufferDelegate(self, queue: micQueue)
        guard session.canAddOutput(output) else {
            throw RecorderError.configuration("Cannot add microphone output to capture session")
        }
        session.addOutput(output)

        micCaptureSession = session
        micAudioOutput = output
        session.startRunning()
    }

    private func swapMicrophoneDevice(deviceId: String?, deviceName: String?) throws {
        guard let session = micCaptureSession else { return }
        let device = try resolveMicrophoneDevice(deviceId: deviceId, deviceName: deviceName)
        let previousInput = session.inputs.first as? AVCaptureDeviceInput
        if previousInput?.device.uniqueID == device.uniqueID {
            return
        }
        let newInput = try AVCaptureDeviceInput(device: device)
        guard session.canAddInput(newInput) else {
            throw RecorderError.configuration("Cannot add microphone input to capture session")
        }
        session.beginConfiguration()
        for input in session.inputs {
            session.removeInput(input)
        }
        session.addInput(newInput)
        session.commitConfiguration()
    }

    private func stopMicrophoneCapture() {
        if let session = micCaptureSession {
            if session.isRunning {
                session.stopRunning()
            }
            for input in session.inputs {
                session.removeInput(input)
            }
            for output in session.outputs {
                session.removeOutput(output)
            }
        }
        micCaptureSession = nil
        micAudioOutput = nil
    }

    private func silencePrefix(_ buffer: CMSampleBuffer, fitting duration: CMTime) -> CMSampleBuffer? {
        if CMTimeCompare(CMSampleBufferGetDuration(buffer), duration) <= 0 { return buffer }
        let start = CMSampleBufferGetPresentationTimeStamp(buffer)
        var low = 0
        var high = CMSampleBufferGetNumSamples(buffer)
        while low < high {
            let mid = low + (high - low + 1) / 2
            var timing = CMSampleTimingInfo()
            guard CMSampleBufferGetSampleTimingInfo(buffer, at: mid - 1, timingInfoOut: &timing) == noErr,
                  timing.presentationTimeStamp.isNumeric, timing.duration.isNumeric else {
                return nil
            }
            let end = CMTimeSubtract(CMTimeAdd(timing.presentationTimeStamp, timing.duration), start)
            if CMTimeCompare(end, duration) <= 0 {
                low = mid
            } else {
                high = mid - 1
            }
        }
        guard low > 0 else { return nil }
        var prefix: CMSampleBuffer?
        guard CMSampleBufferCopySampleBufferForRange(
            allocator: kCFAllocatorDefault,
            sampleBuffer: buffer,
            sampleRange: CFRange(location: 0, length: low),
            sampleBufferOut: &prefix
        ) == noErr else {
            return nil
        }
        return prefix
    }

    private func audioSuffix(_ buffer: CMSampleBuffer, atOrAfter time: CMTime) throws -> CMSampleBuffer? {
        let count = CMSampleBufferGetNumSamples(buffer)
        var low = 0
        var high = count
        while low < high {
            let mid = low + (high - low) / 2
            var timing = CMSampleTimingInfo()
            guard CMSampleBufferGetSampleTimingInfo(buffer, at: mid, timingInfoOut: &timing) == noErr,
                  timing.presentationTimeStamp.isNumeric else {
                throw RecorderError.capture("Could not inspect system audio timing")
            }
            if CMTimeCompare(timing.presentationTimeStamp, time) < 0 {
                low = mid + 1
            } else {
                high = mid
            }
        }
        guard low < count else { return nil }
        var suffix: CMSampleBuffer?
        let copyStatus = CMSampleBufferCopySampleBufferForRange(
            allocator: kCFAllocatorDefault,
            sampleBuffer: buffer,
            sampleRange: CFRange(location: low, length: count - low),
            sampleBufferOut: &suffix
        )
        guard copyStatus == noErr, let suffix else {
            throw RecorderError.capture("Could not trim overlapping system audio (OSStatus \(copyStatus))")
        }
        return suffix
    }

    private func interleavedAudioSampleBuffer(_ sampleBuffer: CMSampleBuffer) -> CMSampleBuffer? {
        guard let formatDescription = CMSampleBufferGetFormatDescription(sampleBuffer),
              let sourceFormat = CMAudioFormatDescriptionGetStreamBasicDescription(formatDescription)?.pointee else {
            return nil
        }
        guard sourceFormat.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0 else {
            return sampleBuffer
        }
        guard sourceFormat.mFormatID == kAudioFormatLinearPCM,
              sourceFormat.mChannelsPerFrame > 0,
              sourceFormat.mBytesPerFrame > 0,
              sourceFormat.mFramesPerPacket > 0 else {
            return nil
        }

        let frameCount = CMSampleBufferGetNumSamples(sampleBuffer)
        let channelCount = Int(sourceFormat.mChannelsPerFrame)
        let channelBytesPerFrame = Int(sourceFormat.mBytesPerFrame)
        guard frameCount > 0 else { return nil }
        let (channelDataSize, channelOverflow) = frameCount.multipliedReportingOverflow(by: channelBytesPerFrame)
        let (interleavedBytesPerFrame, frameOverflow) = channelBytesPerFrame.multipliedReportingOverflow(by: channelCount)
        let (dataSize, dataOverflow) = frameCount.multipliedReportingOverflow(by: interleavedBytesPerFrame)
        guard !channelOverflow, !frameOverflow, !dataOverflow else { return nil }

        var bufferListSize = 0
        var retainedSource: CMBlockBuffer?
        let sizeStatus = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: &bufferListSize,
            bufferListOut: nil,
            bufferListSize: 0,
            blockBufferAllocator: kCFAllocatorDefault,
            blockBufferMemoryAllocator: kCFAllocatorDefault,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &retainedSource
        )
        guard sizeStatus == noErr || sizeStatus == kCMSampleBufferError_ArrayTooSmall,
              bufferListSize >= MemoryLayout<AudioBufferList>.size else {
            return nil
        }

        let rawBufferList = UnsafeMutableRawPointer.allocate(
            byteCount: bufferListSize,
            alignment: MemoryLayout<AudioBufferList>.alignment
        )
        defer { rawBufferList.deallocate() }
        let sourceBufferList = rawBufferList.bindMemory(to: AudioBufferList.self, capacity: 1)
        var sourceBlockBuffer: CMBlockBuffer?
        let bufferListStatus = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: &bufferListSize,
            bufferListOut: sourceBufferList,
            bufferListSize: bufferListSize,
            blockBufferAllocator: kCFAllocatorDefault,
            blockBufferMemoryAllocator: kCFAllocatorDefault,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &sourceBlockBuffer
        )
        guard bufferListStatus == noErr, sourceBlockBuffer != nil else { return nil }
        let sourceBuffers = UnsafeMutableAudioBufferListPointer(sourceBufferList)
        guard sourceBuffers.count == channelCount else { return nil }
        for source in sourceBuffers {
            guard source.mNumberChannels == 1,
                  Int(source.mDataByteSize) >= channelDataSize,
                  source.mData != nil else {
                return nil
            }
        }

        var outputFormat = sourceFormat
        outputFormat.mFormatFlags &= ~kAudioFormatFlagIsNonInterleaved
        outputFormat.mBytesPerFrame = UInt32(interleavedBytesPerFrame)
        let (bytesPerPacket, packetOverflow) = outputFormat.mBytesPerFrame
            .multipliedReportingOverflow(by: outputFormat.mFramesPerPacket)
        guard !packetOverflow else { return nil }
        outputFormat.mBytesPerPacket = bytesPerPacket

        var layoutSize = 0
        let channelLayout = CMAudioFormatDescriptionGetChannelLayout(formatDescription, sizeOut: &layoutSize)
        var outputFormatDescription: CMAudioFormatDescription?
        let formatStatus = CMAudioFormatDescriptionCreate(
            allocator: kCFAllocatorDefault,
            asbd: &outputFormat,
            layoutSize: layoutSize,
            layout: channelLayout,
            magicCookieSize: 0,
            magicCookie: nil,
            extensions: nil,
            formatDescriptionOut: &outputFormatDescription
        )
        guard formatStatus == noErr, let outputFormatDescription else { return nil }

        var outputBlockBuffer: CMBlockBuffer?
        let blockStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: dataSize,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: dataSize,
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &outputBlockBuffer
        )
        guard blockStatus == kCMBlockBufferNoErr, let outputBlockBuffer else { return nil }

        var destinationLength = 0
        var destinationTotalLength = 0
        var destinationBytes: UnsafeMutablePointer<Int8>?
        let destinationStatus = CMBlockBufferGetDataPointer(
            outputBlockBuffer,
            atOffset: 0,
            lengthAtOffsetOut: &destinationLength,
            totalLengthOut: &destinationTotalLength,
            dataPointerOut: &destinationBytes
        )
        guard destinationStatus == kCMBlockBufferNoErr,
              destinationLength >= dataSize,
              destinationTotalLength >= dataSize,
              let destinationBytes else {
            return nil
        }

        let destinationBase = UnsafeMutableRawPointer(destinationBytes)
        for frame in 0..<frameCount {
            for channel in 0..<channelCount {
                guard let sourceBase = sourceBuffers[channel].mData else { return nil }
                let sourceOffset = frame * channelBytesPerFrame
                let destinationOffset = (frame * channelCount + channel) * channelBytesPerFrame
                destinationBase.advanced(by: destinationOffset).copyMemory(
                    from: sourceBase.advanced(by: sourceOffset),
                    byteCount: channelBytesPerFrame
                )
            }
        }

        guard var timing = sampleTimingEntries(sampleBuffer) else { return nil }
        var sampleSize = Int(outputFormat.mBytesPerFrame)
        var outputSampleBuffer: CMSampleBuffer?
        let sampleStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: outputBlockBuffer,
            formatDescription: outputFormatDescription,
            sampleCount: frameCount,
            sampleTimingEntryCount: timing.count,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &outputSampleBuffer
        )
        guard sampleStatus == noErr else { return nil }
        return outputSampleBuffer
    }

    private func createAdjustedSampleBuffer(_ buffer: CMSampleBuffer, newTime: CMTime) -> CMSampleBuffer? {
        guard var timing = sampleTimingEntries(buffer) else { return nil }
        let offset = CMTimeSubtract(newTime, CMSampleBufferGetPresentationTimeStamp(buffer))
        guard offset.isNumeric else { return nil }
        for index in timing.indices {
            if timing[index].presentationTimeStamp.isNumeric {
                timing[index].presentationTimeStamp = CMTimeAdd(timing[index].presentationTimeStamp, offset)
            }
            if timing[index].decodeTimeStamp.isNumeric {
                timing[index].decodeTimeStamp = CMTimeAdd(timing[index].decodeTimeStamp, offset)
            }
        }

        var newBuffer: CMSampleBuffer?
        let status = CMSampleBufferCreateCopyWithNewTiming(
            allocator: kCFAllocatorDefault,
            sampleBuffer: buffer,
            sampleTimingEntryCount: timing.count,
            sampleTimingArray: &timing,
            sampleBufferOut: &newBuffer
        )
        return status == noErr ? newBuffer : nil
    }

    private func sampleTimingEntries(_ buffer: CMSampleBuffer) -> [CMSampleTimingInfo]? {
        var count = 0
        guard CMSampleBufferGetSampleTimingInfoArray(
            buffer,
            entryCount: 0,
            arrayToFill: nil,
            entriesNeededOut: &count
        ) == noErr, count > 0 else {
            return nil
        }
        var timing = [CMSampleTimingInfo](
            repeating: CMSampleTimingInfo(
                duration: .invalid,
                presentationTimeStamp: .invalid,
                decodeTimeStamp: .invalid
            ),
            count: count
        )
        guard CMSampleBufferGetSampleTimingInfoArray(
            buffer,
            entryCount: count,
            arrayToFill: &timing,
            entriesNeededOut: &count
        ) == noErr else {
            return nil
        }
        return timing
    }

    #if RECORDING_TIMELINE_TEST
    @MainActor var testCapture: (@MainActor (InstantReplayConfig) async throws -> Void)?

    @MainActor var testIsRecoveryPending: Bool { recovery.isPending }

    var testMicrophone: [String?] { [config.micDeviceId, config.micDeviceName] }

    @MainActor
    func testSettleRecovery() async { await recoveryTask?.value }

    @MainActor
    func testFail(_ error: Error, source: InstantReplayFailureSource) {
        handleFailure(error, source: source)
    }

    @MainActor
    func testInstallWriter(
        _ writer: AVAssetWriter,
        videoInput: AVAssetWriterInput,
        adaptor: AVAssetWriterInputPixelBufferAdaptor,
        audioInput: AVAssetWriterInput?
    ) {
        assetWriter = writer
        self.videoInput = videoInput
        pixelBufferAdaptor = adaptor
        withStateLock {
            shared.sessionStarted = true
            shared.audioInput = audioInput
            shared.audioEnabled = audioInput != nil
        }
        startAudioMixerIfReady()
    }

    func testFailAudio(_ error: Error) {
        withStateLock { shared.audioBufferQueue }?.reportFailure(error)
    }

    func testAppendFrame(_ frame: CVPixelBuffer, at time: CMTime) {
        videoQueue.sync { appendPixelBufferToWriter(frame, at: time) }
    }
    #endif
}
