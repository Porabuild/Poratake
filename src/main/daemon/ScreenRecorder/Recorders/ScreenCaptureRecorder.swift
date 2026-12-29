import AVFoundation
import AudioToolbox
import AppKit
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

@available(macOS 12.3, *)
class ScreenCaptureRecorder: NSObject, SCStreamDelegate, AVCaptureAudioDataOutputSampleBufferDelegate {
    private struct SharedState {
        var state: RecorderState = .idle
        var acceptingStartupFrames = false
        var sessionStarted = false
        var firstFrameTime: CMTime?
        var lastFrameTime: CMTime = .zero
        var pauseStartTime: CMTime?
        var totalPauseDuration: CMTime = .zero
        var recordingDuration: Double = 0
        var videoFrameCount: Int = 0
        var lastVideoTime: CMTime = .zero
        var micAudioSessionStarted = false
        var micWriterStartClaimed = false
        var micBufferQueue: AudioBufferQueue?
        var micAudioAssetWriter: AVAssetWriter?
        var micAudioInput: AVAssetWriterInput?
        var muxAudio = false
        var muxedAudioSessionStarted = false
        var muxedAudioStartClaimed = false
        var muxedAudioInput: AVAssetWriterInput?
        var muxedAudioBufferQueue: AudioBufferQueue?
        var directAudioMixer: DirectAudioMixer?
        var systemAudioActive = false
        var micAudioActive = false
        var cameraEnabled = false
        var stream: SCStream?
        var activeSessionID: RecorderSessionID?
#if RECORDING_TIMELINE_TEST
        var testCameraClockTime: CMTime?
        var testMicrophoneClock: AnyObject?
        var testMicrophoneScreenClock: CMClock?
#endif
    }

    private static let movieFragmentInterval = CMTime(seconds: 2, preferredTimescale: 600)
    private static var audioOutputSettings: [String: Any] {
        [
            AVFormatIDKey: kAudioFormatMPEG4AAC,
            AVSampleRateKey: 48000,
            AVNumberOfChannelsKey: 2,
            AVEncoderBitRateKey: 320000,
        ]
    }
    private static var directAudioOutputSettings: [String: Any] {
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
    private var assetWriter: AVAssetWriter?
    private var videoInput: AVAssetWriterInput?
    private var pixelBufferAdaptor: AVAssetWriterInputPixelBufferAdaptor?
    private var activeCodecName: String?
    private var activeContainerName: String?
    private let windowFrame = WindowRecordingFrame()

    private var systemAudioAssetWriter: AVAssetWriter?
    private var systemAudioInput: AVAssetWriterInput?
    private var systemAudioBufferQueue: AudioBufferQueue?
    private var systemAudioSessionStarted = false
    private var systemAudioOutputPath: String?
    private var systemAudioAvailable = false
    private var systemAudioEverActive = false
    private var lastSystemAudioEndTime: CMTime = .zero
    private var systemAudioWrittenEndTime: CMTime = .zero
    private var systemAudioGapRemainder: CMTime = .zero

    private var micAudioOutputPath: String?
    private var micPendingStartTime: CMTime?
    private var micSource: AnyObject?
    private var micPauseAnchor: CMTime = .zero
    private var lastMicWriteEndTime: CMTime?

    private var startupFrame: AsyncThrowingStream<Void, Error>.Continuation?
    private var pausedScreenFrame: CMSampleBuffer?

    private let videoQueue = DispatchQueue(label: "com.porabuild.poratake.screen-recorder.video")
    private let audioQueue = DispatchQueue(label: "com.porabuild.poratake.screen-recorder.audio")
    private let writerQueue = DispatchQueue(label: "com.porabuild.poratake.screen-recorder.writer")

    var state: RecorderState {
        withStateLock { shared.state }
    }
    private var lifecycle = RecorderLifecycleGuard()
    private var config: RecordingConfig?
    private var streamStopFailure: Error?
    private var videoWidth: Int = 1920
    private var videoHeight: Int = 1080

    private var micEnabled: Bool = false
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
    private let micQueue = DispatchQueue(label: "com.porabuild.poratake.screen-recorder.mic")
    private var micSampleCount: Int = 0
    private var firstMicTime: CMTime?
#if RECORDING_TIMELINE_TEST
    private(set) var testMicrophoneWrites: [(CMTime, CMTime)] = []
    @MainActor var testOnStopping: (() -> Void)?
    private var testVideoBackpressure = false
#endif

    private var lastVideoFrame: CVPixelBuffer?
    private var pendingVideoFrame: (frame: CVPixelBuffer, time: CMTime)?
    private var videoFrameDuration = CMTime(value: 1, timescale: 30)

    private var cursorTrackingEnabled: Bool = false
    private let cursorTracker = CursorTracker()
    private var keyboardEnabled: Bool = false
    private let keyboardTracker = KeyboardTracker()

    private var cameraEnabled: Bool {
        get { withStateLock { shared.cameraEnabled } }
        set { withStateLock { shared.cameraEnabled = newValue } }
    }
    private let cameraRecorder = CameraRecorder()
    private var cameraVisibleRanges: [(start: Double, end: Double)] = []
    private var cameraRangeOpenStart: Double?

    var onFirstFrame: (() -> Void)?
    var onError: (@MainActor (RecorderSessionID, Error) -> Void)?

    private func withStateLock<T>(_ body: () throws -> T) rethrows -> T {
        stateLock.lock()
        defer { stateLock.unlock() }
        return try body()
    }

    static func videoBitrate(width: Int, height: Int, frameRate: Int) -> Int {
        RecordingEncoding.defaultVideoBitrate(width: width, height: height, frameRate: frameRate)
    }

    static func capturePixelFormat(isWindow: Bool) -> OSType {
        isWindow ? kCVPixelFormatType_32BGRA : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    }

    private static func makeAudioWriter(
        outputPath: String,
        label: String
    ) throws -> (AVAssetWriter, AVAssetWriterInput) {
        let fileManager = FileManager.default
        if fileManager.fileExists(atPath: outputPath) {
            try fileManager.removeItem(atPath: outputPath)
        }
        let outputURL = URL(fileURLWithPath: outputPath)
        let writer = try AVAssetWriter(outputURL: outputURL, fileType: .m4a)
        writer.movieFragmentInterval = movieFragmentInterval

        let input = AVAssetWriterInput(mediaType: .audio, outputSettings: audioOutputSettings)
        input.expectsMediaDataInRealTime = true
        guard writer.canAdd(input) else {
            throw RecorderError.configuration("Cannot add \(label) audio input to writer")
        }
        writer.add(input)
        guard writer.startWriting() else {
            try? fileManager.removeItem(at: outputURL)
            throw RecorderError.capture(
                "Failed to start \(label) audio writer: \(writer.error?.localizedDescription ?? "unknown error")"
            )
        }
        return (writer, input)
    }

    @MainActor
    func start(_ config: RecordingConfig, sessionID: RecorderSessionID) async throws {
        let currentState = state
        guard lifecycle.beginStart(state: currentState) else {
            throw RecorderError.invalidState(
                "Cannot start: recorder is \(currentState.rawValue) or a lifecycle transition is in progress"
            )
        }
        self.config = config
        withStateLock { shared.activeSessionID = sessionID }
        defer { lifecycle.finishStart() }

        do {
            try await startCapture(config)
        } catch {
            await rollbackFailedStart()
            throw error
        }
    }

    private func displayContaining(
        _ window: SCWindow?,
        in content: SCShareableContent
    ) -> CGDirectDisplayID? {
        guard let window = window else { return nil }

        let center = CGPoint(x: window.frame.midX, y: window.frame.midY)
        return content.displays.first { $0.frame.contains(center) }?.displayID
    }

    @MainActor
    private func startCapture(_ config: RecordingConfig) async throws {
        RecordingCaptureWindowRegistry.shared.beginCaptureStart()

        let content = try await SCShareableContent.excludingDesktopWindows(
            false,
            onScreenWindowsOnly: true
        )

        let capturedWindow = try config.windowID.map { windowID -> SCWindow in
            guard let window = content.windows.first(where: { $0.windowID == windowID }) else {
                if let target = RecordingWindowTarget(id: windowID), case .absent = target.observe() {
                    throw RecorderError.targetClosed
                }
                throw RecorderError.configuration("The window to record is not visible")
            }
            return window
        }

        let displayID = try recordingDisplayID(
            available: content.displays.map(\.displayID),
            windowDisplayID: displayContaining(capturedWindow, in: content),
            requestedDisplayID: config.displayID,
            mainDisplayID: CGMainDisplayID()
        )
        guard let display = content.displays.first(where: { $0.displayID == displayID }) else {
            throw RecorderError.configuration("No display found")
        }

        // A window filter follows the window itself, so the recording keeps
        // going when the window is moved to another place or another display.
        let filter: SCContentFilter
        let registeredWindowIDs = RecordingCaptureWindowRegistry.shared.currentWindowIDs()
        let excludedWindowIDs = try resolvedRecordingExclusionWindowIDs(
            requested: config.excludedWindowIDs,
            registered: registeredWindowIDs,
            selectedWindowID: capturedWindow?.windowID,
            availableWindowIDs: Set(content.windows.map(\.windowID))
        )
        if let capturedWindow {
            filter = SCContentFilter(desktopIndependentWindow: capturedWindow)
        } else {
            let excludedWindows = content.windows.filter { excludedWindowIDs.contains($0.windowID) }
            filter = SCContentFilter(display: display, excludingWindows: excludedWindows)
        }

        var scaleFactor: CGFloat = 2.0
        var targetScreen: NSScreen?
        if let screens = NSScreen.screens as [NSScreen]? {
            for screen in screens {
                let screenNumber = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")]
                    as? CGDirectDisplayID
                if screenNumber == display.displayID {
                    scaleFactor = screen.backingScaleFactor
                    targetScreen = screen
                    break
                }
            }
        }

        let streamConfig = SCStreamConfiguration()
        let frameRate = effectiveFrameRate(
            configured: config.frameRate,
            maximum: targetScreen?.maximumFramesPerSecond
        )
        videoFrameDuration = CMTime(value: 1, timescale: CMTimeScale(frameRate))

        if let window = capturedWindow {
            videoWidth = Int(window.frame.width * scaleFactor)
            videoHeight = Int(window.frame.height * scaleFactor)
        } else if let rect = config.captureRect {
            videoWidth = Int(rect.width * scaleFactor)
            videoHeight = Int(rect.height * scaleFactor)

            let screenFrame = targetScreen?.frame
                ?? CGRect(
                    x: CGFloat(display.frame.origin.x),
                    y: CGFloat(display.frame.origin.y),
                    width: CGFloat(display.width),
                    height: CGFloat(display.height)
                )

            let mainScreenHeight = NSScreen.screens.first?.frame.height ?? screenFrame.height
            let screenTopY = mainScreenHeight - screenFrame.origin.y - screenFrame.height

            let displayBounds = CGRect(
                x: screenFrame.origin.x,
                y: screenTopY,
                width: screenFrame.width,
                height: screenFrame.height
            )
            streamConfig.sourceRect = try recordingSourceRect(selection: rect, display: displayBounds)
        } else {
            videoWidth = Int(CGFloat(display.width) * scaleFactor)
            videoHeight = Int(CGFloat(display.height) * scaleFactor)
        }

        let nativeWidth = videoWidth
        let nativeHeight = videoHeight
        let scaled = RecordingEncoding.resolveScaledDimensions(
            sourceWidth: nativeWidth,
            sourceHeight: nativeHeight,
            maxWidth: config.outputWidth,
            maxHeight: config.outputHeight
        )
        videoWidth = scaled.width
        videoHeight = scaled.height
        let isDownscaled = videoWidth < RecordingEncoding.roundEvenAtLeastTwo(nativeWidth)
            || videoHeight < RecordingEncoding.roundEvenAtLeastTwo(nativeHeight)

        let isWindow = capturedWindow != nil
        let pixelFormat = Self.capturePixelFormat(isWindow: isWindow)
        streamConfig.width = videoWidth
        streamConfig.height = videoHeight
        streamConfig.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(frameRate))
        streamConfig.pixelFormat = pixelFormat
        streamConfig.showsCursor = config.captureCursor
        streamConfig.queueDepth = 8

        if #available(macOS 14.0, *) {
            streamConfig.captureResolution = .best
        }

