import AppKit
import Foundation

func fail(_ message: String) -> Never {
    fputs("\(message)\n", stderr)
    exit(1)
}

func testCursorTrackerDeduplicatesMonitorAndPollClicks() {
    let dir = FileManager.default.temporaryDirectory
        .appendingPathComponent("poratake-cursor-dedup-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let videoPath = dir.appendingPathComponent("screen.mov").path

    let tracker = CursorTracker()
    tracker.initializeSession(
        bounds: CGRect(x: 0, y: 0, width: 1000, height: 800),
        videoPath: videoPath,
        windowID: nil,
        now: ProcessInfo.processInfo.systemUptime
    )
    tracker.syncWithVideoStart()
    tracker.handleButtonState(button: "left", isDown: true, at: NSPoint(x: 100, y: 100))
    tracker.handleButtonState(button: "left", isDown: true, at: NSPoint(x: 100, y: 100))
    tracker.handleButtonState(button: "left", isDown: false, at: NSPoint(x: 100, y: 100))
    tracker.handleButtonState(button: "left", isDown: false, at: NSPoint(x: 100, y: 100))
    tracker.handleButtonState(button: "right", isDown: true, at: NSPoint(x: 200, y: 200))
    tracker.handleButtonState(button: "right", isDown: true, at: NSPoint(x: 200, y: 200))
    tracker.handleButtonState(button: "right", isDown: false, at: NSPoint(x: 200, y: 200))
    guard let cursorPath = tracker.stop(),
          let data = try? Data(contentsOf: URL(fileURLWithPath: cursorPath)),
          let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
          let events = json["events"] as? [[String: Any]] else {
        fail("failed to read cursor.json")
    }
    let clicks = events.compactMap { event -> String? in
        guard let type = event["type"] as? String, type == "down" || type == "up",
              let button = event["button"] as? String else { return nil }
        return "\(button):\(type)"
    }
    guard clicks == ["left:down", "left:up", "right:down", "right:up"] else {
        fail("unexpected deduplicated click sequence: \(clicks)")
    }
}

func testPrintableImageViewPaginatesTopToBottom() {
    let image = NSImage(size: NSSize(width: 400, height: 1800))
    let printInfo = NSPrintInfo()
    printInfo.paperSize = NSSize(width: 612, height: 792)
    printInfo.topMargin = 36
    printInfo.bottomMargin = 36
    printInfo.leftMargin = 36
    printInfo.rightMargin = 36

    let view = PrintableImageView()
    view.image = image
    view.configure(with: printInfo)
    guard view.isFlipped else {
        fail("PrintableImageView must be flipped for top-to-bottom multi-page printing")
    }
    let page1 = view.rectForPage(1)
    let page2 = view.rectForPage(2)
    guard page1.origin.y == 0, page1.height == 720, page2.origin.y == 720 else {
        fail("unexpected page rects: page1=\(page1) page2=\(page2)")
    }

    let oriented = NSImage(size: NSSize(width: 4, height: 4))
    oriented.lockFocus()
    NSColor.blue.setFill()
    NSRect(x: 0, y: 0, width: 4, height: 2).fill()
    NSColor.red.setFill()
    NSRect(x: 0, y: 2, width: 4, height: 2).fill()
    oriented.unlockFocus()

    let orientView = PrintableImageView(frame: NSRect(x: 0, y: 0, width: 4, height: 4))
    orientView.image = oriented
    guard let rep = orientView.bitmapImageRepForCachingDisplay(in: orientView.bounds) else {
        fail("failed to create bitmap rep for orientation check")
    }
    orientView.cacheDisplay(in: orientView.bounds, to: rep)
    let midX = max(0, rep.pixelsWide / 2)
    let bottomY = max(0, rep.pixelsHigh - 1)
    guard let topColor = rep.colorAt(x: midX, y: 0)?.usingColorSpace(.deviceRGB),
          let bottomColor = rep.colorAt(x: midX, y: bottomY)?.usingColorSpace(.deviceRGB) else {
        fail("failed to sample rendered print pixels")
    }
    guard topColor.redComponent > 0.8 && topColor.blueComponent < 0.2,
          bottomColor.blueComponent > 0.8 && bottomColor.redComponent < 0.2 else {
        fail("PrintableImageView rendered upside down: top=\(topColor) bottom=\(bottomColor)")
    }
}

func testPrintModuleRejectsConcurrentAcquire() {
    let module = PrintModule()
    guard module.tryBeginPrinting() else {
        fail("first tryBeginPrinting should succeed")
    }
    guard !module.tryBeginPrinting() else {
        fail("second concurrent tryBeginPrinting must be rejected")
    }
    module.handlePreparedPrint(request: Request(id: "bad-1", module: DaemonContract.Print.module, method: DaemonContract.Print.Method.image.rawValue, params: nil))
    guard module.tryBeginPrinting() else {
        fail("handlePreparedPrint invalid-params path must release print lock")
    }
}

func testActiveWindowRecoveryBypassesCooldown() {
    var recovery = InstantReplayRecovery()
    recovery.interrupted(at: 100)
    guard recovery.takeAttempt(), recovery.succeeded(at: 101) else {
        fail("initial recovery should succeed")
    }
    recovery.interrupted(at: 102, bypassCooldown: true)
    guard recovery.takeAttempt(), recovery.succeeded(at: 103) else {
        fail("first active-window interruption should bypass cooldown")
    }
    recovery.interrupted(at: 104, bypassCooldown: true)
    guard !recovery.takeAttempt() else {
        fail("rapid repeated active-window interruption must be bounded by cooldown")
    }
}

@main
enum CursorAndPrintRegressionTest {
    static func main() {
        testCursorTrackerDeduplicatesMonitorAndPollClicks()
        testPrintableImageViewPaginatesTopToBottom()
        testPrintModuleRejectsConcurrentAcquire()
        testActiveWindowRecoveryBypassesCooldown()
        print("cursor-and-print-regression tests passed")
    }
}
