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
    static let maxImmediateBypasses = 1

    private var phase = Phase.idle
    private var recoveredAt: TimeInterval?
    private var immediateBypasses = 0

    var isPending: Bool {
        phase != .idle
    }

    mutating func interrupted(at now: TimeInterval, bypassCooldown: Bool = false) {
        let elapsedStable = recoveredAt.map { now - $0 >= Self.stableUptime } ?? true
        let isStable: Bool
        if elapsedStable {
            immediateBypasses = 0
            isStable = true
        } else if bypassCooldown && immediateBypasses < Self.maxImmediateBypasses {
            immediateBypasses += 1
            isStable = true
        } else {
            isStable = false
        }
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

    func start(includeAppActivation: Bool = false, _ onChange: @escaping @MainActor () -> Void) {
        stop()
        let workspaceCenter = NSWorkspace.shared.notificationCenter
        var sources: [(NotificationCenter, Notification.Name)] = [
            (workspaceCenter, NSWorkspace.didWakeNotification),
            (workspaceCenter, NSWorkspace.screensDidWakeNotification),
            (.default, NSApplication.didChangeScreenParametersNotification),
        ]
        if includeAppActivation {
            sources.append((workspaceCenter, NSWorkspace.didActivateApplicationNotification))
        }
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