        streamConfig.colorSpaceName = CGColorSpace.sRGB
        if pixelFormat == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange {
            streamConfig.colorMatrix = kCVImageBufferYCbCrMatrix_ITU_R_709_2
        }

        if #available(macOS 13.0, *) {
            streamConfig.capturesAudio = true
            streamConfig.sampleRate = 48000
            streamConfig.channelCount = 2
            // The video size is fixed at the size the window started with, so a
            // resized window is letterboxed into it rather than cropped.
            streamConfig.scalesToFit = isWindow || isDownscaled
        }

        let hasSystemAudio = config.includeAudio
        let hasMicAudio = config.micEnabled

        let outputURL = URL(fileURLWithPath: config.outputPath)
        let width = videoWidth
        let height = videoHeight
        async let preparedWriter = Self.prepareVideoWriter(
            outputURL: outputURL,
            videoWidth: width,
            videoHeight: height,
            frameRate: frameRate,
            isWindow: isWindow,
            mode: config.mode,
            container: config.container,
            codec: config.codec,
            qualityPreset: config.qualityPreset,
            bitrateKbps: config.bitrateKbps,
            fragmented: config.fragmented,
            muxAudio: config.muxAudio
        )
        let preparedStream = SCStream(filter: filter, configuration: streamConfig, delegate: self)
        let prepared = try await preparedWriter
        assetWriter = prepared.writer
        videoInput = prepared.videoInput
        pixelBufferAdaptor = prepared.pixelBufferAdaptor
        activeCodecName = prepared.codecName
        activeContainerName = prepared.containerName

        let canCaptureSystemAudio: Bool
        if #available(macOS 13.0, *) {
            canCaptureSystemAudio = true
        } else {
            canCaptureSystemAudio = hasSystemAudio
        }

        systemAudioAvailable = canCaptureSystemAudio
        systemAudioEverActive = hasSystemAudio
        micEnabled = hasMicAudio
        withStateLock {
            shared.muxAudio = config.muxAudio
            shared.muxedAudioInput = prepared.muxedAudioInput
            shared.systemAudioActive = hasSystemAudio
            shared.micAudioActive = hasMicAudio
        }

        if config.muxAudio {
            if hasMicAudio {
                try setupMicrophoneCapture(config: config)
                micPendingStartTime = .zero
            }
        } else {
            let videoDir = (config.outputPath as NSString).deletingLastPathComponent
            if hasSystemAudio {
                let path = (videoDir as NSString).appendingPathComponent("system.m4a")
                let (writer, input) = try Self.makeAudioWriter(outputPath: path, label: "system")
                systemAudioOutputPath = path
                systemAudioAssetWriter = writer
                systemAudioInput = input
            }

            if hasMicAudio {
                let path = (videoDir as NSString).appendingPathComponent("mic.m4a")
                let (writer, input) = try Self.makeAudioWriter(outputPath: path, label: "mic")
                micAudioOutputPath = path
                withStateLock {
                    shared.micAudioAssetWriter = writer
                    shared.micAudioInput = input
                }

                try setupMicrophoneCapture(config: config)
                micPendingStartTime = .zero
            }
        }

        guard assetWriter?.startWriting() == true else {
            throw RecorderError.capture(
                "Failed to start asset writer: \(assetWriter?.error?.localizedDescription ?? "unknown error")"
            )
        }

        cameraEnabled = config.recordsCamera
        if config.recordsCamera {
            let videoDir = (config.outputPath as NSString).deletingLastPathComponent
            let cameraOutputPath = (videoDir as NSString).appendingPathComponent("camera.mov")
            cameraRecorder.configure(
                deviceId: config.cameraDeviceId,
                deviceName: config.cameraDeviceName,
                frameRate: 30,
                outputPath: cameraOutputPath
            )
            try cameraRecorder.start()
            cameraRangeOpenStart = 0
        }

        cursorTrackingEnabled = config.trackCursor
        if config.trackCursor {
            startCursorTracking(
                config: config,
                capturedWindow: capturedWindow,
                displayID: displayID
            )
        }

        keyboardEnabled = config.keyboardEnabled
        if config.keyboardEnabled {
            keyboardTracker.start(videoPath: config.outputPath)
        }

        withStateLock { shared.stream = preparedStream }
        streamFailures.activate(ObjectIdentifier(preparedStream))

        if capturedWindow == nil {
            let requestedWindowIDs = config.excludedWindowIDs
            let captureDisplayID = display.displayID
            RecordingCaptureWindowRegistry.shared.setFilterUpdater(initiallyExcluding: registeredWindowIDs) { windowIDs in
                try await Self.updateCaptureFilter(
                    on: preparedStream,
                    displayID: captureDisplayID,
                    requestedWindowIDs: requestedWindowIDs,
                    excluding: windowIDs
                )
            }
        }

        try preparedStream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)

        if #available(macOS 13.0, *) {
            try preparedStream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
        }

        withStateLock {
            shared.sessionStarted = false
            shared.firstFrameTime = nil
            shared.lastFrameTime = .zero
            shared.pauseStartTime = nil
            shared.totalPauseDuration = .zero
            shared.recordingDuration = 0
            shared.videoFrameCount = 0
            shared.lastVideoTime = .zero
            shared.micAudioSessionStarted = false
            shared.micWriterStartClaimed = false
            shared.muxedAudioSessionStarted = false
            shared.muxedAudioStartClaimed = false
        }
        micSampleCount = 0
        lastVideoFrame = nil
        pendingVideoFrame = nil
        firstMicTime = nil

        try await startScreenStream {
            try await preparedStream.startCapture()
            RecordingCaptureWindowRegistry.shared.finishCaptureStart()
            try await RecordingCaptureWindowRegistry.shared.updateFilterIfNeeded()
        }
    }

    @MainActor
    private func startCursorTracking(
        config: RecordingConfig,
        capturedWindow: SCWindow?,
        displayID: CGDirectDisplayID
    ) {
        if let window = capturedWindow {
            cursorTracker.start(
                bounds: window.frame,
                videoPath: config.outputPath,
                windowID: window.windowID
            )
            return
        }
        if let rect = config.captureRect {
            cursorTracker.start(bounds: rect, videoPath: config.outputPath)
            return
        }
        let screen = NSScreen.screens.first { screen in
            guard let screenNumber = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID else {
                return false
            }
            return screenNumber == displayID
        } ?? NSScreen.main

        guard let screen else { return }
        let mainScreenHeight = NSScreen.screens.first?.frame.height ?? screen.frame.height
        let displayBounds = CGRect(
            x: screen.frame.origin.x,
            y: mainScreenHeight - screen.frame.origin.y - screen.frame.height,
            width: screen.frame.width,
            height: screen.frame.height
        )
        cursorTracker.start(bounds: displayBounds, videoPath: config.outputPath)
    }

    private nonisolated static func prepareVideoWriter(
        outputURL: URL,
        videoWidth: Int,
        videoHeight: Int,
        frameRate: Int,
        isWindow: Bool,
        mode: String = "studio",
        container: String? = nil,
        codec: String? = nil,
        qualityPreset: String? = nil,
        bitrateKbps: Int? = nil,
        fragmented: Bool = true,
        muxAudio: Bool = false
    ) async throws -> sending (
        writer: AVAssetWriter,
        videoInput: AVAssetWriterInput,
        pixelBufferAdaptor: AVAssetWriterInputPixelBufferAdaptor,
        muxedAudioInput: AVAssetWriterInput?,
        codecName: String,
        containerName: String
    ) {
        let fileManager = FileManager.default
        if fileManager.fileExists(atPath: outputURL.path) {
            try fileManager.removeItem(at: outputURL)
        }
        let resolvedContainer = RecordingEncoding.resolveContainer(
            requested: container,
            outputPath: outputURL.path
        )
        let resolvedCodec = RecordingEncoding.resolveCodec(
            requested: codec,
            mode: mode,
            container: resolvedContainer.name,
            hasHardwareHEVC: RecordingEncoding.hasHardwareHEVC()
        )
        let assetWriter = try AVAssetWriter(outputURL: outputURL, fileType: resolvedContainer.fileType)
        assetWriter.movieFragmentInterval = fragmented ? movieFragmentInterval : .invalid

        let videoSettings = RecordingEncoding.videoOutputSettings(
            codec: resolvedCodec.avCodec,
            width: videoWidth,
            height: videoHeight,
            frameRate: frameRate,
            bitrateKbps: bitrateKbps,
            qualityPreset: qualityPreset,
            requestedCodec: codec ?? (mode == "direct" ? "auto" : "h264"),
            codecName: resolvedCodec.name
        )

        let videoInput = AVAssetWriterInput(mediaType: .video, outputSettings: videoSettings)
        videoInput.expectsMediaDataInRealTime = true

        let sourcePixelBufferAttributes: [String: Any]?
        if isWindow {
            sourcePixelBufferAttributes = [
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
                kCVPixelBufferWidthKey as String: videoWidth,
                kCVPixelBufferHeightKey as String: videoHeight,
                kCVPixelBufferIOSurfacePropertiesKey as String: [:] as [String: Any],
                kCVPixelBufferMetalCompatibilityKey as String: true,
            ]
        } else {
            sourcePixelBufferAttributes = nil
        }

        let pixelBufferAdaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: videoInput,
            sourcePixelBufferAttributes: sourcePixelBufferAttributes
        )

        guard assetWriter.canAdd(videoInput) else {
            throw RecorderError.configuration("Cannot configure video input for recording")
        }
        assetWriter.add(videoInput)

        var muxedAudioInput: AVAssetWriterInput? = nil
        if muxAudio {
            let audioInput = AVAssetWriterInput(mediaType: .audio, outputSettings: directAudioOutputSettings)
            audioInput.expectsMediaDataInRealTime = true
            guard assetWriter.canAdd(audioInput) else {
                throw RecorderError.configuration("Cannot add muxed audio input to writer")
            }
            assetWriter.add(audioInput)
            muxedAudioInput = audioInput
        }

        return (
            assetWriter,
            videoInput,
            pixelBufferAdaptor,
            muxedAudioInput,
            resolvedCodec.name,
            resolvedContainer.name
        )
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
                throw RecorderError.capture("Timed out waiting for the first screen frame")
            }
            defer { group.cancelAll() }
            try await group.next()
        }
        withStateLock { shared.state = .recording }
    }

    @MainActor
    private static func updateCaptureFilter(
        on stream: SCStream,
        displayID captureDisplayID: CGDirectDisplayID,
        requestedWindowIDs: [Int64],
        excluding windowIDs: [CGWindowID]
    ) async throws {
        let content = try await SCShareableContent.excludingDesktopWindows(
            false,
            onScreenWindowsOnly: false
        )
        guard let display = content.displays.first(where: { $0.displayID == captureDisplayID }) else {
            throw RecordingCaptureFilterError.unavailableDisplay(captureDisplayID)
        }
        let excludedIDs = try resolvedRecordingExclusionWindowIDs(
            requested: requestedWindowIDs,
            registered: windowIDs,
            selectedWindowID: nil,
            availableWindowIDs: Set(content.windows.map(\.windowID))
        )
        let excludedWindows = content.windows.filter { excludedIDs.contains($0.windowID) }
        try await stream.updateContentFilter(
            SCContentFilter(display: display, excludingWindows: excludedWindows)
        )
    }

    @MainActor
    private func rollbackFailedStart() async {
        let activeStream = withStateLock { () -> SCStream? in
            shared.state = .idle
            let current = shared.stream
            shared.stream = nil
            return current
        }

        RecordingCaptureWindowRegistry.shared.finishCaptureStart()
        try? await activeStream?.stopCapture()
        RecordingCaptureWindowRegistry.shared.setFilterUpdater(nil)
        stopMicrophoneCapture()
        cameraRecorder.abort()
        if cursorTrackingEnabled {
            _ = cursorTracker.stop()
        }
        _ = keyboardTracker.stop()
        waitForPendingSamples()
        systemAudioBufferQueue?.cancel()
        let (micQueueToCancel, micWriterToCancel, directMixerToCancel, muxedQueueToCancel) = withStateLock {
            (shared.micBufferQueue, shared.micAudioAssetWriter, shared.directAudioMixer, shared.muxedAudioBufferQueue)
        }
        directMixerToCancel?.cancel()
        muxedQueueToCancel?.cancel()
        micQueueToCancel?.cancel()

        if assetWriter?.status == .writing {
            assetWriter?.cancelWriting()
        }
        if systemAudioAssetWriter?.status == .writing {
            systemAudioAssetWriter?.cancelWriting()
        }
        if micWriterToCancel?.status == .writing {
            micWriterToCancel?.cancelWriting()
        }

        resetRecordingState()
    }

    private func setupMicrophoneCapture(config: RecordingConfig) throws {
        try setupMicrophoneCapture(
            deviceId: config.micDeviceId,
            deviceName: config.micDeviceName
        )
    }

    private func resolveMicrophoneDevice(
        deviceId: String?,
        deviceName: String?
    ) throws -> AVCaptureDevice {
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

        if let deviceName = deviceName {
            if let exact = discoverySession.devices.first(where: { $0.localizedName == deviceName }) {
                return exact
            }
            if let fuzzy = discoverySession.devices.first(where: { device in
                deviceName.contains(device.localizedName)
                    || device.localizedName.contains(deviceName)
            }) {
                return fuzzy
            }
        }

        if let deviceId = deviceId,
           let byId = discoverySession.devices.first(where: { $0.uniqueID == deviceId }) {
            return byId
        }

        guard let fallback = AVCaptureDevice.default(for: .audio) else {
            throw RecorderError.configuration("No microphone found")
        }
        return fallback
    }

    private func setupMicrophoneCapture(deviceId: String?, deviceName: String?) throws {
        micCaptureSession = AVCaptureSession()

        let mic = try resolveMicrophoneDevice(deviceId: deviceId, deviceName: deviceName)

        let micDeviceInput = try AVCaptureDeviceInput(device: mic)
        if micCaptureSession?.canAddInput(micDeviceInput) == true {
            micCaptureSession?.addInput(micDeviceInput)
        } else {
            throw RecorderError.configuration("Cannot add microphone input to capture session")
        }

        micAudioOutput = AVCaptureAudioDataOutput()
        micAudioOutput?.setSampleBufferDelegate(self, queue: micQueue)

        if let output = micAudioOutput, micCaptureSession?.canAddOutput(output) == true {
            micCaptureSession?.addOutput(output)
        } else {
            throw RecorderError.configuration("Cannot add audio output to capture session")
        }

        micCaptureSession?.startRunning()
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

    private func startMicrophoneDuringRecording(
        deviceId: String?,
        deviceName: String?
    ) throws {
        guard let config = config else {
            throw RecorderError.configuration("Recording config not set")
        }

        let hasMicWriter = withStateLock { shared.micAudioAssetWriter != nil }
        if !hasMicWriter {
            let videoDir = (config.outputPath as NSString).deletingLastPathComponent
            let outputPath = (videoDir as NSString).appendingPathComponent("mic.m4a")
            let (writer, input) = try Self.makeAudioWriter(outputPath: outputPath, label: "mic")
            micAudioOutputPath = outputPath
            installMicrophoneWriter(writer, input: input)
        }

        try setupMicrophoneCaptureForRecording(at: microphoneStartTime) {
            try setupMicrophoneCapture(deviceId: deviceId, deviceName: deviceName)
        }
        micEnabled = true
    }

    private func installMicrophoneWriter(_ writer: AVAssetWriter, input: AVAssetWriterInput) {
        withStateLock {
            shared.micAudioAssetWriter = writer
            shared.micAudioInput = input
        }
        startMicrophoneWriterIfReady()
    }

    private struct MicrophoneTimelineSnapshot {
        let sessionStarted: Bool
        let videoFrameCount: Int
        let firstFrameTime: CMTime?
        let lastFrameTime: CMTime
        let lastVideoTime: CMTime
        let pauseStartTime: CMTime?
        let totalPauseDuration: CMTime
        let stream: SCStream?
        let testClockTime: CMTime?
        let testScreenClock: CMClock?
    }

    private func startMicrophoneWriterIfReady() {
        let writerAndInput = withStateLock { () -> (AVAssetWriter, AVAssetWriterInput)? in
            guard shared.sessionStarted, !shared.micWriterStartClaimed,
                  let writer = shared.micAudioAssetWriter, let input = shared.micAudioInput else {
                return nil
            }
            shared.micWriterStartClaimed = true
            return (writer, input)
        }
        guard let (writer, input) = writerAndInput else { return }
        writer.startSession(atSourceTime: .zero)
        let queue = makeAudioBufferQueue(writer: writer, input: input) { [weak self] buffer in
#if RECORDING_TIMELINE_TEST
            self?.testMicrophoneWrites.append((
                CMSampleBufferGetPresentationTimeStamp(buffer), CMSampleBufferGetDuration(buffer)
            ))
#endif
        }
        withStateLock {
            shared.micBufferQueue = queue
            shared.micAudioSessionStarted = true
        }
    }

    private func startMuxedAudioIfReady() {
        guard let writer = assetWriter else { return }
        let claim = withStateLock { () -> (AVAssetWriterInput, Bool, Bool)? in
            guard shared.sessionStarted,
                  shared.muxAudio,
                  !shared.muxedAudioStartClaimed,
                  let input = shared.muxedAudioInput else {
                return nil
            }
            shared.muxedAudioStartClaimed = true
            return (input, shared.systemAudioActive, shared.micAudioActive)
        }
        guard let (input, systemActive, micActive) = claim else { return }
        let queue = makeAudioBufferQueue(writer: writer, input: input) { _ in }
        guard let mixer = DirectAudioMixer(
            outputQueue: queue,
            systemActive: systemActive,
            micActive: micActive
        ) else {
            queue.reportFailure(RecorderError.capture("Could not initialize direct audio mixer"))
            return
        }
        let (latestSystem, latestMic) = withStateLock { () -> (Bool, Bool) in
            shared.muxedAudioBufferQueue = queue
            shared.directAudioMixer = mixer
            shared.muxedAudioSessionStarted = true
            return (shared.systemAudioActive, shared.micAudioActive)
        }
        if latestSystem != systemActive {
            mixer.setSourceActive(.system, latestSystem)
        }
        if latestMic != micActive {
            mixer.setSourceActive(.mic, latestMic)
        }
    }

    private func setupMicrophoneCaptureForRecording(at start: CMTime, setup: () throws -> Void) throws {
        micQueue.sync { micPendingStartTime = start }
        do {
            try setup()
        } catch {
            micQueue.sync { micPendingStartTime = nil }
            stopMicrophoneCapture()
            throw error
        }
    }

    private var microphoneStartTime: CMTime {
        microphoneScreenTimeline.position
    }

    private var microphoneScreenTimeline: (position: CMTime, paused: CMTime, hasVideo: Bool, origin: CMTime?, clock: CMClock?) {
        let snapshot = withStateLock { () -> MicrophoneTimelineSnapshot in
            #if RECORDING_TIMELINE_TEST
            let testClockTime = shared.testCameraClockTime
            let testScreenClock = shared.testMicrophoneScreenClock
            #else
            let testClockTime: CMTime? = nil
            let testScreenClock: CMClock? = nil
            #endif
            return MicrophoneTimelineSnapshot(
                sessionStarted: shared.sessionStarted,
                videoFrameCount: shared.videoFrameCount,
                firstFrameTime: shared.firstFrameTime,
                lastFrameTime: shared.lastFrameTime,
                lastVideoTime: shared.lastVideoTime,
                pauseStartTime: shared.pauseStartTime,
                totalPauseDuration: shared.totalPauseDuration,
                stream: shared.stream,
                testClockTime: testClockTime,
                testScreenClock: testScreenClock
            )
        }

        let hasVideo = snapshot.sessionStarted || snapshot.videoFrameCount > 0
        let fallback = hasVideo
            ? latestScreenPresentationTime(
                firstFrameTime: snapshot.firstFrameTime,
                lastFrameTime: snapshot.lastFrameTime,
                totalPauseDuration: snapshot.totalPauseDuration,
                lastVideoTime: snapshot.lastVideoTime
            )
            : .zero
        var clock: CMClock?
        if #available(macOS 13.0, *) { clock = snapshot.stream?.synchronizationClock }
        if let testClock = snapshot.testScreenClock { clock = testClock }
        let time: CMTime?
        if let testTime = snapshot.testClockTime {
            time = testTime
        } else if let clock {
            time = CMClockGetTime(clock)
        } else {
            time = nil
        }
        guard snapshot.sessionStarted, let origin = snapshot.firstFrameTime, origin.isNumeric,
              let time, time.isNumeric else {
            return (fallback, snapshot.totalPauseDuration, hasVideo, snapshot.firstFrameTime, clock)
        }
        let position = CMTimeSubtract(CMTimeSubtract(snapshot.pauseStartTime ?? time, origin), snapshot.totalPauseDuration)
        guard position.isNumeric else {
            return (fallback, snapshot.totalPauseDuration, hasVideo, origin, clock)
        }
        return (
            CMTimeMaximum(fallback, CMTimeMaximum(position, .zero)),
            snapshot.totalPauseDuration,
            hasVideo,
            origin,
            clock
        )
    }

    private func latestScreenPresentationTime(
        firstFrameTime: CMTime?,
        lastFrameTime: CMTime,
        totalPauseDuration: CMTime,
        lastVideoTime: CMTime
    ) -> CMTime {
        guard let firstFrameTime, firstFrameTime.isNumeric, lastFrameTime.isNumeric else {
            return lastVideoTime
        }
        let time = CMTimeSubtract(CMTimeSubtract(lastFrameTime, firstFrameTime), totalPauseDuration)
        guard time.isNumeric else { return lastVideoTime }
        return CMTimeMaximum(time, lastVideoTime)
    }

    func setMicrophone(enabled: Bool, deviceId: String?, deviceName: String?) throws {
        let currentState = state
        guard currentState == .recording || currentState == .paused else {
            throw RecorderError.invalidState(
                "Cannot change the microphone: recorder is \(currentState.rawValue)"
            )
        }

        if !enabled {
            micEnabled = false
            stopMicrophoneCapture()
            let mixer = withStateLock { () -> DirectAudioMixer? in
                shared.micAudioActive = false
                return shared.directAudioMixer
            }
            mixer?.setSourceActive(.mic, false)
            return
        }

        let isMuxAudio = withStateLock { shared.muxAudio }
        if isMuxAudio {
            let hasMuxedInput = withStateLock { shared.muxedAudioInput != nil }
            guard hasMuxedInput else {
                throw RecorderError.invalidState(
                    "Microphone cannot be changed for this recording"
                )
            }
            if micCaptureSession != nil {
                try swapMicrophoneDevice(deviceId: deviceId, deviceName: deviceName)
            } else {
                try setupMicrophoneCaptureForRecording(at: microphoneStartTime) {
                    try setupMicrophoneCapture(deviceId: deviceId, deviceName: deviceName)
                }
            }
            micEnabled = true
            let mixer = withStateLock { () -> DirectAudioMixer? in
                shared.micAudioActive = true
                return shared.directAudioMixer
            }
            mixer?.setSourceActive(.mic, true)
            return
        }

        if micCaptureSession != nil {
            try swapMicrophoneDevice(deviceId: deviceId, deviceName: deviceName)
            micEnabled = true
            return
        }

        try startMicrophoneDuringRecording(deviceId: deviceId, deviceName: deviceName)
    }

    func setSystemAudio(enabled: Bool) throws {
        let currentState = state
        guard currentState == .recording || currentState == .paused else {
            throw RecorderError.invalidState(
                "Cannot change system audio: recorder is \(currentState.rawValue)"
            )
        }

        let isMuxAudio = withStateLock { shared.muxAudio }
        if isMuxAudio {
            let hasMuxedInput = withStateLock { shared.muxedAudioInput != nil }
            guard systemAudioAvailable, hasMuxedInput else {
                throw RecorderError.invalidState(
                    "System audio cannot be changed for this recording"
                )
            }
            let mixer = withStateLock { () -> DirectAudioMixer? in
                shared.systemAudioActive = enabled
                return shared.directAudioMixer
            }
            if enabled {
                systemAudioEverActive = true
            }
            mixer?.setSourceActive(.system, enabled)
            return
        }

        let hasExistingWriter = audioQueue.sync { systemAudioAssetWriter != nil }
        guard systemAudioAvailable || hasExistingWriter else {
            throw RecorderError.invalidState(
                "System audio cannot be changed for this recording"
            )
        }

        if enabled && !hasExistingWriter {
            try startSystemAudioDuringRecording()
        }

        withStateLock {
            shared.systemAudioActive = enabled
        }
        if enabled {
            systemAudioEverActive = true
        }
    }

    private func startSystemAudioDuringRecording() throws {
        guard let config = config else {
            throw RecorderError.configuration("Recording config not set")
        }

        let videoDir = (config.outputPath as NSString).deletingLastPathComponent
        let outputPath = (videoDir as NSString).appendingPathComponent("system.m4a")
        let (writer, input) = try Self.makeAudioWriter(outputPath: outputPath, label: "system")
        audioQueue.sync {
            systemAudioOutputPath = outputPath
            systemAudioAssetWriter = writer
            systemAudioInput = input
            startSystemAudioWriterIfReady()
        }
    }

    private func startSystemAudioWriterIfReady() {
        let isStarted = withStateLock { shared.sessionStarted }
        guard isStarted, !systemAudioSessionStarted, let writer = systemAudioAssetWriter else { return }
        writer.startSession(atSourceTime: .zero)
        configureSystemAudioBufferQueue()
        systemAudioSessionStarted = true
    }

    func setCamera(enabled: Bool) throws {
        let currentState = state
        guard currentState == .recording || currentState == .paused else {
            throw RecorderError.invalidState(
                "Cannot change the camera: recorder is \(currentState.rawValue)"
            )
        }

        if enabled {
            if cameraRecorder.isRecording {
                cameraRecorder.unsuspend()
            } else {
                try startCameraDuringRecording()
            }
            openCameraRange()
            return
        }

        guard cameraRecorder.isRecording else { return }
        cameraRecorder.suspend()
        closeCameraRange()
    }

    private func startCameraDuringRecording() throws {
        guard let config = config else {
            throw RecorderError.configuration("Recording config not set")
        }
        guard !config.isDirect else {
            throw RecorderError.configuration("The camera cannot be recorded in direct mode")
        }

        let videoDir = (config.outputPath as NSString).deletingLastPathComponent
        let cameraOutputPath = (videoDir as NSString).appendingPathComponent("camera.mov")
        cameraRecorder.configure(
            deviceId: config.cameraDeviceId,
            deviceName: config.cameraDeviceName,
            frameRate: 30,
            outputPath: cameraOutputPath
        )
        let (isPaused, isStarted) = withStateLock {
            (shared.state == .paused || shared.pauseStartTime != nil, shared.sessionStarted)
        }
        try cameraRecorder.start(paused: isPaused)
        cameraEnabled = true
        if isStarted && !syncCameraWithScreenTimeline() {
            cameraRecorder.abort()
            cameraEnabled = false
            throw RecorderError.capture("Could not synchronize camera and screen clocks")
        }
    }

    private func syncCameraWithScreenTimeline() -> Bool {
        let snapshot = withStateLock {
            (origin: shared.firstFrameTime, paused: shared.totalPauseDuration, stream: shared.stream)
        }
        guard #available(macOS 13.0, *), let origin = snapshot.origin,
              let clock = snapshot.stream?.synchronizationClock else { return false }
        return cameraRecorder.syncWithScreenStart(origin: origin, clock: clock, pause: snapshot.paused)
    }

    private func openCameraRange() {
        guard cameraRangeOpenStart == nil else { return }
        cameraRangeOpenStart = cameraTimelinePosition
    }

    private func closeCameraRange(at position: Double? = nil) {
        guard let start = cameraRangeOpenStart else { return }
        cameraRangeOpenStart = nil
        cameraVisibleRanges.append((start, max(position ?? cameraTimelinePosition, start)))
    }

    private var cameraTimelinePosition: Double {
        let clockTime = screenClockTime
        return withStateLock { () -> Double in
            guard let time = clockTime else { return shared.recordingDuration }
            return cameraTimelinePositionLocked(at: time)
        }
    }

    private var screenClockTime: CMTime? {
        let (activeStream, testTime) = withStateLock { () -> (SCStream?, CMTime?) in
            #if RECORDING_TIMELINE_TEST
            return (shared.stream, shared.testCameraClockTime)
            #else
            return (shared.stream, nil)
            #endif
        }
        if let testTime { return testTime }
        guard #available(macOS 13.0, *), let clock = activeStream?.synchronizationClock else { return nil }
        return CMClockGetTime(clock)
    }

    private func cameraTimelinePositionLocked(at time: CMTime) -> Double {
        guard shared.sessionStarted, let origin = shared.firstFrameTime, origin.isNumeric else {
            return shared.recordingDuration
        }
        let position = CMTimeSubtract(CMTimeSubtract(shared.pauseStartTime ?? time, origin), shared.totalPauseDuration)
        guard position.isNumeric else { return shared.recordingDuration }
        let seconds = CMTimeGetSeconds(position)
        guard seconds.isFinite else { return shared.recordingDuration }
        return max(0, seconds)
    }

    func captureOutput(
        _ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        let acceptsSample = withStateLock {
            (shared.state == .recording || shared.acceptingStartupFrames)
                && shared.sessionStarted
                && (shared.muxAudio ? shared.muxedAudioSessionStarted : shared.micAudioSessionStarted)
        }
        guard acceptsSample else { return }

        micSampleCount += 1
        realignMicrophoneIfSourceChanged(connection)
        writeMicAudioSample(sampleBuffer, clock: micCaptureSession?.synchronizationClock)
    }

    private func realignMicrophoneIfSourceChanged(_ source: AnyObject) {
        let previous = micSource
        micSource = source
        guard let previous, previous !== source, micPendingStartTime == nil else { return }
        micPendingStartTime = .zero
    }

    private func writeMicAudioSample(_ rawSampleBuffer: CMSampleBuffer, clock: CMClock? = nil) {
        let target = withStateLock {
            (
                muxAudio: shared.muxAudio,
                micQueue: shared.micBufferQueue,
                muxedQueue: shared.muxedAudioBufferQueue,
                mixer: shared.directAudioMixer
            )
        }
        let errorQueue: AudioBufferQueue
        if target.muxAudio {
            guard let muxedQueue = target.muxedQueue, target.mixer != nil else { return }
            errorQueue = muxedQueue
        } else {
            guard let micQueue = target.micQueue else { return }
            errorQueue = micQueue
        }

        let screenTimeline = microphoneScreenTimeline
        guard screenTimeline.hasVideo else { return }
        guard let sampleBuffer = interleavedAudioSampleBuffer(rawSampleBuffer) else {
            errorQueue.reportFailure(RecorderError.capture("Could not normalize microphone audio"))
            return
        }

        let micTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        var sourceClock: AnyObject? = clock
        #if RECORDING_TIMELINE_TEST
        if let testClock = withStateLock({ shared.testMicrophoneClock }) { sourceClock = testClock }
        #endif
        var capturedPosition: CMTime?
        if (micPendingStartTime != nil || firstMicTime == nil),
           let sourceClock, let screenClock = screenTimeline.clock, let origin = screenTimeline.origin, origin.isNumeric {
            let screenTime = CMSyncConvertTime(micTime, from: sourceClock, to: screenClock)
            let position = CMTimeSubtract(CMTimeSubtract(screenTime, origin), screenTimeline.paused)
            if position.isNumeric { capturedPosition = CMTimeMaximum(position, .zero) }
        }

        if let pendingStart = micPendingStartTime {
            micPendingStartTime = nil
            let start = CMTimeMaximum(CMTimeMaximum(pendingStart, capturedPosition ?? .zero), lastMicWriteEndTime ?? .zero)
            firstMicTime = CMTimeSubtract(micTime, start)
            micPauseAnchor = screenTimeline.paused
            if target.muxAudio {
                lastMicWriteEndTime = start
            } else if !appendMicSilence(
                from: lastMicWriteEndTime ?? .zero,
                until: start,
                like: sampleBuffer,
                queue: errorQueue
            ) {
                return
            }
        } else if firstMicTime == nil {
            let start = CMTimeMaximum(capturedPosition ?? .zero, lastMicWriteEndTime ?? .zero)
            firstMicTime = CMTimeSubtract(micTime, start)
            micPauseAnchor = screenTimeline.paused
            if target.muxAudio {
                lastMicWriteEndTime = start
            } else if !appendMicSilence(
                from: lastMicWriteEndTime ?? .zero,
                until: start,
                like: sampleBuffer,
                queue: errorQueue
            ) {
                return
            }
        }

        guard let firstMic = firstMicTime else { return }

        let micRelativeTime = CMTimeSubtract(micTime, firstMic)
        var adjustedTime = micRelativeTime
        adjustedTime = CMTimeSubtract(
            adjustedTime,
            CMTimeSubtract(screenTimeline.paused, micPauseAnchor)
        )

        if CMTimeCompare(adjustedTime, .zero) < 0 {
            adjustedTime = .zero
        }

        let maxTime = CMTimeAdd(screenTimeline.position, CMTimeMake(value: 1, timescale: 10))
        if CMTimeCompare(adjustedTime, maxTime) > 0 {
            adjustedTime = maxTime
        }
        if let endTime = lastMicWriteEndTime, CMTimeCompare(adjustedTime, endTime) < 0 {
            adjustedTime = endTime
        }

        if target.muxAudio, let mixer = target.mixer {
            mixer.appendSampleBuffer(sampleBuffer, at: adjustedTime, source: .mic)
            let duration = CMSampleBufferGetDuration(sampleBuffer)
            if duration.isNumeric, CMTimeCompare(duration, .zero) > 0 {
                lastMicWriteEndTime = CMTimeAdd(adjustedTime, duration)
            }
            return
        }

        guard let adjustedBuffer = createAdjustedSampleBuffer(sampleBuffer, newTime: adjustedTime) else {
            errorQueue.reportFailure(RecorderError.capture("Could not time microphone audio"))
            return
        }
        _ = appendMicBufferToWriter(adjustedBuffer, queue: errorQueue)
    }

    private func appendMicSilence(
        from startTime: CMTime,
        until endTime: CMTime,
        like sampleBuffer: CMSampleBuffer,
        queue: AudioBufferQueue
    ) -> Bool {
        guard CMTimeCompare(startTime, endTime) < 0 else { return true }

        guard let muted = createMutedSampleBuffer(from: sampleBuffer) else {
            queue.reportFailure(RecorderError.capture("Could not create microphone silence"))
            return false
        }
        let step = CMSampleBufferGetDuration(muted)
        guard step.isNumeric, CMTimeCompare(step, .zero) > 0 else {
            queue.reportFailure(RecorderError.capture("Invalid microphone silence duration"))
            return false
        }
        if queue.enqueueSilence(muted, from: startTime, until: endTime) {
            lastMicWriteEndTime = endTime
            return true
        }
        return false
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
                  timing.presentationTimeStamp.isNumeric, timing.duration.isNumeric else { return nil }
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
            allocator: kCFAllocatorDefault, sampleBuffer: buffer,
            sampleRange: CFRange(location: 0, length: low), sampleBufferOut: &prefix
        ) == noErr else { return nil }
        return prefix
    }

    private func configureMicrophoneBufferQueue() {
        let writerAndInput = withStateLock { () -> (AVAssetWriter, AVAssetWriterInput)? in
            guard let writer = shared.micAudioAssetWriter, let input = shared.micAudioInput else { return nil }
            return (writer, input)
        }
        guard let (writer, input) = writerAndInput else { return }
        let queue = makeAudioBufferQueue(writer: writer, input: input) { [weak self] buffer in
#if RECORDING_TIMELINE_TEST
            self?.testMicrophoneWrites.append((
                CMSampleBufferGetPresentationTimeStamp(buffer), CMSampleBufferGetDuration(buffer)
            ))
#endif
        }
        withStateLock {
            shared.micBufferQueue = queue
        }
    }

    private func configureSystemAudioBufferQueue() {
        guard let writer = systemAudioAssetWriter, let input = systemAudioInput else { return }
        systemAudioBufferQueue = makeAudioBufferQueue(writer: writer, input: input) { _ in }
    }

    private func makeAudioBufferQueue(
        writer: AVAssetWriter,
        input: AVAssetWriterInput,
        onWrite: @escaping (CMSampleBuffer) -> Void
    ) -> AudioBufferQueue {
        let sessionID = withStateLock { shared.activeSessionID }
        return AudioBufferQueue(
            writer: writer,
            input: input,
            prefix: { [weak self] buffer, duration in self?.silencePrefix(buffer, fitting: duration) },
            adjust: { [weak self] buffer, time in self?.createAdjustedSampleBuffer(buffer, newTime: time) },
            onWrite: onWrite,
            onFailure: { [weak self] error in
                Task { @MainActor [weak self] in
                    guard let self, let sessionID,
                          self.withStateLock({ self.shared.activeSessionID }) == sessionID else { return }
                    self.onError?(sessionID, error)
                }
            }
        )
    }

    private func appendMicBufferToWriter(_ sampleBuffer: CMSampleBuffer, queue: AudioBufferQueue) -> Bool {
        guard queue.enqueue(sampleBuffer) else { return false }
        lastMicWriteEndTime = CMTimeAdd(
            CMSampleBufferGetPresentationTimeStamp(sampleBuffer),
            CMSampleBufferGetDuration(sampleBuffer)
        )
        return true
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

    private func createMutedSampleBuffer(from originalBuffer: CMSampleBuffer) -> CMSampleBuffer? {
        guard let formatDescription = CMSampleBufferGetFormatDescription(originalBuffer),
              let originalBlockBuffer = CMSampleBufferGetDataBuffer(originalBuffer) else {
            return nil
        }
        
        var totalLength: Int = 0
        var dataPointer: UnsafeMutablePointer<Int8>?
        
        let getStatus = CMBlockBufferGetDataPointer(
            originalBlockBuffer,
            atOffset: 0,
            lengthAtOffsetOut: nil,
            totalLengthOut: &totalLength,
            dataPointerOut: &dataPointer
        )
        
        guard getStatus == kCMBlockBufferNoErr, totalLength > 0 else {
            return nil
        }
        
        var newBlockBuffer: CMBlockBuffer?
        var status = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: totalLength,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: totalLength,
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &newBlockBuffer
        )
        
        guard status == kCMBlockBufferNoErr, let silentBlock = newBlockBuffer else {
            return nil
        }
        
        status = CMBlockBufferFillDataBytes(with: 0, blockBuffer: silentBlock, offsetIntoDestination: 0, dataLength: totalLength)
        guard status == kCMBlockBufferNoErr else {
            return nil
        }
        
        let numSamples = CMSampleBufferGetNumSamples(originalBuffer)
        guard var timing = sampleTimingEntries(originalBuffer) else { return nil }
        
        var sampleSizeArray: [Int] = []
        for i in 0..<numSamples {
            sampleSizeArray.append(CMSampleBufferGetSampleSize(originalBuffer, at: i))
        }
        
        var newSampleBuffer: CMSampleBuffer?
        status = CMSampleBufferCreate(
            allocator: kCFAllocatorDefault,
            dataBuffer: silentBlock,
            dataReady: true,
            makeDataReadyCallback: nil,
            refcon: nil,
            formatDescription: formatDescription,
            sampleCount: numSamples,
            sampleTimingEntryCount: timing.count,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: sampleSizeArray.count,
            sampleSizeArray: sampleSizeArray,
            sampleBufferOut: &newSampleBuffer
        )
        
        guard status == noErr else {
            return nil
        }
        
        return newSampleBuffer
    }

    func pause() throws {
        let currentState = state
        guard currentState == .recording else {
            throw RecorderError.invalidState("Cannot pause: recorder is \(currentState.rawValue)")
        }

        videoQueue.sync {
            let clockTime = screenClockTime
            withStateLock {
                if shared.sessionStarted {
                    if let time = clockTime, time.isNumeric, CMTimeCompare(time, shared.lastFrameTime) >= 0 {
                        shared.pauseStartTime = time
                    } else {
                        shared.pauseStartTime = shared.lastFrameTime
                    }
                } else {
                    shared.pauseStartTime = nil
                }
                shared.state = .paused
            }
        }

        if cursorTrackingEnabled {
            cursorTracker.pause()
        }

        if keyboardEnabled {
            keyboardTracker.pause()
        }

        if cameraEnabled {
            cameraRecorder.pause()
        }
    }

    func resume() throws {
        let currentState = state
        guard currentState == .paused else {
            throw RecorderError.invalidState("Cannot resume: recorder is \(currentState.rawValue)")
        }

        videoQueue.sync {
            defer { pausedScreenFrame = nil }
            let clockTime = screenClockTime
            struct ResumedState {
                let settledPause: Bool
                let pausedDuration: CMTime
                let cameraEnabled: Bool
                let frame: CMSampleBuffer?
                let position: CMTime?
            }
            let resumed = withStateLock { () -> ResumedState in
                if let start = shared.pauseStartTime, let time = clockTime,
                   time.isNumeric, CMTimeCompare(time, start) >= 0 {
                    shared.totalPauseDuration = CMTimeAdd(shared.totalPauseDuration, CMTimeSubtract(time, start))
                    shared.pauseStartTime = nil
                    let position = shared.firstFrameTime.map {
                        CMTimeSubtract(CMTimeSubtract(time, $0), shared.totalPauseDuration)
                    }
                    return ResumedState(
                        settledPause: true,
                        pausedDuration: shared.totalPauseDuration,
                        cameraEnabled: shared.cameraEnabled,
                        frame: pausedScreenFrame,
                        position: position
                    )
                }
                return ResumedState(
                    settledPause: false,
                    pausedDuration: shared.totalPauseDuration,
                    cameraEnabled: shared.cameraEnabled,
                    frame: nil,
                    position: nil
                )
            }
            if resumed.settledPause {
                if resumed.cameraEnabled {
                    cameraRecorder.resumeWithScreenPause(resumed.pausedDuration)
                }
                if let frame = resumed.frame, let position = resumed.position {
                    writeScreenFrame(frame, at: position)
                }
            }
            withStateLock {
                shared.state = .recording
            }
        }

        if cursorTrackingEnabled {
            cursorTracker.resume()
        }

        if keyboardEnabled {
            keyboardTracker.resume()
        }
    }

    @MainActor
    func stop() async throws -> RecordingResult {
        let currentState = state
        guard lifecycle.beginStop(state: currentState) else {
            throw RecorderError.invalidState(
                "Cannot stop: recorder is \(currentState.rawValue) or a lifecycle transition is in progress"
            )
        }
        streamFailures.markStopping()

        let stoppedPosition = videoQueue.sync { () -> Double in
            pausedScreenFrame = nil
            let clockTime = screenClockTime
            return withStateLock { () -> Double in
                let position = clockTime.map { cameraTimelinePositionLocked(at: $0) } ?? shared.recordingDuration
                shared.state = .idle
                return max(position, shared.recordingDuration)
            }
        }
        defer {
            resetRecordingState()
            lifecycle.finishStop()
        }

        #if RECORDING_TIMELINE_TEST
        testOnStopping?()
        #endif

        let cursorFilePath = cursorTrackingEnabled ? cursorTracker.stop() : nil

        var keysFilePath: String? = nil
        if keyboardEnabled {
            keysFilePath = keyboardTracker.stop()
        }

        let hadCamera = cameraEnabled
        var cameraFilePath: String? = nil
        if hadCamera {
            closeCameraRange(at: stoppedPosition)
            cameraRecorder.setVisibleRanges(cameraVisibleRanges)
            if let result = cameraRecorder.stop() {
                cameraFilePath = result.videoPath
            }
        }

        stopMicrophoneCapture()

        let activeStream = withStateLock { () -> SCStream? in
            let current = shared.stream
            shared.stream = nil
            return current
        }
        do {
            try await activeStream?.stopCapture()
        } catch {
            // Ignore stop errors
        }
        RecordingCaptureWindowRegistry.shared.setFilterUpdater(nil)

        waitForPendingSamples()

        if withStateLock({ shared.muxAudio }) {
            startMuxedAudioIfReady()
        }
        let initialLastVideoTime = withStateLock { shared.lastVideoTime }
        let latestVideoTime = pendingVideoFrame?.time ?? initialLastVideoTime
        let stopTime = CMTime(seconds: stoppedPosition, preferredTimescale: 600_000_000)
        let targetAudioEndTime: CMTime?
        if lastVideoFrame != nil || pendingVideoFrame != nil {
            targetAudioEndTime = CMTimeMaximum(stopTime, CMTimeAdd(latestVideoTime, videoFrameDuration))
        } else if stoppedPosition > 0 {
            targetAudioEndTime = stopTime
        } else {
            targetAudioEndTime = nil
        }
        let (currentDirectMixer, currentMuxedQueue, currentMuxedInput) = withStateLock {
            (shared.directAudioMixer, shared.muxedAudioBufferQueue, shared.muxedAudioInput)
        }
        currentDirectMixer?.flushAll(upTo: targetAudioEndTime)

        var finishingError: Error?
        var finalDuration = stoppedPosition
        var sessionEndTime: CMTime? = nil
        if let writer = assetWriter, let input = videoInput, let adaptor = pixelBufferAdaptor,
           writer.status == .writing {
            do {
                if let pending = pendingVideoFrame {
                    let finalizer = VideoFrameFinalizer(writer: writer, input: input, adaptor: adaptor, frame: pending.frame, time: pending.time)
                    try await finalizer.append()
                    lastVideoFrame = pending.frame
                    withStateLock {
                        shared.lastVideoTime = pending.time
                        shared.videoFrameCount += 1
                    }
                    pendingVideoFrame = nil
                }
            } catch {
                finishingError = error
            }
        }
        if let writer = assetWriter, let input = videoInput, let adaptor = pixelBufferAdaptor,
           let frame = lastVideoFrame, writer.status == .writing, finishingError == nil {
            let currentLastVideoTime = withStateLock { shared.lastVideoTime }
            let endTime = CMTimeMaximum(stopTime, CMTimeAdd(currentLastVideoTime, videoFrameDuration))
            let frameTime = CMTimeMaximum(
                CMTimeSubtract(endTime, videoFrameDuration),
                CMTimeAdd(currentLastVideoTime, CMTimeMultiplyByRatio(CMTimeSubtract(endTime, currentLastVideoTime), multiplier: 1, divisor: 2))
            )
            let finalizer = VideoFrameFinalizer(writer: writer, input: input, adaptor: adaptor, frame: frame, time: frameTime)
            do {
                try await finalizer.append()
                sessionEndTime = endTime
                finalDuration = CMTimeGetSeconds(endTime)
            } catch {
                finishingError = error
            }
        }
        videoInput?.markAsFinished()

        if let currentMuxedQueue {
            do {
                try await currentMuxedQueue.finish()
            } catch {
                if finishingError == nil { finishingError = error }
                if assetWriter?.status == .writing {
                    currentMuxedInput?.markAsFinished()
                }
            }
        } else {
            currentMuxedInput?.markAsFinished()
        }

        if let sessionEndTime, assetWriter?.status == .writing, finishingError == nil {
            assetWriter?.endSession(atSourceTime: sessionEndTime)
        }

        if let systemAudioBufferQueue {
            do {
                try await systemAudioBufferQueue.finish()
            } catch {
                finishingError = error
                if systemAudioAssetWriter?.status == .writing {
                    systemAudioInput?.markAsFinished()
                }
            }
        } else {
            systemAudioInput?.markAsFinished()
        }

        let (currentMicBufferQueue, currentMicWriter, currentMicInput) = withStateLock {
            (shared.micBufferQueue, shared.micAudioAssetWriter, shared.micAudioInput)
        }
        if let currentMicBufferQueue {
            do {
                try await currentMicBufferQueue.finish()
            } catch {
                if finishingError == nil { finishingError = error }
                if currentMicWriter?.status == .writing {
                    currentMicInput?.markAsFinished()
                }
            }
        } else {
            currentMicInput?.markAsFinished()
        }

        let finalPath = config?.outputPath ?? ""
        var finalSystemAudioPath = systemAudioOutputPath
        let finalMicAudioPath = micAudioOutputPath

        if assetWriter?.status == .writing {
            await assetWriter?.finishWriting()
        }

        if assetWriter?.status == .failed, let error = assetWriter?.error {
            if finishingError == nil {
                finishingError = RecorderError.capture("Asset writer error: \(error.localizedDescription)")
            }
        }

        if systemAudioAssetWriter?.status == .writing {
            await systemAudioAssetWriter?.finishWriting()
        }

        if systemAudioAssetWriter?.status == .failed, let error = systemAudioAssetWriter?.error {
            if finishingError == nil {
                finishingError = RecorderError.capture("System audio writer error: \(error.localizedDescription)")
            }
        }

        if currentMicWriter?.status == .writing {
            await currentMicWriter?.finishWriting()
        }

        if currentMicWriter?.status == .failed, let error = currentMicWriter?.error {
            if finishingError == nil {
                finishingError = RecorderError.capture("Mic audio writer error: \(error.localizedDescription)")
            }
        }

        for failure in streamFailures.close() {
            handleStreamFailure(failure.error, receivedDuringStop: failure.duringStop)
        }
        if finishingError == nil {
            finishingError = streamStopFailure
        }
        if let finishingError { throw finishingError }

        if let path = finalSystemAudioPath, !systemAudioEverActive {
            try? FileManager.default.removeItem(atPath: path)
            finalSystemAudioPath = nil
        }

        return RecordingResult(
            outputPath: finalPath,
            cursorPath: cursorFilePath,
            cameraPath: cameraFilePath,
            cameraTrackMissing: hadCamera && cameraFilePath == nil,
            keysPath: keysFilePath,
            systemAudioPath: finalSystemAudioPath,
            micAudioPath: finalMicAudioPath,
            duration: finalDuration,
            codec: activeCodecName,
            container: activeContainerName,
            fileSizeBytes: recordingFileSizeBytes(atPath: finalPath)
        )
    }

    func getStatus() -> (state: RecorderState, duration: Double) {
        withStateLock {
            (shared.state, shared.recordingDuration)
        }
    }

    private func waitForPendingSamples() {
        videoQueue.sync {}
        audioQueue.sync {}
        micQueue.sync {}
        writerQueue.sync {}
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        let streamID = ObjectIdentifier(stream)
        guard streamFailures.enqueue(error, from: streamID) else { return }
        Task { @MainActor [weak self] in
            guard let self else { return }
            for failure in self.streamFailures.drain(from: streamID) {
                self.handleStreamFailure(failure.error, receivedDuringStop: failure.duringStop)
            }
        }
    }

    @MainActor
    private func handleStreamFailure(_ error: Error, receivedDuringStop: Bool) {
        guard let sessionID = withStateLock({ shared.activeSessionID }) else { return }
        let classified = RecorderError.streamFailure(error, capturingWindow: config?.windowID != nil)
        if lifecycle.isStopping {
            if case RecorderError.targetClosed = classified { return }
            let native = error as NSError
            if receivedDuringStop && native.domain == SCStreamErrorDomain && native.code == SCStreamError.Code.userStopped.rawValue { return }
            if streamStopFailure == nil {
                streamStopFailure = RecorderError.capture("Screen capture stopped unexpectedly: \(error.localizedDescription)")
            }
            return
        }
        let currentState = state
        guard currentState == .recording || currentState == .paused || lifecycle.isStarting else { return }
        if lifecycle.isStarting {
            videoQueue.sync {
                startupFrame?.finish(throwing: classified)
                startupFrame = nil
            }
        }
        onError?(
            sessionID,
            classified
        )
    }

    @MainActor
    private func resetRecordingState() {
        RecordingCaptureWindowRegistry.shared.finishCaptureStart()
        RecordingCaptureWindowRegistry.shared.setFilterUpdater(nil)
        assetWriter = nil
        videoInput = nil
        pixelBufferAdaptor = nil
        activeCodecName = nil
        activeContainerName = nil
        cursorTrackingEnabled = false
        lastVideoFrame = nil
        pendingVideoFrame = nil
        systemAudioAssetWriter = nil
        systemAudioInput = nil
        systemAudioBufferQueue = nil
        systemAudioOutputPath = nil
        systemAudioSessionStarted = false
        systemAudioAvailable = false
        systemAudioEverActive = false
        lastSystemAudioEndTime = .zero
        systemAudioWrittenEndTime = .zero
        systemAudioGapRemainder = .zero
        micAudioOutputPath = nil
        micPendingStartTime = nil
        micSource = nil
        micPauseAnchor = .zero
        lastMicWriteEndTime = nil
        firstMicTime = nil
        cameraVisibleRanges = []
        cameraRangeOpenStart = nil
        pausedScreenFrame = nil
        streamStopFailure = nil
        withStateLock {
            shared = SharedState()
        }
        _ = streamFailures.close()
    }
}

