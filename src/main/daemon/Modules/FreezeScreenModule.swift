import Cocoa
import Foundation
import QuartzCore

class FreezeScreenModule: Module {
    static func overlayWindowLevel() -> NSWindow.Level {
        NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.popUpMenuWindow)) - 1)
    }

    static func cursorWindowID(in windows: [[String: Any]]) -> CGWindowID? {
        let cursorLevel = Int(CGWindowLevelForKey(.cursorWindow))
        for window in windows {
            guard window[kCGWindowLayer as String] as? Int == cursorLevel,
                  window[kCGWindowOwnerName as String] as? String == "Window Server",
                  window[kCGWindowName as String] as? String == "Cursor",
                  let number = window[kCGWindowNumber as String] as? Int,
                  let windowID = CGWindowID(exactly: number) else { continue }
            return windowID
        }
        return nil
    }

    let name = DaemonContract.FreezeScreen.module
    private var overlayWindows: [NSWindow] = []
    private var eventTap: CFMachPort?
    private var runLoopSource: CFRunLoopSource?
    private var retainedSelf: Unmanaged<FreezeScreenModule>?
    
    func handle(method: String, params: [String: AnyCodable]?, requestId: String) {
        guard let method = DaemonContract.FreezeScreen.Method(rawValue: method) else {
            respondError(id: requestId, code: "METHOD_NOT_FOUND", message: "Unknown method: \(method)")
            return
        }

        switch method {
        case .freeze:
            let watchSpaceKey = (params?["watchSpaceKey"]?.value as? Bool) ?? false
            handleFreeze(watchSpaceKey: watchSpaceKey, requestId: requestId)
        case .release:
            handleRelease(requestId: requestId)
        case .prewarm:
            handlePrewarm(requestId: requestId)
        }
    }
    
    private func handleFreeze(watchSpaceKey: Bool, requestId: String) {
        DispatchQueue.main.async { [weak self] in
            guard let self = self else { return }
            self.createOverlays()
            if watchSpaceKey {
                self.startKeyMonitor()
            }
            self.respond(id: requestId, result: ["frozen": !self.overlayWindows.isEmpty])
        }
    }
    
    private func handleRelease(requestId: String) {
        DispatchQueue.main.async { [weak self] in
            guard let self = self else { return }
            self.stopKeyMonitor()
            self.removeOverlays()
            self.respond(id: requestId, result: ["frozen": false])
            Self.scheduleMemoryRelief()
        }
    }

    static func scheduleMemoryRelief(relieve: @escaping () -> Void = { _ = malloc_zone_pressure_relief(nil, 0) }) {
        DispatchQueue.global(qos: .utility).async(execute: relieve)
    }
    
    static func prewarmDisplay(hasAccess: () -> Bool = CGPreflightScreenCaptureAccess, capture: () -> Bool) -> Bool {
        guard hasAccess() else { return false }
        return capture()
    }

    private func handlePrewarm(requestId: String) {
        let frame = NSScreen.screens.first?.frame ?? .zero
        DispatchQueue.global(qos: .utility).async { [weak self] in
            guard let self = self else { return }
            let warmed = Self.prewarmDisplay {
                guard !frame.isEmpty else { return false }
                return CGWindowListCreateImage(
                    frame,
                    .optionOnScreenOnly,
                    kCGNullWindowID,
                    [.bestResolution]
                ) != nil
            }
            self.respond(id: requestId, result: ["prewarmed": warmed])
        }
    }
    
    private func startKeyMonitor() {
        stopKeyMonitor()
        
        let retained = Unmanaged.passRetained(self)
        
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .listenOnly,
            eventsOfInterest: CGEventMask(1 << CGEventType.keyDown.rawValue),
            callback: { _, _, event, refcon -> Unmanaged<CGEvent>? in
                guard let refcon = refcon else { return Unmanaged.passUnretained(event) }
                let module = Unmanaged<FreezeScreenModule>.fromOpaque(refcon).takeUnretainedValue()
                
                if event.getIntegerValueField(.keyboardEventKeycode) == 49 {
                    DispatchQueue.main.async {
                        module.stopKeyMonitor()
                        module.removeOverlays()
                    }
                }
                
                return Unmanaged.passUnretained(event)
            },
            userInfo: retained.toOpaque()
        ) else {
            retained.release()
            return
        }
        
        retainedSelf = retained
        eventTap = tap
        
        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
        runLoopSource = source
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
    }
    
    private func stopKeyMonitor() {
        if let tap = eventTap {
            CGEvent.tapEnable(tap: tap, enable: false)
            CFMachPortInvalidate(tap)
        }
        if let source = runLoopSource {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), source, .commonModes)
        }
        retainedSelf?.release()
        retainedSelf = nil
        eventTap = nil
        runLoopSource = nil
    }
    
    private func captureFrame(
        screenFrame: CGRect,
        mainScreenHeight: CGFloat,
        cursorWindowID: CGWindowID?
    ) -> (image: CGImage, rect: CGRect)? {
        let captureRect = CGRect(
            x: screenFrame.origin.x,
            y: mainScreenHeight - screenFrame.origin.y - screenFrame.height,
            width: screenFrame.width,
            height: screenFrame.height
        )
        let options: CGWindowListOption = cursorWindowID == nil
            ? .optionOnScreenOnly
            : .optionOnScreenBelowWindow

        guard let cgImage = CGWindowListCreateImage(
            captureRect,
            options,
            cursorWindowID ?? kCGNullWindowID,
            [.bestResolution]
        ) else {
            return nil
        }

        return (cgImage, captureRect)
    }
    
    private func createOverlays() {
        removeOverlays()

        let started = CFAbsoluteTimeGetCurrent()
        let screens = NSScreen.screens
        let mainScreenHeight = screens.first?.frame.height ?? 0
        let screenFrames = screens.map(\.frame)
        let cursorWindowID = (CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]])
            .flatMap { Self.cursorWindowID(in: $0) }

        var capturedFrames = Array<(image: CGImage, rect: CGRect)?>(repeating: nil, count: screenFrames.count)
        if screenFrames.count <= 1 {
            for index in screenFrames.indices {
                capturedFrames[index] = captureFrame(
                    screenFrame: screenFrames[index],
                    mainScreenHeight: mainScreenHeight,
                    cursorWindowID: cursorWindowID
                )
            }
        } else {
            capturedFrames.withUnsafeMutableBufferPointer { buffer in
                DispatchQueue.concurrentPerform(iterations: screenFrames.count) { index in
                    buffer[index] = captureFrame(
                        screenFrame: screenFrames[index],
                        mainScreenHeight: mainScreenHeight,
                        cursorWindowID: cursorWindowID
                    )
                }
            }
        }
        let capturedAt = CFAbsoluteTimeGetCurrent()

        for index in screenFrames.indices {
            guard let frame = capturedFrames[index] else {
                continue
            }
            let screenFrame = screenFrames[index]
            let scale = CGFloat(frame.image.width) / frame.rect.width

            FrozenFrameStore.store(FrozenFrame(
                image: frame.image,
                rect: frame.rect,
                scale: scale
            ))

            let window = NSWindow(
                contentRect: screenFrame,
                styleMask: .borderless,
                backing: .buffered,
                defer: false
            )
            
            window.level = FreezeScreenModule.overlayWindowLevel()
            
            let contentView = NSView(frame: NSRect(origin: .zero, size: screenFrame.size))
            let imageView = NSImageView(frame: contentView.bounds)
            imageView.autoresizingMask = [.width, .height]
            imageView.image = NSImage(cgImage: frame.image, size: screenFrame.size)
            imageView.imageScaling = .scaleAxesIndependently
            
            contentView.addSubview(imageView)
            window.contentView = contentView
            window.isOpaque = true
            window.hasShadow = false
            window.ignoresMouseEvents = true
            window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
            window.animationBehavior = .none

            CATransaction.begin()
            CATransaction.setDisableActions(true)
            window.orderFrontRegardless()
            CATransaction.commit()
            
            overlayWindows.append(window)
        }

        if ProcessInfo.processInfo.environment["PORATAKE_CAPTURE_TIMING"] != nil {
            let total = CFAbsoluteTimeGetCurrent() - started
            let capture = capturedAt - started
            let line = "[freeze-timing] capture=\(capture)s present=\(total - capture)s total=\(total)s displays=\(overlayWindows.count)\n"
            if let data = line.data(using: .utf8) {
                FileHandle.standardError.write(data)
            }
        }
    }
    
    private func removeOverlays() {
        for window in overlayWindows {
            window.alphaValue = 0
        }
        if !overlayWindows.isEmpty { CATransaction.flush() }
        for window in overlayWindows {
            for subview in window.contentView?.subviews ?? [] {
                (subview as? NSImageView)?.image = nil
            }
            window.orderOut(nil)
        }
        overlayWindows.removeAll()
        FrozenFrameStore.clear()
    }

    #if RECORDING_OUTLINE_TEST
    func testInstallOverlay(_ window: NSWindow) { overlayWindows = [window] }
    func testRemoveOverlays() { removeOverlays() }
    #endif
}
