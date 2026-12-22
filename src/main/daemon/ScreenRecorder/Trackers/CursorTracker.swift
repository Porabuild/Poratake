import AppKit
import Foundation

class CursorTracker: SyncableTracker {
    private var fileHandle: FileHandle?
    private var cursorFilePath: String?
    private var eventCount: Int = 0
    private var startTime: Date?
    private var lastPosition: NSPoint?
    private var lastNormalizedX: Double = -1
    private var lastNormalizedY: Double = -1
    private var isPaused: Bool = false
    private var pauseStartTime: Date?
    private var totalPausedTime: TimeInterval = 0

    private var bounds: CGRect = .zero
    private var trackedWindowID: CGWindowID?
    private var recordingWidth: Int = 0
    private var recordingHeight: Int = 0
    private let windowAreaLock = NSLock()
    private var cachedWindowArea: CGRect?
    private var cachedWindowAreaTime: TimeInterval = 0
    private var cachedWindowAreaPosition: NSPoint?
    private let windowAreaCacheInterval: TimeInterval = 0.2

    private var pollingTimer: DispatchSourceTimer?
    private let pollingQueue = DispatchQueue(label: "com.porabuild.poratake.cursor-tracker.polling")
    private var pollTicksSinceFlush: Int = 0
    private let flushPollTickInterval: Int = 16

    private var leftMouseDownMonitor: Any?
    private var leftMouseUpMonitor: Any?
    private var rightMouseDownMonitor: Any?
    private var rightMouseUpMonitor: Any?

    private var lastLeftButtonDown: Bool = false
    private var lastRightButtonDown: Bool = false

    private let movementThreshold: Double = 0.001
    private let pollingIntervalMs: Int = 16
    private let flushBatchLimit: Int = 64
    private let flushIntervalSeconds: TimeInterval = 0.25

    private var isSynced: Bool = false
    private var syncTime: Date?
    private var pendingEvents: [(x: Double, y: Double, type: String, button: String?, cursor: String?, wallTime: Date)] = []
    private var writeBuffer = Data()
    private var bufferedEventCount: Int = 0
    private var lastFlushTime: TimeInterval = 0
    private let syncQueue = DispatchQueue(label: "com.porabuild.poratake.cursor-tracker.sync")
    
    private let cursorTypeDetector = CursorTypeDetector()
    private var lastWrittenCursorType: CursorType? = nil

    func start(bounds: CGRect, videoPath: String, windowID: CGWindowID? = nil) {
        initializeSession(bounds: bounds, videoPath: videoPath, windowID: windowID, now: ProcessInfo.processInfo.systemUptime)

        setupClickMonitors()
        startPollingTimer()

        let currentPos = NSEvent.mouseLocation
        recordMove(at: currentPos, force: true)
    }

    private func initializeSession(bounds: CGRect, videoPath: String, windowID: CGWindowID?, now: TimeInterval) {
        self.bounds = bounds
        self.trackedWindowID = windowID
        self.recordingWidth = Int(bounds.width)
        self.recordingHeight = Int(bounds.height)
        self.startTime = Date()
        self.lastPosition = nil
        self.lastNormalizedX = -1
        self.lastNormalizedY = -1
        self.isPaused = false
        self.pauseStartTime = nil
        self.totalPausedTime = 0
        self.lastLeftButtonDown = false
        self.lastRightButtonDown = false
        self.lastWrittenCursorType = nil

        windowAreaLock.lock()
        cachedWindowArea = windowID != nil ? bounds : nil
        cachedWindowAreaTime = now
        cachedWindowAreaPosition = nil
        windowAreaLock.unlock()

        let videoDir = (videoPath as NSString).deletingLastPathComponent
        let path = (videoDir as NSString).appendingPathComponent("cursor.json")
        FileManager.default.createFile(atPath: path, contents: nil)
        let handle = FileHandle(forWritingAtPath: path)

        let header = """
            {
              "recordingArea": {
                "width": \(recordingWidth),
                "height": \(recordingHeight)
              },
              "events": [

            """
        handle?.write(header.data(using: .utf8)!)

        syncQueue.sync {
            cursorFilePath = path
            fileHandle = handle
            eventCount = 0
            isSynced = false
            syncTime = nil
            pendingEvents = []
            writeBuffer.removeAll(keepingCapacity: true)
            writeBuffer.reserveCapacity(8192)
            bufferedEventCount = 0
            lastFlushTime = now
        }
    }