@available(macOS 12.3, *)
extension ScreenCaptureRecorder: SCStreamOutput {
    func stream(
        _ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        handleStreamSample(sampleBuffer, type: type, streamID: ObjectIdentifier(stream))
    }

    private func handleStreamSample(_ sampleBuffer: CMSampleBuffer, type: SCStreamOutputType, streamID: ObjectIdentifier) {
        guard streamFailures.isCurrent(streamID) else { return }
        handleStreamSample(sampleBuffer, type: type)
    }

    private func handleStreamSample(_ sampleBuffer: CMSampleBuffer, type: SCStreamOutputType) {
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

        enum ScreenAction {
            case ignore
            case recordPausedFrame
            case process(
                isFirstFrame: Bool,
                firstTime: CMTime,
                pausedDuration: CMTime,
                settledPause: Bool,
                cameraEnabled: Bool,
                activeSessionID: RecorderSessionID?
            )
        }

        let action = withStateLock { () -> ScreenAction in
            if shared.state == .paused {
                if shared.pauseStartTime == nil {
                    shared.pauseStartTime = currentTime
                }
                return .recordPausedFrame
            }

            guard shared.state == .recording || shared.acceptingStartupFrames else {
                return .ignore
            }

            if !shared.sessionStarted {
                guard ScreenCaptureFrame.canAnchorTimeline(sampleBuffer, type: .screen) else {
                    return .ignore
                }
            }

            var settledPause = false
            if let pauseStart = shared.pauseStartTime {
                let pauseDuration = CMTimeSubtract(currentTime, pauseStart)
                shared.totalPauseDuration = CMTimeAdd(shared.totalPauseDuration, pauseDuration)
                shared.pauseStartTime = nil
                settledPause = true
            }

            let isFirstFrame = !shared.sessionStarted
            if isFirstFrame {
                shared.firstFrameTime = currentTime
                shared.sessionStarted = true
            }

            guard let firstTime = shared.firstFrameTime else { return .ignore }
            return .process(
                isFirstFrame: isFirstFrame,
                firstTime: firstTime,
                pausedDuration: shared.totalPauseDuration,
                settledPause: settledPause,
                cameraEnabled: shared.cameraEnabled,
                activeSessionID: shared.activeSessionID
            )
        }

        switch action {
        case .ignore:
            return
        case .recordPausedFrame:
            if CMSampleBufferGetImageBuffer(sampleBuffer) != nil {
                pausedScreenFrame = sampleBuffer
            }
            return
        case let .process(isFirstFrame, firstTime, pausedDuration, settledPause, isCameraEnabled, sessionID):
            if isFirstFrame {
                assetWriter?.startSession(atSourceTime: .zero)
                if cursorTrackingEnabled {
                    cursorTracker.syncWithVideoStart()
                }
                if keyboardEnabled {
                    keyboardTracker.syncWithVideoStart()
                }
                if isCameraEnabled {
                    if !syncCameraWithScreenTimeline(), let sessionID {
                        Task { @MainActor in
                            self.onError?(sessionID, RecorderError.capture("Could not synchronize camera and screen clocks"))
                        }
                    }
                }
                onFirstFrame?()
                if withStateLock({ shared.muxAudio }) {
                    startMuxedAudioIfReady()
                } else {
                    audioQueue.async { [weak self] in
                        self?.startSystemAudioWriterIfReady()
                    }
                    startMicrophoneWriterIfReady()
                }
            }

            if settledPause && isCameraEnabled {
                cameraRecorder.resumeWithScreenPause(pausedDuration)
            }

            var presentationTime = CMTimeSubtract(currentTime, firstTime)
            presentationTime = CMTimeSubtract(presentationTime, pausedDuration)
            if CMTimeCompare(presentationTime, .zero) < 0 {
                presentationTime = .zero
            }

            withStateLock {
                shared.lastFrameTime = currentTime
                shared.recordingDuration = CMTimeGetSeconds(presentationTime)
            }

            writeScreenFrame(sampleBuffer, at: presentationTime)
        }
    }

