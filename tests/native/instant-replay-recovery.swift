#if canImport(PoratakeDaemonTimelineTest)
@testable import PoratakeDaemonTimelineTest
#endif
import AVFoundation
import AppKit
import CoreVideo
import Foundation
import ScreenCaptureKit

@main
struct InstantReplayRecoveryTests {
    private enum Signal: Equatable {
        case state(Bool)
        case error(fatal: Bool)
    }

    @MainActor
    private final class Session {
        let recorder = InstantReplayRecorder()
        var signals: [Signal] = []
        var captures: [InstantReplayConfig] = []
        var captureErrors: [Error] = []

        init() {
            recorder.onStateChanged = { [unowned self] in signals.append(.state($0.active)) }
            recorder.onError = { [unowned self] _, _, fatal in signals.append(.error(fatal: fatal)) }
            recorder.testCapture = { [unowned self] config in
                captures.append(config)
                guard captureErrors.isEmpty else { throw captureErrors.removeFirst() }
            }
        }

        func start() async throws {
            _ = try await recorder.start(InstantReplayConfig(bufferDurationSeconds: 45, hudMode: .off))
            signals.removeAll()
            captures.removeAll()
        }

        func interrupt() async {
            recorder.testFail(streamError(.noCaptureSource), source: .stream)
            await recorder.testSettleRecovery()
        }

        func postDisplayChange() async {
            NotificationCenter.default.post(name: NSApplication.didChangeScreenParametersNotification, object: NSApp)
            await recorder.testSettleRecovery()
        }

        func postWake() async {
            NSWorkspace.shared.notificationCenter.post(name: NSWorkspace.didWakeNotification, object: nil)
            await recorder.testSettleRecovery()
        }
    }

    @MainActor
    static func main() async throws {
        _ = NSApplication.shared
        NSApp.setActivationPolicy(.accessory)
        verifyDispositions()
        verifyRecoveryBudget()
        try await verifyInterruptionRestartsOnce()
        try await verifyFailedRestartWaitsForSystemEvents()
        try await verifyExplicitRequestsCancelRecovery()
        try await verifyFatalFailuresStopOnce()
        try await verifyFailureDuringStartup()
        try await verifyStopCancelsLiveWriter()
        try await verifyWriterFailureIsReportedOnce()
        verifyHudKeepsOneExcludedWindow()
        verifyIntegerEncoding()
        verifyNullMicrophoneClearsDevice()
        print("Instant replay recovery, failure routing and HUD exclusion passed")
    }

    private static func streamError(_ code: SCStreamError.Code) -> Error {
        NSError(domain: SCStreamErrorDomain, code: code.rawValue)
    }

    private static func verifyDispositions() {
        for code in [SCStreamError.Code.userDeclined, .userStopped, .missingEntitlements] {
            precondition(InstantReplayFailureDisposition(error: streamError(code), source: .stream) == .fatal)
        }
        for code in [SCStreamError.Code.noCaptureSource, .internalError, .failedApplicationConnectionInterrupted] {
            precondition(InstantReplayFailureDisposition(error: streamError(code), source: .stream) == .interrupted)
        }
        let systemStopped = NSError(domain: SCStreamErrorDomain, code: -3821)
        precondition(InstantReplayFailureDisposition(error: systemStopped, source: .stream) == .interrupted)
        precondition(InstantReplayFailureDisposition(error: systemStopped, source: .pipeline) == .fatal)
        precondition(InstantReplayFailureDisposition(error: RecorderError.configuration("No display"), source: .stream) == .interrupted)
    }

    private static func verifyRecoveryBudget() {
        var recovery = InstantReplayRecovery()
        precondition(!recovery.isPending && !recovery.systemChanged() && !recovery.takeAttempt())

        recovery.interrupted(at: 100)
        precondition(recovery.takeAttempt() && !recovery.takeAttempt() && recovery.isPending)
        precondition(recovery.systemChanged() && !recovery.systemChanged())
        precondition(recovery.takeAttempt() && !recovery.takeAttempt())

        precondition(recovery.systemChanged() && recovery.takeAttempt())
        precondition(!recovery.systemChanged() && recovery.takeAttempt() && !recovery.takeAttempt())

        precondition(recovery.systemChanged() && recovery.takeAttempt() && recovery.succeeded(at: 200))
        precondition(!recovery.isPending)
        recovery.interrupted(at: 201)
        precondition(!recovery.takeAttempt() && recovery.isPending)

        precondition(recovery.systemChanged() && recovery.takeAttempt() && recovery.succeeded(at: 300))
        recovery.interrupted(at: 300 + InstantReplayRecovery.stableUptime)
        precondition(recovery.takeAttempt())
        recovery.cancel()
        precondition(!recovery.succeeded(at: 400) && !recovery.takeAttempt() && !recovery.systemChanged())
    }