    func syncWithVideoStart() {
        syncQueue.sync {
            guard !isSynced else { return }

            syncTime = Date()
            isSynced = true

            for event in pendingEvents {
                let timestamp = event.wallTime.timeIntervalSince(syncTime!)
                let adjustedTimestamp = max(0, timestamp)
                writeEvent(
                    timestamp: adjustedTimestamp, x: event.x, y: event.y, type: event.type, button: event.button, cursor: event.cursor)
            }
            pendingEvents.removeAll()
        }
    }

    func pause() {
        guard !isPaused else { return }
        isPaused = true
        pauseStartTime = Date()
        syncQueue.sync {
            flushBufferLocked()
        }
    }

    func resume() {
        guard isPaused, let pauseStart = pauseStartTime else { return }
        totalPausedTime += Date().timeIntervalSince(pauseStart)
        pauseStartTime = nil
        isPaused = false

        let currentPos = NSEvent.mouseLocation
        recordMove(at: currentPos, force: true)
    }

    func stop() -> String? {
        stopPollingTimer()
        removeClickMonitors()

        struct FinalizedCursorFile {
            let handle: FileHandle
            let path: String
            let start: Date
            let totalEvents: Int
        }

        let finalized = syncQueue.sync { () -> FinalizedCursorFile? in
            flushBufferLocked()
            let effectiveStart = syncTime ?? startTime
            guard let handle = fileHandle,
                  let path = cursorFilePath,
                  let start = effectiveStart
            else {
                writeBuffer = Data()
                bufferedEventCount = 0
                pendingEvents.removeAll()
                return nil
            }
            let totalEvents = eventCount
            fileHandle = nil
            cursorFilePath = nil
            writeBuffer = Data()
            bufferedEventCount = 0
            pendingEvents.removeAll()
            return FinalizedCursorFile(handle: handle, path: path, start: start, totalEvents: totalEvents)
        }

        windowAreaLock.lock()
        cachedWindowArea = nil
        cachedWindowAreaTime = 0
        cachedWindowAreaPosition = nil
        windowAreaLock.unlock()

        guard let finalized else {
            return nil
        }

        let handle = finalized.handle
        let path = finalized.path
        let start = finalized.start
        let totalEvents = finalized.totalEvents

        var duration = Date().timeIntervalSince(start) - totalPausedTime
        if isPaused, let pauseStart = pauseStartTime {
            duration -= Date().timeIntervalSince(pauseStart)
        }

        let sampleRate = totalEvents > 0 && duration > 0 ? Int(Double(totalEvents) / duration) : 0

        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let startTimeStr = formatter.string(from: start)

        if totalEvents > 0 {
            let currentPos = handle.offsetInFile
            if currentPos >= 2 {
                handle.seek(toFileOffset: currentPos - 2)
                handle.write("\n".data(using: .utf8)!)
            }
        }

        let footer = """
              ],
              "meta": {
                "startTime": "\(startTimeStr)",
                "duration": \(String(format: "%.3f", duration)),
                "sampleRate": \(sampleRate)
              }
            }
            """
        handle.write(footer.data(using: .utf8)!)
        handle.closeFile()

        return path
    }

    private func startPollingTimer() {
        pollTicksSinceFlush = 0
        let timer = DispatchSource.makeTimerSource(queue: pollingQueue)
        timer.schedule(
            deadline: .now(),
            repeating: .milliseconds(pollingIntervalMs)
        )
        timer.setEventHandler { [weak self] in
            self?.pollCursorPosition()
        }
        timer.resume()
        pollingTimer = timer
    }

    private func stopPollingTimer() {
        pollingTimer?.cancel()
        pollingTimer = nil
    }

    private func pollCursorPosition() {
        guard !isPaused else { return }

        pollTicksSinceFlush += 1
        if pollTicksSinceFlush >= flushPollTickInterval {
            pollTicksSinceFlush = 0
            syncQueue.async { [weak self] in
                self?.flushBufferIfIntervalElapsedLocked()
            }
        }

        DispatchQueue.main.async { [weak self] in
            guard let self = self, !self.isPaused else { return }

            let currentPos = NSEvent.mouseLocation
            let pressedButtons = NSEvent.pressedMouseButtons
            let leftButtonDown = (pressedButtons & (1 << 0)) != 0
            let rightButtonDown = (pressedButtons & (1 << 1)) != 0

            if leftButtonDown != self.lastLeftButtonDown {
                self.lastLeftButtonDown = leftButtonDown
                if leftButtonDown {
                    self.recordClick(at: currentPos, type: "down", button: "left")
                } else {
                    self.recordClick(at: currentPos, type: "up", button: "left")
                }
            }

            if rightButtonDown != self.lastRightButtonDown {
                self.lastRightButtonDown = rightButtonDown
                if rightButtonDown {
                    self.recordClick(at: currentPos, type: "down", button: "right")
                } else {
                    self.recordClick(at: currentPos, type: "up", button: "right")
                }
            }

            self.recordMove(at: currentPos, force: false)
        }
    }