    @available(macOS 13.0, *)
    private func handleAudioSample(_ sampleBuffer: CMSampleBuffer) {
        let currentTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)

        enum AudioAction {
            case ignore
            case settleOnly(pausedDuration: CMTime, cameraEnabled: Bool)
            case advanceSilence(
                firstTime: CMTime,
                pausedDuration: CMTime,
                settledPause: Bool,
                cameraEnabled: Bool
            )
            case process(
                firstTime: CMTime,
                pausedDuration: CMTime,
                settledPause: Bool,
                cameraEnabled: Bool
            )
        }

        let action = withStateLock { () -> AudioAction in
            guard shared.state != .paused else { return .ignore }
            guard shared.state == .recording || shared.acceptingStartupFrames else { return .ignore }
            guard shared.sessionStarted, let firstTime = shared.firstFrameTime else { return .ignore }

            var settledPause = false
            if let pauseStart = shared.pauseStartTime {
                let pauseDuration = CMTimeSubtract(currentTime, pauseStart)
                shared.totalPauseDuration = CMTimeAdd(shared.totalPauseDuration, pauseDuration)
                shared.pauseStartTime = nil
                settledPause = true
            }

            guard shared.systemAudioActive else {
                if shared.muxAudio && !shared.micAudioActive {
                    return .advanceSilence(
                        firstTime: firstTime,
                        pausedDuration: shared.totalPauseDuration,
                        settledPause: settledPause,
                        cameraEnabled: shared.cameraEnabled
                    )
                }
                return settledPause
                    ? .settleOnly(pausedDuration: shared.totalPauseDuration, cameraEnabled: shared.cameraEnabled)
                    : .ignore
            }

            return .process(
                firstTime: firstTime,
                pausedDuration: shared.totalPauseDuration,
                settledPause: settledPause,
                cameraEnabled: shared.cameraEnabled
            )
        }

