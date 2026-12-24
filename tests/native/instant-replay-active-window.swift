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
            qualityPreset: "low",
            codec: "h264",
            bitrateKbps: nil
        )
        let medH264 = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            qualityPreset: "medium",
            codec: "h264",
            bitrateKbps: nil
        )
        let highH264 = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            qualityPreset: "high",
            codec: "h264",
            bitrateKbps: nil
        )
        let medHevc = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            qualityPreset: "medium",
            codec: "hevc",
            bitrateKbps: nil
        )
        let medAv1 = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            qualityPreset: "medium",
            codec: "av1",
            bitrateKbps: nil
        )
        let explicit = RecordingEncoding.effectiveVideoBitrateKbps(
            width: 1920,
            height: 1080,
            fps: 60,
            qualityPreset: "custom",
            codec: "h264",
            bitrateKbps: 12_345
        )

        require(lowH264 < medH264 && medH264 < highH264, "qualityPreset should scale bitrate monotonically")
        require(medAv1 < medHevc && medHevc < medH264, "codec should scale bitrate identically to contract")
        require(explicit == 12_345, "explicit bitrateKbps override must win")
        require(
            RecordingEncoding.effectiveVideoBitrateKbps(
                width: 1920,
                height: 1080,
                fps: 60,
                qualityPreset: nil,
                codec: "h264",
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