    private func setupClickMonitors() {
        leftMouseDownMonitor = NSEvent.addGlobalMonitorForEvents(matching: .leftMouseDown) { [weak self] _ in
            self?.recordClick(at: NSEvent.mouseLocation, type: "down", button: "left")
        }
        leftMouseUpMonitor = NSEvent.addGlobalMonitorForEvents(matching: .leftMouseUp) { [weak self] _ in
            self?.recordClick(at: NSEvent.mouseLocation, type: "up", button: "left")
        }

        rightMouseDownMonitor = NSEvent.addGlobalMonitorForEvents(matching: .rightMouseDown) { [weak self] _ in
            self?.recordClick(at: NSEvent.mouseLocation, type: "down", button: "right")
        }
        rightMouseUpMonitor = NSEvent.addGlobalMonitorForEvents(matching: .rightMouseUp) { [weak self] _ in
            self?.recordClick(at: NSEvent.mouseLocation, type: "up", button: "right")
        }
    }

    private func removeClickMonitors() {
        if let monitor = leftMouseDownMonitor {
            NSEvent.removeMonitor(monitor)
            leftMouseDownMonitor = nil
        }
        if let monitor = leftMouseUpMonitor {
            NSEvent.removeMonitor(monitor)
            leftMouseUpMonitor = nil
        }
        if let monitor = rightMouseDownMonitor {
            NSEvent.removeMonitor(monitor)
            rightMouseDownMonitor = nil
        }
        if let monitor = rightMouseUpMonitor {
            NSEvent.removeMonitor(monitor)
            rightMouseUpMonitor = nil
        }
    }

    private func getCurrentTimestamp() -> Double {
        guard let start = syncTime ?? startTime else { return 0 }

        if isPaused, let pauseStart = pauseStartTime {
            return pauseStart.timeIntervalSince(start) - totalPausedTime
        }
        return Date().timeIntervalSince(start) - totalPausedTime
    }

    private func normalizePosition(_ screenPos: NSPoint, isClick: Bool) -> (x: Double, y: Double) {
        let mainScreenHeight = NSScreen.screens.first?.frame.height ?? bounds.height
        let topLeftY = mainScreenHeight - screenPos.y
        let area = trackedArea(
            at: screenPos,
            mayBeMoving: isClick || NSEvent.pressedMouseButtons != 0,
            now: ProcessInfo.processInfo.systemUptime,
            lookup: lookupWindowBounds
        )

        let relX = max(0, min(1, (screenPos.x - area.origin.x) / area.width))
        let relY = max(0, min(1, (topLeftY - area.origin.y) / area.height))

        guard trackedWindowID != nil else {
            return (relX, relY)
        }

        // The video keeps the size the window started with, so a resized window
        // lands inside the same letterbox its frames are scaled into.
        let fit = fitRect(source: area.size, target: bounds.size)
        guard fit.width > 0, fit.height > 0 else {
            return (relX, relY)
        }

        return (
            (fit.origin.x + relX * fit.width) / bounds.width,
            (fit.origin.y + relY * fit.height) / bounds.height
        )
    }

    private func trackedArea(
        at position: NSPoint,
        mayBeMoving: Bool,
        now: TimeInterval,
        lookup: (CGWindowID) -> CGRect?
    ) -> CGRect {
        guard let windowID = trackedWindowID else {
            return bounds
        }

        windowAreaLock.lock()
        if let cached = cachedWindowArea, !mayBeMoving, position == cachedWindowAreaPosition,
           now - cachedWindowAreaTime < windowAreaCacheInterval {
            windowAreaLock.unlock()
            return cached
        }
        windowAreaLock.unlock()

        let resolved = lookup(windowID) ?? bounds

        windowAreaLock.lock()
        cachedWindowArea = resolved
        cachedWindowAreaTime = now
        cachedWindowAreaPosition = position
        windowAreaLock.unlock()

        return resolved
    }

    private func lookupWindowBounds(windowID: CGWindowID) -> CGRect? {
        guard let windows = CGWindowListCopyWindowInfo(.optionIncludingWindow, windowID)
            as? [[String: Any]],
            let boundsDict = windows.first?[kCGWindowBounds as String] as? [String: Any],
            let rect = CGRect(dictionaryRepresentation: boundsDict as CFDictionary),
            rect.width > 0, rect.height > 0
        else {
            return nil
        }

        return rect
    }