    @MainActor
    private static func verifyInterruptionRestartsOnce() async throws {
        let session = Session()
        try await session.start()
        await session.interrupt()
        precondition(session.signals == [.error(fatal: false), .state(false), .state(true)])
        precondition(session.captures.map(\.bufferDurationSeconds) == [45])
        precondition(session.recorder.getStatus().active && !session.recorder.testIsRecoveryPending)

        session.signals.removeAll()
        await session.interrupt()
        precondition(session.signals == [.error(fatal: false), .state(false)])
        precondition(session.captures.count == 1 && session.recorder.testIsRecoveryPending)

        await session.postWake()
        precondition(session.captures.count == 2 && session.recorder.getStatus().active)
        _ = await session.recorder.stop()
        precondition(!session.recorder.getStatus().active)
    }

    @MainActor
    private static func verifyFailedRestartWaitsForSystemEvents() async throws {
        let session = Session()
        try await session.start()
        session.captureErrors = [
            RecorderError.configuration("The selected display is no longer available"),
            streamError(.noCaptureSource),
        ]
        await session.interrupt()
        precondition(session.signals == [.error(fatal: false), .state(false)] && session.captures.count == 1)
        await session.postDisplayChange()
        precondition(session.captures.count == 2 && session.recorder.testIsRecoveryPending)
        await session.postDisplayChange()
        precondition(session.captures.count == 3 && session.signals.last == .state(true))
        await session.postDisplayChange()
        precondition(session.captures.count == 3)
        _ = await session.recorder.stop()

        let declined = Session()
        try await declined.start()
        declined.captureErrors = [streamError(.userDeclined)]
        await declined.interrupt()
        precondition(declined.signals == [.error(fatal: false), .state(false), .error(fatal: true)])
        await declined.postWake()
        precondition(declined.captures.count == 1 && !declined.recorder.testIsRecoveryPending)
    }

    @MainActor
    private static func verifyExplicitRequestsCancelRecovery() async throws {
        let stopped = Session()
        try await stopped.start()
        stopped.recorder.testFail(streamError(.noCaptureSource), source: .stream)
        _ = await stopped.recorder.stop()
        await stopped.postWake()
        precondition(stopped.captures.isEmpty && !stopped.recorder.getStatus().active)

        let restarted = Session()
        try await restarted.start()
        restarted.recorder.testFail(streamError(.noCaptureSource), source: .stream)
        let status = try await restarted.recorder.start(InstantReplayConfig(bufferDurationSeconds: 90, hudMode: .off))
        precondition(status.active && restarted.captures.map(\.bufferDurationSeconds) == [90])
        await restarted.postWake()
        precondition(restarted.captures.count == 1)
        _ = await restarted.recorder.stop()
    }

    @MainActor
    private static func verifyFatalFailuresStopOnce() async throws {
        let session = Session()
        try await session.start()
        session.recorder.testFail(RecorderError.capture("audio"), source: .pipeline)
        session.recorder.testFail(RecorderError.capture("video"), source: .pipeline)
        await session.recorder.testSettleRecovery()
        await session.postWake()
        precondition(session.signals == [.error(fatal: true), .state(false)])
        try await session.start()
        precondition(session.recorder.getStatus().active)
        session.recorder.testFail(streamError(.userStopped), source: .stream)
        await session.recorder.testSettleRecovery()
        precondition(session.signals == [.error(fatal: true), .state(false)] && session.captures.isEmpty)
    }

    @MainActor
    private static func verifyFailureDuringStartup() async throws {
        let session = Session()
        session.recorder.testCapture = { [unowned session] _ in
            session.recorder.testFail(RecorderError.capture("early"), source: .pipeline)
        }
        do {
            try await session.start()
            preconditionFailure("A failure during startup was lost")
        } catch {
            precondition(error.localizedDescription == "early")
        }
        precondition(session.signals.isEmpty && !session.recorder.getStatus().active)
    }

