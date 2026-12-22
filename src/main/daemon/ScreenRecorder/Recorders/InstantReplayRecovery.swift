import AppKit
import Foundation
import ScreenCaptureKit

enum InstantReplayFailureSource {
    case stream
    case pipeline
}

enum InstantReplayFailureDisposition {
    case fatal
    case interrupted

    init(error: Error, source: InstantReplayFailureSource) {
        guard source == .stream else {
            self = .fatal
            return
        }
        let nativeError = error as NSError
        guard nativeError.domain == SCStreamErrorDomain else {
            self = .interrupted
            return
        }
        switch SCStreamError.Code(rawValue: nativeError.code) {
        case .userDeclined, .userStopped, .missingEntitlements:
            self = .fatal
        default:
            self = .interrupted
        }
    }
}

struct InstantReplayRecovery {
    private enum Phase: Equatable {
        case idle
        case waiting
        case busy(attemptNext: Bool)
    }

    static let stableUptime: TimeInterval = 30

    private var phase = Phase.idle
    private var recoveredAt: TimeInterval?

    var isPending: Bool {
        phase != .idle
    }

    mutating func interrupted(at now: TimeInterval) {
        let isStable = recoveredAt.map { now - $0 >= Self.stableUptime } ?? true
        recoveredAt = nil
        phase = .busy(attemptNext: isStable)
    }

    mutating func systemChanged() -> Bool {
        switch phase {
        case .idle:
            return false
        case .waiting:
            phase = .busy(attemptNext: true)
            return true
        case .busy:
            phase = .busy(attemptNext: true)
            return false
        }
    }

    mutating func takeAttempt() -> Bool {
        guard case let .busy(attemptNext) = phase else { return false }
        phase = attemptNext ? .busy(attemptNext: false) : .waiting
        return attemptNext
    }

    mutating func succeeded(at now: TimeInterval) -> Bool {
        guard isPending else { return false }
        phase = .idle
        recoveredAt = now
        return true
    }

    mutating func cancel() {
        self = InstantReplayRecovery()
    }
}

@MainActor
final class SystemChangeObserver {
    private var tokens: [(center: NotificationCenter, token: NSObjectProtocol)] = []

    func start(_ onChange: @escaping @MainActor () -> Void) {
        guard tokens.isEmpty else { return }
        let workspaceCenter = NSWorkspace.shared.notificationCenter
        let sources: [(NotificationCenter, Notification.Name)] = [
            (workspaceCenter, NSWorkspace.didWakeNotification),
            (workspaceCenter, NSWorkspace.screensDidWakeNotification),
            (.default, NSApplication.didChangeScreenParametersNotification),
        ]
        tokens = sources.map { center, name in
            let token = center.addObserver(forName: name, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated { onChange() }
            }
            return (center, token)
        }
    }

    func stop() {
        for (center, token) in tokens {
            center.removeObserver(token)
        }
        tokens.removeAll()
    }
}