    private func recordMove(at screenPos: NSPoint, force: Bool = false) {
        guard !isPaused else { return }

        if !force, trackedWindowID == nil, let lastPos = lastPosition, lastPos == screenPos {
            return
        }

        let (x, y) = normalizePosition(screenPos, isClick: false)

        if !force {
            if abs(x - lastNormalizedX) < movementThreshold
                && abs(y - lastNormalizedY) < movementThreshold
            {
                return
            }
        }

        lastPosition = screenPos
        lastNormalizedX = x
        lastNormalizedY = y
        
        let cursorChanged = cursorTypeDetector.checkForChange()
        let shouldIncludeCursor = cursorChanged || lastWrittenCursorType == nil
        let cursorType: String? = shouldIncludeCursor ? cursorTypeDetector.currentType.rawValue : nil

        syncQueue.sync {
            if isSynced {
                writeEvent(timestamp: getCurrentTimestamp(), x: x, y: y, type: "move", button: nil, cursor: cursorType)
            } else {
                pendingEvents.append((x: x, y: y, type: "move", button: nil, cursor: cursorType, wallTime: Date()))
            }
        }
    }

    private func recordClick(at screenPos: NSPoint, type: String, button: String) {
        guard !isPaused else { return }

        let (x, y) = normalizePosition(screenPos, isClick: true)
        lastPosition = screenPos
        lastNormalizedX = x
        lastNormalizedY = y
        
        let cursorChanged = cursorTypeDetector.checkForChange()
        let cursorType: String? = cursorChanged ? cursorTypeDetector.currentType.rawValue : nil

        syncQueue.sync {
            if isSynced {
                writeEvent(timestamp: getCurrentTimestamp(), x: x, y: y, type: type, button: button, cursor: cursorType)
            } else {
                pendingEvents.append((x: x, y: y, type: type, button: button, cursor: cursorType, wallTime: Date()))
            }
        }
    }

    private func writeEvent(
        timestamp: Double,
        x: Double,
        y: Double,
        type: String,
        button: String?,
        cursor: String?,
        now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) {
        guard fileHandle != nil else { return }

        var fields = "\"timestamp\":\(String(format: "%.3f", timestamp)),\"x\":\(String(format: "%.4f", x)),\"y\":\(String(format: "%.4f", y)),\"type\":\"\(type)\""
        
        if let btn = button {
            fields += ",\"button\":\"\(btn)\""
        }
        
        if let cur = cursor {
            fields += ",\"cursor\":\"\(cur)\""
            lastWrittenCursorType = CursorType(rawValue: cur)
        }
        
        let eventJson = "    {\(fields)},\n"
        writeBuffer.append(contentsOf: eventJson.utf8)
        eventCount += 1
        bufferedEventCount += 1

        if bufferedEventCount >= flushBatchLimit || now - lastFlushTime >= flushIntervalSeconds {
            flushBufferLocked(now: now)
        }
    }

    private func flushBufferIfIntervalElapsedLocked() {
        guard !writeBuffer.isEmpty else { return }
        let now = ProcessInfo.processInfo.systemUptime
        guard now - lastFlushTime >= flushIntervalSeconds else { return }
        flushBufferLocked(now: now)
    }

    private func flushBufferLocked(now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        guard !writeBuffer.isEmpty, let handle = fileHandle else { return }
        handle.write(writeBuffer)
        writeBuffer.removeAll(keepingCapacity: true)
        bufferedEventCount = 0
        lastFlushTime = now
    }

#if RECORDING_TIMELINE_TEST
    func testStartBuffered(
        bounds: CGRect,
        videoPath: String,
        windowID: CGWindowID? = nil,
        now: TimeInterval
    ) {
        initializeSession(bounds: bounds, videoPath: videoPath, windowID: windowID, now: now)
    }

    func testRecordEvent(
        timestamp: Double,
        x: Double,
        y: Double,
        type: String,
        button: String? = nil,
        cursor: String? = nil,
        now: TimeInterval
    ) {
        syncQueue.sync {
            writeEvent(
                timestamp: timestamp,
                x: x,
                y: y,
                type: type,
                button: button,
                cursor: cursor,
                now: now
            )
        }
    }

    var testBufferedEventCount: Int {
        syncQueue.sync { bufferedEventCount }
    }

    func testTrackedArea(
        at position: NSPoint,
        mayBeMoving: Bool = false,
        now: TimeInterval,
        lookup: (CGWindowID) -> CGRect?
    ) -> CGRect {
        trackedArea(at: position, mayBeMoving: mayBeMoving, now: now, lookup: lookup)
    }
#endif
}