    @MainActor
    private static func installWriter(on recorder: InstantReplayRecorder, failed: Bool, withAudio: Bool) -> AVAssetWriter {
        let writer = AVAssetWriter(contentType: .mpeg4Movie)
        writer.outputFileTypeProfile = .mpeg4AppleHLS
        if !failed {
            writer.preferredOutputSegmentInterval = CMTime(seconds: 2, preferredTimescale: 600)
            writer.initialSegmentStartTime = .zero
            writer.delegate = recorder
        }
        let video = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: 64,
            AVVideoHeightKey: 64,
        ])
        let audio = withAudio ? AVAssetWriterInput(mediaType: .audio, outputSettings: [
            AVFormatIDKey: kAudioFormatMPEG4AAC,
            AVSampleRateKey: 48_000,
            AVNumberOfChannelsKey: 2,
        ]) : nil
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: video, sourcePixelBufferAttributes: nil)
        writer.add(video)
        if let audio { writer.add(audio) }
        precondition(writer.startWriting() != failed)
        precondition(writer.status == (failed ? .failed : .writing))
        if !failed { writer.startSession(atSourceTime: .zero) }
        recorder.testInstallWriter(writer, videoInput: video, adaptor: adaptor, audioInput: audio)
        return writer
    }

    private static func makeFrame() -> CVPixelBuffer {
        var frame: CVPixelBuffer?
        precondition(CVPixelBufferCreate(nil, 64, 64, kCVPixelFormatType_32BGRA, nil, &frame) == kCVReturnSuccess)
        return frame!
    }

    @MainActor
    private static func verifyStopCancelsLiveWriter() async throws {
        let session = Session()
        try await session.start()
        let writer = installWriter(on: session.recorder, failed: false, withAudio: true)
        session.recorder.testAppendFrame(makeFrame(), at: .zero)
        _ = await session.recorder.stop()
        precondition(writer.status == .cancelled && session.signals == [.state(false)])
    }

    @MainActor
    private static func verifyWriterFailureIsReportedOnce() async throws {
        for withAudio in [false, true] {
            let session = Session()
            try await session.start()
            _ = installWriter(on: session.recorder, failed: true, withAudio: withAudio)

            let stopped = AsyncStream<Void>.makeStream()
            session.recorder.onStateChanged = { [unowned session] status in
                session.signals.append(.state(status.active))
                stopped.continuation.yield(())
            }
            if withAudio {
                session.recorder.testFailAudio(RecorderError.capture("audio"))
            }
            for step in 1...3 {
                session.recorder.testAppendFrame(makeFrame(), at: CMTime(value: Int64(step), timescale: 1))
            }
            for await _ in stopped.stream { break }
            await session.recorder.testSettleRecovery()
            precondition(session.signals == [.error(fatal: true), .state(false)], "\(session.signals)")
        }
    }

    @MainActor
    private static func verifyHudKeepsOneExcludedWindow() {
        let registry = RecordingCaptureWindowRegistry.shared
        for mode in [ReplayHudMode.off, .soundOnly, .toastOnly, .pillAndToast] {
            let hud = ReplayHudPanel()
            guard let windowID = hud.prepare() else { preconditionFailure("HUD has no window ID") }
            precondition(!hud.isPanelVisible && !registry.currentWindowIDs().contains(windowID))
            let windows = CGWindowListCopyWindowInfo(.optionAll, kCGNullWindowID) as? [[String: Any]] ?? []
            precondition(windows.contains { $0[kCGWindowNumber as String] as? CGWindowID == windowID })

            hud.update(visible: true, mode: mode)
            precondition(hud.isPanelVisible == (mode == .pillAndToast) && hud.prepare() == windowID)
            hud.triggerSavedFlash()
            let showsToast = mode == .toastOnly || mode == .pillAndToast
            precondition(hud.isPanelVisible == showsToast && hud.prepare() == windowID)
            precondition(registry.currentWindowIDs().contains(windowID) == showsToast)

            hud.update(mode: .off)
            precondition(!hud.isPanelVisible && !registry.currentWindowIDs().contains(windowID))
            hud.update(mode: .pillAndToast)
            precondition(hud.isPanelVisible && hud.prepare() == windowID)
            precondition(registry.currentWindowIDs().contains(windowID))
            hud.hide()
            precondition(!hud.isPanelVisible && hud.prepare() == windowID)
            precondition(!registry.currentWindowIDs().contains(windowID))
        }
    }

    private static func verifyIntegerEncoding() {
        func json(_ value: Any) -> String {
            String(decoding: try! JSONEncoder().encode(AnyCodable(value)), as: UTF8.self)
        }
        precondition(json(getpid()) == "\(getpid())")
        precondition(json(UInt32.max) == "4294967295")
        precondition(json(Int64.min) == "-9223372036854775808")
        precondition(json(UInt64.max) == "18446744073709551615")
        precondition(json(true) == "true" && json(7) == "7" && json(1.5) == "1.5")
        precondition(json(Optional<String>.none as Any) == "null")
    }

    @MainActor
    private static func verifyNullMicrophoneClearsDevice() {
        let request = parseRequest("""
            {"id":"1","module":"instant-replay","method":"configure","params":{"micDeviceId":null,"micDeviceName":null}}
            """)
        guard case let .success(update) = InstantReplayModule.parseConfigureUpdate(from: request?.params ?? [:]) else {
            preconditionFailure("Null microphone fields were rejected")
        }
        precondition(update.clearMicDeviceId && update.clearMicDeviceName)

        let recorder = InstantReplayRecorder()
        _ = try! recorder.configure(InstantReplayConfigureUpdate(micDeviceId: "usb", micDeviceName: "USB"))
        precondition(recorder.testMicrophone == ["usb", "USB"])
        _ = try! recorder.configure(update)
        precondition(recorder.testMicrophone == [nil, nil])
    }
}
