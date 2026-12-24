import Foundation

func fail(_ message: String) -> Never {
    fputs("\(message)\n", stderr)
    exit(1)
}

func testConcurrentStdoutFraming() {
    let pipe = Pipe()
    let savedStdout = dup(STDOUT_FILENO)
    guard savedStdout >= 0 else {
        fail("dup(STDOUT_FILENO) failed")
    }
    fflush(stdout)
    guard dup2(pipe.fileHandleForWriting.fileDescriptor, STDOUT_FILENO) >= 0 else {
        fail("dup2 to pipe failed")
    }

    let workers = 8
    let messagesPerWorker = 50
    let group = DispatchGroup()
    let queue = DispatchQueue(label: "protocol-test-concurrent", attributes: .concurrent)
    var collected = Data()
    let readerDone = DispatchGroup()
    readerDone.enter()
    DispatchQueue.global(qos: .userInitiated).async {
        collected = pipe.fileHandleForReading.readDataToEndOfFile()
        readerDone.leave()
    }

    for worker in 0..<workers {
        group.enter()
        queue.async {
            for index in 0..<messagesPerWorker {
                if index % 2 == 0 {
                    sendResponse(.success(id: "w\(worker)-\(index)", result: ["payload": String(repeating: "x", count: 1024)]))
                } else {
                    sendEvent(Event(event: "test:tick", data: ["worker": worker, "index": index, "pad": String(repeating: "y", count: 1024)]))
                }
            }
            group.leave()
        }
    }

    group.wait()
    fflush(stdout)
    dup2(savedStdout, STDOUT_FILENO)
    close(savedStdout)
    pipe.fileHandleForWriting.closeFile()
    readerDone.wait()

    guard let output = String(data: collected, encoding: .utf8) else {
        fail("stdout pipe output was not valid UTF-8")
    }
    let lines = output.split(separator: "\n", omittingEmptySubsequences: true)
    let expected = workers * messagesPerWorker
    guard lines.count == expected else {
        fail("expected \(expected) JSON lines, got \(lines.count)")
    }
    for (idx, line) in lines.enumerated() {
        guard let lineData = line.data(using: .utf8),
              (try? JSONSerialization.jsonObject(with: lineData)) is [String: Any] else {
            fail("line \(idx) was corrupted JSON: \(line)")
        }
    }
}

func testKeyboardTrackerEscapingAndConcurrentStop() {
    let dir = FileManager.default.temporaryDirectory
        .appendingPathComponent("poratake-kb-test-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let videoPath = dir.appendingPathComponent("screen.mov").path

    let tracker = KeyboardTracker()
    tracker.start(videoPath: videoPath)
    let backslashKey = tracker.keyCodeToKeyName(42)
    guard backslashKey == "\\" else {
        fail("expected keycode 42 to map to backslash, got \(backslashKey)")
    }
    tracker.recordEvent(key: backslashKey, keyCode: 42, modifiers: ["command"], type: "down")
    tracker.recordEvent(key: "quote\"and\nline\t\u{0007}", keyCode: 39, modifiers: ["shift"], type: "down")
    tracker.syncWithVideoStart()
    tracker.recordEvent(key: backslashKey, keyCode: 42, modifiers: [], type: "up")

    let writerGroup = DispatchGroup()
    writerGroup.enter()
    DispatchQueue.global(qos: .userInitiated).async {
        for i in 0..<25 {
            tracker.recordEvent(key: i % 2 == 0 ? "\\" : "A", keyCode: i % 2 == 0 ? 42 : 0, modifiers: [], type: "down")
        }
        writerGroup.leave()
    }
    let stoppedPath = tracker.stop()
    writerGroup.wait()

    guard let path = stoppedPath, let data = try? Data(contentsOf: URL(fileURLWithPath: path)) else {
        fail("KeyboardTracker.stop did not produce readable keys.json")
    }
    guard let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
          let events = json["events"] as? [[String: Any]] else {
        let raw = String(data: data, encoding: .utf8) ?? "<binary>"
        fail("keys.json was not valid JSON: \(raw)")
    }
    guard events.count >= 3 else {
        fail("expected at least 3 keyboard events, got \(events.count)")
    }
    guard (events[0]["key"] as? String) == "\\" else {
        fail("expected first event key to be literal backslash, got \(String(describing: events[0]["key"]))")
    }
    guard (events[1]["key"] as? String) == "quote\"and\nline\t\u{0007}" else {
        fail("expected control/quote escaping round-trip, got \(String(describing: events[1]["key"]))")
    }
    guard (events[2]["key"] as? String) == "\\" else {
        fail("expected synced event key to be literal backslash, got \(String(describing: events[2]["key"]))")
    }
}

@main
enum ProtocolAndKeyboardTrackerTest {
    static func main() {
        testConcurrentStdoutFraming()
        testKeyboardTrackerEscapingAndConcurrentStop()
        print("protocol-and-keyboard-tracker tests passed")
    }
}
