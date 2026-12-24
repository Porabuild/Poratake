#if canImport(PoratakeDaemonTimelineTest)
@testable import PoratakeDaemonTimelineTest
#endif
import Foundation
import CoreGraphics

@main
struct InstantReplayActiveWindowTests {
    static func require(_ condition: @autoclosure () -> Bool, _ message: String) {
        if !condition() {
            fputs("FAIL: \(message)\n", stderr)
            exit(1)
        }
    }

    static func main() {
        let lowH264 = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            requestedCodec: "auto",
            activeCodec: "h264",
            qualityPreset: "low",
            bitrateKbps: nil
        )
        let medH264 = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            requestedCodec: "auto",
            activeCodec: "h264",
            qualityPreset: "medium",
            bitrateKbps: 12_000
        )
        let highH264 = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            requestedCodec: "auto",
            activeCodec: "h264",
            qualityPreset: "high",
            bitrateKbps: nil
        )
        let medHevc = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            requestedCodec: "auto",
            activeCodec: "hevc",
            qualityPreset: "medium",
            bitrateKbps: 12_000
        )
        let medAv1 = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            requestedCodec: "auto",
            activeCodec: "av1",
            qualityPreset: "medium",
            bitrateKbps: 12_000
        )
        let explicit = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            requestedCodec: "auto",
            activeCodec: "hevc",
            qualityPreset: nil,
            bitrateKbps: 12_345
        )
        let explicitCodec = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            requestedCodec: "hevc",
            activeCodec: "hevc",
            qualityPreset: "medium",
            bitrateKbps: 25_000
        )

        require(medH264 == 12_000, "1080p60 medium H.264 must be 12_000 kbps")
        require(lowH264 < medH264 && medH264 < highH264, "qualityPreset should scale bitrate monotonically")
        require(medAv1 < medHevc && medHevc < medH264, "auto codec should scale bitrate identically to contract")
        require(explicit == 12_345, "explicit bitrateKbps override must win when qualityPreset is nil")
        require(explicitCodec == 25_000, "explicit codec must honor bitrateKbps override")
        require(
            RecordingEncoding.effectiveVideoBitrateKbps(
                width: 1920,
                height: 1080,
                fps: 60,
                requestedCodec: "h264",
                activeCodec: "h264",
                qualityPreset: nil,
                bitrateKbps: nil
            ) == medH264,
            "nil qualityPreset must default to medium"
        )

        let candidates = [
            ReplayWindowCandidate(windowID: 1, ownerPID: 100, layer: 0, isOnScreen: true, width: 800, height: 600),
            ReplayWindowCandidate(windowID: 2, ownerPID: 100, layer: 0, isOnScreen: true, width: 1280, height: 720),
            ReplayWindowCandidate(windowID: 3, ownerPID: 100, layer: 1, isOnScreen: true, width: 2000, height: 2000),
            ReplayWindowCandidate(windowID: 4, ownerPID: 200, layer: 0, isOnScreen: true, width: 1000, height: 800),
        ]

        require(
            InstantReplayWindowSelection.selectActiveWindow(
                from: candidates,
                activePID: 100,
                excludedPIDs: [200],
                excludedWindowIDs: []
            )?.windowID == 2,
            "must pick largest on-screen layer-0 window for active PID"
        )
        require(
            InstantReplayWindowSelection.selectActiveWindow(
                from: candidates,
                activePID: 200,
                excludedPIDs: [200],
                excludedWindowIDs: []
            ) == nil,
            "must ignore excluded PIDs"
        )
        require(
            InstantReplayWindowSelection.selectActiveWindow(
                from: candidates,
                activePID: 100,
                excludedPIDs: [],
                excludedWindowIDs: [2]
            )?.windowID == 1,
            "must skip excluded window IDs"
        )

        print("OK: instant-replay-active-window")
    }
}