        switch action {
        case .ignore:
            return
        case let .settleOnly(pausedDuration, isCameraEnabled):
            if isCameraEnabled {
                cameraRecorder.resumeWithScreenPause(pausedDuration)
            }
            return
        case let .advanceSilence(firstTime, pausedDuration, settledPause, isCameraEnabled):
            if settledPause && isCameraEnabled {
                cameraRecorder.resumeWithScreenPause(pausedDuration)
            }
            startMuxedAudioIfReady()
            let mixer = withStateLock { shared.directAudioMixer }
            guard let mixer else { return }
            let duration = CMSampleBufferGetDuration(sampleBuffer)
            let sampleEnd = (duration.isNumeric && CMTimeCompare(duration, .zero) > 0)
                ? CMTimeAdd(currentTime, duration)
                : currentTime
            let endTime = CMTimeSubtract(CMTimeSubtract(sampleEnd, firstTime), pausedDuration)
            if endTime.isNumeric && CMTimeCompare(endTime, .zero) > 0 {
                mixer.advanceSilence(to: endTime)
            }
            return
        case let .process(firstTime, pausedDuration, settledPause, isCameraEnabled):
            if settledPause && isCameraEnabled {
                cameraRecorder.resumeWithScreenPause(pausedDuration)
            }

            let isMuxAudio = withStateLock { shared.muxAudio }
            let errorQueue: AudioBufferQueue
            let directMixer: DirectAudioMixer?
            if isMuxAudio {
                startMuxedAudioIfReady()
                let muxed = withStateLock { (shared.muxedAudioBufferQueue, shared.directAudioMixer) }
                guard let muxedQueue = muxed.0, let mixer = muxed.1 else { return }
                errorQueue = muxedQueue
                directMixer = mixer
            } else {
                startSystemAudioWriterIfReady()
                guard let systemAudioBufferQueue else { return }
                errorQueue = systemAudioBufferQueue
                directMixer = nil
            }

            guard let interleaved = interleavedAudioSampleBuffer(sampleBuffer) else {
                errorQueue.reportFailure(
                    RecorderError.capture("Could not normalize non-interleaved system audio")
                )
                return
            }

            var presentationTime = CMTimeSubtract(currentTime, firstTime)
            presentationTime = CMTimeSubtract(presentationTime, pausedDuration)
            var timedSampleBuffer = interleaved

            if CMTimeCompare(presentationTime, .zero) < 0 {
                let timelineStart = CMTimeAdd(firstTime, pausedDuration)
                do {
                    guard let suffix = try audioSuffix(interleaved, atOrAfter: timelineStart) else { return }
                    timedSampleBuffer = suffix
                    presentationTime = CMTimeSubtract(CMSampleBufferGetPresentationTimeStamp(suffix), timelineStart)
                } catch {
                    errorQueue.reportFailure(
                        RecorderError.capture("Pre-anchor system audio trim failed: \(error.localizedDescription)")
                    )
                    return
                }
            }

            if let directMixer {
                appendDirectSystemAudioBuffer(
                    timedSampleBuffer,
                    at: presentationTime,
                    mixer: directMixer,
                    errorQueue: errorQueue
                )
                return
            }

            appendSystemAudioBuffer(timedSampleBuffer, at: presentationTime)
        }
    }

    private func writeScreenFrame(_ sampleBuffer: CMSampleBuffer, at presentationTime: CMTime) {
        guard presentationTime.isNumeric, CMTimeCompare(presentationTime, .zero) >= 0 else { return }
        guard let videoInput = videoInput,
            let pixelBufferAdaptor = pixelBufferAdaptor
        else { return }

        let (currentFrameCount, currentLastVideoTime) = withStateLock {
            (shared.videoFrameCount, shared.lastVideoTime)
        }
        if currentFrameCount > 0 && CMTimeCompare(presentationTime, currentLastVideoTime) <= 0 {
            return
        }

        if let pendingVideoFrame, CMTimeCompare(presentationTime, pendingVideoFrame.time) <= 0 {
            return
        }

        guard let capturedImage = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }

        let time = presentationTime
        writerQueue.sync {
            let imageBuffer = config?.windowID == nil ? capturedImage : windowFrame.centered(
                capturedImage, sample: sampleBuffer, pool: pixelBufferAdaptor.pixelBufferPool
            )
            #if RECORDING_TIMELINE_TEST
            if testVideoBackpressure {
                pendingVideoFrame = (imageBuffer, time)
                return
            }
            #endif
            if let pending = pendingVideoFrame {
                guard appendVideoFrame(pending.frame, at: pending.time, input: videoInput, adaptor: pixelBufferAdaptor) else {
                    pendingVideoFrame = (imageBuffer, time)
                    return
                }
                pendingVideoFrame = nil
            }
            if !appendVideoFrame(imageBuffer, at: time, input: videoInput, adaptor: pixelBufferAdaptor) {
                pendingVideoFrame = (imageBuffer, time)
            }
        }
        if let startupFrame {
            if let writer = assetWriter, writer.status == .failed {
                startupFrame.finish(throwing: RecorderError.capture(
                    writer.error?.localizedDescription ?? "Failed to write the first screen frame"
                ))
            } else {
                startupFrame.yield(())
                startupFrame.finish()
            }
            self.startupFrame = nil
        }
    }

    private func appendVideoFrame(_ frame: CVPixelBuffer, at time: CMTime, input: AVAssetWriterInput,
                                  adaptor: AVAssetWriterInputPixelBufferAdaptor) -> Bool {
        guard assetWriter?.status == .writing, input.isReadyForMoreMediaData,
              adaptor.append(frame, withPresentationTime: time) else { return false }
        withStateLock {
            shared.videoFrameCount += 1
            shared.lastVideoTime = time
        }
        lastVideoFrame = frame
        return true
    }

    #if RECORDING_TIMELINE_TEST
    @MainActor
    func testBeginStreamStartup(config: RecordingConfig, sessionID: RecorderSessionID) {
        precondition(lifecycle.beginStart(state: state))
        self.config = config
        withStateLock { shared.activeSessionID = sessionID }
    }

    @MainActor
    func testStreamFailure(_ error: Error, isCurrentStream: Bool) {
        if isCurrentStream { handleStreamFailure(error, receivedDuringStop: lifecycle.isStopping) }
    }

    @MainActor
    func testActivateStream(_ stream: AnyObject) {
        streamFailures.activate(ObjectIdentifier(stream))
    }

    func testQueueStreamFailure(_ error: Error, stream: AnyObject) -> Bool {
        streamFailures.enqueue(error, from: ObjectIdentifier(stream))
    }

    @MainActor
    func testFinishStreamStartup(recording: Bool) {
        lifecycle.finishStart()
        withStateLock {
            shared.state = recording ? .recording : .idle
            if !recording { shared.activeSessionID = nil }
        }
    }

    func testStartTimeline() {
        withStateLock { shared.state = .recording }
    }

    func testSetCameraClockTime(_ time: CMTime?) {
        withStateLock { shared.testCameraClockTime = time }
    }

    func testSetMicrophoneClocks(_ microphone: AnyObject?, _ screen: CMClock?) {
        withStateLock {
            shared.testMicrophoneClock = microphone
            shared.testMicrophoneScreenClock = screen
        }
    }

    func testSetVideoBackpressure(_ enabled: Bool) {
        testVideoBackpressure = enabled
    }

    func testOpenCameraRange() { openCameraRange() }
    func testCloseCameraRange(at position: Double? = nil) { closeCameraRange(at: position) }
    var testCameraRanges: [(start: Double, end: Double)] { cameraVisibleRanges }

    func testProcessSample(_ sampleBuffer: CMSampleBuffer, type: SCStreamOutputType) {
        if type == .audio {
            audioQueue.sync { handleStreamSample(sampleBuffer, type: type) }
            return
        }
        handleStreamSample(sampleBuffer, type: type)
    }

    func testProcessStreamSample(_ sampleBuffer: CMSampleBuffer, type: SCStreamOutputType, stream: AnyObject) {
        let streamID = ObjectIdentifier(stream)
        if type == .audio {
            audioQueue.sync { handleStreamSample(sampleBuffer, type: type, streamID: streamID) }
            return
        }
        handleStreamSample(sampleBuffer, type: type, streamID: streamID)
    }

    func testBeginResume(from time: CMTime) {
        withStateLock { shared.pauseStartTime = time }
    }

    var testTimeline: (started: Bool, first: CMTime?, pause: CMTime?, pausedDuration: CMTime) {
        withStateLock {
            (shared.sessionStarted, shared.firstFrameTime, shared.pauseStartTime, shared.totalPauseDuration)
        }
    }

    func testMutedSample(_ sampleBuffer: CMSampleBuffer) -> CMSampleBuffer? {
        createMutedSampleBuffer(from: sampleBuffer)
    }

    func testAdjustedSample(_ sampleBuffer: CMSampleBuffer, at time: CMTime) -> CMSampleBuffer? {
        createAdjustedSampleBuffer(sampleBuffer, newTime: time)
    }

    func testInterleavedAudioSampleBuffer(_ sampleBuffer: CMSampleBuffer) -> CMSampleBuffer? {
        interleavedAudioSampleBuffer(sampleBuffer)
    }

    func testAudioSuffix(_ sampleBuffer: CMSampleBuffer, atOrAfter time: CMTime) -> CMSampleBuffer? {
        guard let normalized = interleavedAudioSampleBuffer(sampleBuffer) else { return nil }
        return try? audioSuffix(normalized, atOrAfter: time)
    }

    func testSilencePrefix(_ sampleBuffer: CMSampleBuffer, fitting duration: CMTime) -> CMSampleBuffer? {
        silencePrefix(sampleBuffer, fitting: duration)
    }

    func testConfigureMicrophone(writer: AVAssetWriter, input: AVAssetWriterInput, writtenVideo: Bool = true) {
        withStateLock {
            shared.micAudioAssetWriter = writer
            shared.micAudioInput = input
            if writtenVideo {
                shared.videoFrameCount = 1
                shared.lastVideoTime = CMTime(value: 1, timescale: 1)
            }
        }
        configureMicrophoneBufferQueue()
    }

    func testInstallMicrophoneWriter(_ writer: AVAssetWriter, input: AVAssetWriterInput) {
        installMicrophoneWriter(writer, input: input)
    }

    var testMicrophoneWriterStarted: Bool { withStateLock { shared.micAudioSessionStarted } }

    func testWriteMicrophone(_ sampleBuffer: CMSampleBuffer, pendingStart: CMTime) {
        micPendingStartTime = pendingStart
        writeMicAudioSample(sampleBuffer)
    }

    func testEnableMicrophone(_ sampleBuffer: CMSampleBuffer) {
        micPendingStartTime = microphoneStartTime
        writeMicAudioSample(sampleBuffer)
    }

    func testEnableMicrophoneDuringSetup(_ sampleBuffer: CMSampleBuffer) throws {
        try setupMicrophoneCaptureForRecording(at: microphoneStartTime) {
            self.micQueue.sync { self.writeMicAudioSample(sampleBuffer) }
        }
    }

    func testArmMicrophoneDuringSetup() throws {
        try setupMicrophoneCaptureForRecording(at: microphoneStartTime) {}
    }

    func testFailedMicrophoneSetup() throws {
        try setupMicrophoneCaptureForRecording(at: CMTime(value: 20, timescale: 1)) {
            throw RecorderError.configuration("Synthetic setup failure")
        }
    }

    var testMicrophonePending: CMTime? { micQueue.sync { micPendingStartTime } }

    var testMicrophoneEnd: CMTime? { lastMicWriteEndTime }

    func testContinueMicrophone(_ sampleBuffer: CMSampleBuffer, source: AnyObject? = nil) {
        if let source { realignMicrophoneIfSourceChanged(source) }
        writeMicAudioSample(sampleBuffer)
    }

    func testFinishMicrophone() async throws {
        let queue = withStateLock { shared.micBufferQueue }
        try await queue?.finish()
    }

    func testConfigureSystemAudio(writer: AVAssetWriter, input: AVAssetWriterInput) {
        audioQueue.sync {
            systemAudioAssetWriter = writer
            systemAudioInput = input
            configureSystemAudioBufferQueue()
        }
    }

    func testConfigureSystemAudioForStream(writer: AVAssetWriter, input: AVAssetWriterInput) {
        audioQueue.sync {
            systemAudioAssetWriter = writer
            systemAudioInput = input
            configureSystemAudioBufferQueue()
            systemAudioSessionStarted = true
        }
        withStateLock { shared.systemAudioActive = true }
    }

    func testConfigureLazySystemAudio(outputDirectory: URL) {
        config = RecordingConfig(
            x: nil, y: nil, width: nil, height: nil, displayID: nil, windowID: nil,
            excludedWindowIDs: [], includeAudio: false, micEnabled: false,
            micDeviceId: nil, micDeviceName: nil, cameraEnabled: false,
            cameraDeviceId: nil, cameraDeviceName: nil, keyboardEnabled: false,
            frameRate: 30, outputPath: outputDirectory.appendingPathComponent("recording.mov").path,
            iosDeviceId: nil, iosDeviceName: nil
        )
        systemAudioAvailable = true
        systemAudioEverActive = false
        withStateLock {
            shared.state = .recording
            shared.systemAudioActive = false
        }
    }

    var testHasSystemAudioWriter: Bool {
        audioQueue.sync { systemAudioAssetWriter != nil }
    }

    var testSystemAudioFragmentInterval: CMTime? {
        audioQueue.sync { systemAudioAssetWriter?.movieFragmentInterval }
    }

    var testVideoWriterFragmentInterval: CMTime? {
        assetWriter?.movieFragmentInterval
    }

    func testFinalizeSystemAudioWriter() async throws {
        let (queue, writer) = audioQueue.sync { (systemAudioBufferQueue, systemAudioAssetWriter) }
        try await queue?.finish()
        if writer?.status == .writing {
            await writer?.finishWriting()
        }
    }

    func testWriteSystemAudio(_ sampleBuffer: CMSampleBuffer, at time: CMTime) {
        audioQueue.sync {
            appendSystemAudioBuffer(sampleBuffer, at: time)
        }
    }

    func testFinishSystemAudio() async throws {
        let queue = audioQueue.sync { systemAudioBufferQueue }
        try await queue?.finish()
    }

    func testConfigureStop(writer: AVAssetWriter, input: AVAssetWriterInput) {
        assetWriter = writer
        videoInput = input
        withStateLock { shared.state = .recording }
    }

    @MainActor
    func testConfigureScreenWriter(outputURL: URL, size: Int) async throws {
        let prepared = try await Self.prepareVideoWriter(
            outputURL: outputURL,
            videoWidth: size,
            videoHeight: size,
            frameRate: 30,
            isWindow: false
        )
        assetWriter = prepared.writer
        videoInput = prepared.videoInput
        pixelBufferAdaptor = prepared.pixelBufferAdaptor
        activeCodecName = prepared.codecName
        activeContainerName = prepared.containerName
        precondition(assetWriter?.startWriting() == true)
    }

    func testSetDirectMicActive(_ active: Bool) {
        micEnabled = active
        micQueue.sync {
            micPendingStartTime = active ? microphoneStartTime : nil
        }
        let mixer = withStateLock { () -> DirectAudioMixer? in
            shared.micAudioActive = active
            return shared.directAudioMixer
        }
        mixer?.setSourceActive(.mic, active)
    }

    @MainActor
    func testConfigureDirectScreenWriter(
        outputURL: URL,
        size: Int,
        codec: String? = "h264",
        container: String? = "mp4",
        bitrateKbps: Int? = 8_000,
        fragmented: Bool = true,
        includeAudio: Bool = true,
        micEnabled: Bool = true
    ) async throws {
        config = RecordingConfig(
            x: nil, y: nil, width: nil, height: nil, displayID: nil, windowID: nil,
            excludedWindowIDs: [], includeAudio: includeAudio, micEnabled: micEnabled,
            micDeviceId: nil, micDeviceName: nil, cameraEnabled: false,
            cameraDeviceId: nil, cameraDeviceName: nil, keyboardEnabled: false,
            frameRate: 30, outputPath: outputURL.path, iosDeviceId: nil, iosDeviceName: nil,
            mode: "direct", container: container, codec: codec,
            bitrateKbps: bitrateKbps, muxAudio: true, captureCursor: true,
            trackCursor: false, fragmented: fragmented
        )
        let prepared = try await Self.prepareVideoWriter(
            outputURL: outputURL,
            videoWidth: size,
            videoHeight: size,
            frameRate: 30,
            isWindow: false,
            mode: "direct",
            container: container,
            codec: codec,
            bitrateKbps: bitrateKbps,
            fragmented: fragmented,
            muxAudio: true
        )
        assetWriter = prepared.writer
        videoInput = prepared.videoInput
        pixelBufferAdaptor = prepared.pixelBufferAdaptor
        activeCodecName = prepared.codecName
        activeContainerName = prepared.containerName
        cursorTrackingEnabled = false
        systemAudioAvailable = true
        systemAudioEverActive = includeAudio
        self.micEnabled = micEnabled
        withStateLock {
            shared.state = .recording
            shared.muxAudio = true
            shared.muxedAudioInput = prepared.muxedAudioInput
            shared.systemAudioActive = includeAudio
            shared.micAudioActive = micEnabled
        }
        precondition(assetWriter?.startWriting() == true)
    }

    @MainActor
    func testCancelScreenWriter() {
        assetWriter?.cancelWriting()
        assetWriter = nil
        videoInput = nil
        pixelBufferAdaptor = nil
        activeCodecName = nil
        activeContainerName = nil
        withStateLock {
            shared.directAudioMixer?.cancel()
            shared.muxedAudioBufferQueue?.cancel()
            shared.directAudioMixer = nil
            shared.muxedAudioBufferQueue = nil
            shared.muxedAudioInput = nil
            shared.muxAudio = false
        }
    }

    @MainActor
    func testStartScreenStream(_ start: @MainActor () async throws -> Void) async throws {
        try await startScreenStream(start)
    }

    func testConfigureCamera(writer: AVAssetWriter, input: AVAssetWriterInput, path: String) {
        cameraRecorder.testConfigureWriter(writer, input: input, path: path)
        cameraEnabled = true
    }
    #endif

    private func appendDirectSystemAudioBuffer(
        _ sampleBuffer: CMSampleBuffer,
        at time: CMTime,
        mixer: DirectAudioMixer,
        errorQueue: AudioBufferQueue
    ) {
        guard time.isNumeric, CMTimeCompare(time, .zero) >= 0 else {
            errorQueue.reportFailure(RecorderError.capture("Invalid system audio timestamp"))
            return
        }
        let duration = CMSampleBufferGetDuration(sampleBuffer)
        guard duration.isNumeric, CMTimeCompare(duration, .zero) > 0 else {
            errorQueue.reportFailure(RecorderError.capture("Invalid system audio duration"))
            return
        }
        let end = CMTimeAdd(time, duration)
        guard end.isNumeric else {
            errorQueue.reportFailure(RecorderError.capture("Invalid system audio end time"))
            return
        }
        guard CMTimeCompare(end, lastSystemAudioEndTime) > 0 else { return }

        let remaining: CMSampleBuffer
        let effectiveStart: CMTime
        if CMTimeCompare(time, lastSystemAudioEndTime) < 0 {
            guard let adjustedBuffer = createAdjustedSampleBuffer(sampleBuffer, newTime: time) else {
                errorQueue.reportFailure(RecorderError.capture("Could not time system audio"))
                return
            }
            do {
                guard let suffix = try audioSuffix(adjustedBuffer, atOrAfter: lastSystemAudioEndTime) else { return }
                remaining = suffix
                effectiveStart = CMSampleBufferGetPresentationTimeStamp(suffix)
            } catch {
                errorQueue.reportFailure(
                    RecorderError.capture("System audio overlap trim failed: \(error.localizedDescription)")
                )
                return
            }
        } else {
            remaining = sampleBuffer
            effectiveStart = time
        }

        let remainingDuration = CMSampleBufferGetDuration(remaining)
        guard effectiveStart.isNumeric, remainingDuration.isNumeric,
              CMTimeCompare(remainingDuration, .zero) > 0 else {
            errorQueue.reportFailure(RecorderError.capture("Invalid trimmed system audio timing"))
            return
        }
        mixer.appendSampleBuffer(remaining, at: effectiveStart, source: .system)
        lastSystemAudioEndTime = CMTimeAdd(effectiveStart, remainingDuration)
    }

    private func appendSystemAudioBuffer(_ sampleBuffer: CMSampleBuffer, at time: CMTime) {
        guard time.isNumeric, CMTimeCompare(time, .zero) >= 0 else {
            systemAudioBufferQueue?.reportFailure(RecorderError.capture("Invalid system audio timestamp"))
            return
        }
        let duration = CMSampleBufferGetDuration(sampleBuffer)
        guard duration.isNumeric, CMTimeCompare(duration, .zero) > 0 else {
            systemAudioBufferQueue?.reportFailure(RecorderError.capture("Invalid system audio duration"))
            return
        }
        guard let adjustedBuffer = createAdjustedSampleBuffer(sampleBuffer, newTime: time) else {
            systemAudioBufferQueue?.reportFailure(RecorderError.capture("Could not time system audio"))
            return
        }
        guard let systemAudioBufferQueue else { return }
        let end = CMTimeAdd(time, duration)
        guard end.isNumeric else {
            systemAudioBufferQueue.reportFailure(RecorderError.capture("Invalid system audio end time"))
            return
        }
        guard CMTimeCompare(end, lastSystemAudioEndTime) > 0 else { return }
        let remaining: CMSampleBuffer
        if CMTimeCompare(time, lastSystemAudioEndTime) < 0 {
            do {
                guard let suffix = try audioSuffix(adjustedBuffer, atOrAfter: lastSystemAudioEndTime) else { return }
                remaining = suffix
            } catch {
                systemAudioBufferQueue.reportFailure(
                    RecorderError.capture("System audio overlap trim failed: \(error.localizedDescription)")
                )
                return
            }
        } else {
            remaining = adjustedBuffer
        }
        let start = CMSampleBufferGetPresentationTimeStamp(remaining)
        let remainingDuration = CMSampleBufferGetDuration(remaining)
        guard start.isNumeric, remainingDuration.isNumeric,
              CMTimeCompare(remainingDuration, .zero) > 0 else {
            systemAudioBufferQueue.reportFailure(RecorderError.capture("Invalid trimmed system audio timing"))
            return
        }
        let gap = CMTimeAdd(systemAudioGapRemainder, CMTimeSubtract(start, lastSystemAudioEndTime))
        guard gap.isNumeric, CMTimeCompare(gap, .zero) >= 0 else {
            systemAudioBufferQueue.reportFailure(RecorderError.capture("Invalid system audio gap"))
            return
        }
        let padding: CMTime
        do {
            padding = try audioPaddingDuration(sampleBuffer, fitting: gap)
        } catch {
            systemAudioBufferQueue.reportFailure(error)
            return
        }
        let outputStart = CMTimeAdd(systemAudioWrittenEndTime, padding)
        guard outputStart.isNumeric else {
            systemAudioBufferQueue.reportFailure(RecorderError.capture("Invalid system audio output time"))
            return
        }
        if CMTimeCompare(padding, .zero) > 0 {
            guard let silence = createMutedSampleBuffer(from: sampleBuffer) else {
                systemAudioBufferQueue.reportFailure(RecorderError.capture("Could not create system audio silence"))
                return
            }
            guard systemAudioBufferQueue.enqueueSilence(silence, from: systemAudioWrittenEndTime, until: outputStart) else { return }
        }
        let output: CMSampleBuffer
        if CMTimeCompare(start, outputStart) == 0 {
            output = remaining
        } else if let aligned = createAdjustedSampleBuffer(remaining, newTime: outputStart) {
            output = aligned
        } else {
            systemAudioBufferQueue.reportFailure(RecorderError.capture("Could not align system audio"))
            return
        }
        guard systemAudioBufferQueue.enqueue(output) else { return }
        lastSystemAudioEndTime = CMTimeAdd(start, remainingDuration)
        systemAudioWrittenEndTime = CMTimeAdd(outputStart, remainingDuration)
        systemAudioGapRemainder = CMTimeSubtract(gap, padding)
    }

    private func audioPaddingDuration(_ buffer: CMSampleBuffer, fitting gap: CMTime) throws -> CMTime {
        guard CMTimeCompare(gap, .zero) > 0 else { return .zero }
        let duration = CMSampleBufferGetDuration(buffer)
        guard duration.isNumeric, duration.value > 0, duration.timescale > 0 else {
            throw RecorderError.capture("Invalid system audio padding duration")
        }
        let ticks = CMTimeConvertScale(gap, timescale: duration.timescale, method: .roundTowardZero)
        guard ticks.isNumeric, ticks.value >= 0 else {
            throw RecorderError.capture("Invalid system audio padding gap")
        }
        let whole = CMTime(value: ticks.value - ticks.value % duration.value, timescale: duration.timescale)
        let remaining = CMTimeSubtract(gap, whole)
        if CMTimeCompare(remaining, .zero) == 0 { return whole }
        if let prefix = silencePrefix(buffer, fitting: remaining) {
            return CMTimeAdd(whole, CMSampleBufferGetDuration(prefix))
        }
        var first = CMSampleTimingInfo()
        guard CMSampleBufferGetSampleTimingInfo(buffer, at: 0, timingInfoOut: &first) == noErr,
              first.duration.isNumeric, CMTimeCompare(first.duration, .zero) > 0,
              CMTimeCompare(remaining, first.duration) < 0 else {
            throw RecorderError.capture("Could not calculate system audio padding")
        }
        return whole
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
            allocator: kCFAllocatorDefault, sampleBuffer: buffer,
            sampleRange: CFRange(location: low, length: count - low), sampleBufferOut: &suffix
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
        let (channelDataSize, channelSizeOverflow) = frameCount.multipliedReportingOverflow(by: channelBytesPerFrame)
        let (interleavedBytesPerFrame, frameSizeOverflow) = channelBytesPerFrame.multipliedReportingOverflow(by: channelCount)
        let (dataSize, dataSizeOverflow) = frameCount.multipliedReportingOverflow(by: interleavedBytesPerFrame)
        guard !channelSizeOverflow, !frameSizeOverflow, !dataSizeOverflow else { return nil }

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
        let (bytesPerPacket, packetSizeOverflow) = outputFormat.mBytesPerFrame
            .multipliedReportingOverflow(by: outputFormat.mFramesPerPacket)
        guard !packetSizeOverflow else { return nil }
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

        guard var timing = sampleTimingEntries(sampleBuffer) else {
            return nil
        }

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

    private func createAdjustedSampleBuffer(_ buffer: CMSampleBuffer, newTime: CMTime)
        -> CMSampleBuffer?
    {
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
            buffer, entryCount: 0, arrayToFill: nil, entriesNeededOut: &count
        ) == noErr, count > 0 else { return nil }
        var timing = [CMSampleTimingInfo](
            repeating: CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: .invalid, decodeTimeStamp: .invalid),
            count: count
        )
        guard CMSampleBufferGetSampleTimingInfoArray(
            buffer, entryCount: count, arrayToFill: &timing, entriesNeededOut: &count
        ) == noErr else { return nil }
        return timing
    }
}
