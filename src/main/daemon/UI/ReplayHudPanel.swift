import Cocoa
import Foundation
import QuartzCore

enum ReplayHudMode: String, Sendable {
    case pillAndToast = "pill-and-toast"
    case toastOnly = "toast-only"
    case soundOnly = "sound-only"
    case off = "off"
}

enum ReplayHudCorner: String, Sendable {
    case topLeft = "top-left"
    case topRight = "top-right"
    case bottomLeft = "bottom-left"
    case bottomRight = "bottom-right"
}

struct ReplayHudState: Equatable, Sendable {
    var visible: Bool = false
    var mode: ReplayHudMode = .pillAndToast
    var corner: ReplayHudCorner = .topRight
    var label: String = "Replay 30s"
    var dark: Bool = true
    var accentColorHex: String? = nil
    var displayID: CGDirectDisplayID? = nil

    static func defaultLabel(durationSeconds: Int) -> String {
        let clamped = max(1, durationSeconds)
        if clamped < 60 {
            return "Replay \(clamped)s"
        }
        let minutes = clamped / 60
        let seconds = clamped % 60
        if seconds == 0 {
            return "Replay \(minutes)m"
        }
        return "Replay \(minutes)m \(seconds)s"
    }
}

final class ReplayHudPanel {
    private static let savedFlashDuration: TimeInterval = 2.5
    private static let screenMargin: CGFloat = 16
    private static let pillHeight: CGFloat = 30
    private static let minPillWidth: CGFloat = 92
    private static let horizontalPadding: CGFloat = 12
    private static let dotSize: CGFloat = 8
    private static let dotSpacing: CGFloat = 7
    private static let defaultAccentColor = NSColor(red: 0.25, green: 0.56, blue: 1.0, alpha: 1.0)
    private static let armedDotColor = NSColor(red: 0.94, green: 0.27, blue: 0.27, alpha: 1.0)

    private var state = ReplayHudState()
    private var flashingSaved = false
    private var flashLabel: String?
    private var panel: FloatingPanel?
    private var pillView: ReplayHudPillView?
    private var flashTimer: Timer?
    private var screenObserver: NSObjectProtocol?

    @MainActor
    func prepare() -> CGWindowID? {
        let number = preparedPanel().panel.windowNumber
        guard number > 0 else { return nil }
        return CGWindowID(exactly: number)
    }

    @MainActor
    var isPanelVisible: Bool {
        panel?.isVisible == true
    }

    @MainActor
    func update(
        visible: Bool? = nil,
        mode: ReplayHudMode? = nil,
        corner: ReplayHudCorner? = nil,
        label: String? = nil,
        dark: Bool? = nil,
        accentColorHex: String? = nil,
        clearAccentColor: Bool = false,
        displayID: CGDirectDisplayID? = nil,
        updateDisplayID: Bool = false,
        savedFlash: Bool = false
    ) {
        if let visible {
            state.visible = visible
        }
        if let mode {
            state.mode = mode
        }
        if let corner {
            state.corner = corner
        }
        if !savedFlash, let label, !label.isEmpty {
            state.label = label
        }
        if let dark {
            state.dark = dark
        }
        if clearAccentColor {
            state.accentColorHex = nil
        } else if let accentColorHex {
            state.accentColorHex = accentColorHex
        }
        if updateDisplayID {
            state.displayID = displayID
        }

        if savedFlash {
            triggerSavedFlash(label: label)
            return
        }
        refreshPresentation()
    }

    @MainActor
    func triggerSavedFlash(label: String? = nil) {
        switch state.mode {
        case .off, .soundOnly:
            cancelFlashTimer()
            flashingSaved = false
            flashLabel = nil
            orderOutPanel()
            return
        case .pillAndToast, .toastOnly:
            break
        }

        flashingSaved = true
        flashLabel = label.flatMap { $0.isEmpty ? nil : $0 }
        refreshPresentation()
        cancelFlashTimer()
        let timer = Timer(timeInterval: Self.savedFlashDuration, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.finishSavedFlash()
            }
        }
        flashTimer = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    @MainActor
    func hide() {
        state.visible = false
        flashingSaved = false
        flashLabel = nil
        cancelFlashTimer()
        orderOutPanel()
    }

    @MainActor
    private func finishSavedFlash() {
        flashTimer = nil
        flashingSaved = false
        flashLabel = nil
        refreshPresentation()
    }

    @MainActor
    private func cancelFlashTimer() {
        flashTimer?.invalidate()
        flashTimer = nil
    }

    @MainActor
    private func shouldShowPanel() -> Bool {
        switch state.mode {
        case .off, .soundOnly:
            return false
        case .toastOnly:
            return flashingSaved
        case .pillAndToast:
            return state.visible || flashingSaved
        }
    }

    @MainActor
    private func refreshPresentation() {
        guard shouldShowPanel() else {
            orderOutPanel()
            return
        }

        let displayText = flashingSaved ? (flashLabel ?? "Saved") : state.label
        let accent = themeColor(state.accentColorHex) ?? Self.defaultAccentColor
        let dotColor = flashingSaved ? accent : Self.armedDotColor
        let size = measurePillSize(for: displayText)
        let frame = panelFrame(for: size)

        let (panel, pillView) = preparedPanel()
        panel.appearance = NSAppearance(named: state.dark ? .darkAqua : .aqua)
        pillView.configure(
            text: displayText,
            dark: state.dark,
            dotColor: dotColor,
            accentColor: accent,
            highlighted: flashingSaved
        )
        panel.setFrame(frame, display: true)
        pillView.frame = NSRect(origin: .zero, size: frame.size)
        pillView.needsLayout = true
        panel.alphaValue = 1
        panel.orderFrontRegardless()
        installScreenObserver()
        if RecordingCaptureWindowRegistry.shared.register(panel) != nil {
            updateRecordingFilter()
        }
    }

    @MainActor
    private func preparedPanel() -> (panel: FloatingPanel, pillView: ReplayHudPillView) {
        if let panel, let pillView { return (panel, pillView) }

        var config = FloatingPanelConfig()
        config.cornerRadius = Self.pillHeight / 2
        config.level = .statusBar
        config.hasShadow = true
        config.canBecomeKey = false
        config.escapeToClose = false

        let frame = NSRect(x: 0, y: 0, width: Self.minPillWidth, height: Self.pillHeight)
        let createdPanel = FloatingPanel(contentRect: frame, config: config)
        createdPanel.ignoresMouseEvents = true
        createdPanel.sharingType = .none
        createdPanel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]

        let createdView = ReplayHudPillView(frame: frame)
        createdPanel.setThemedContentView(createdView)
        panel = createdPanel
        pillView = createdView
        return (createdPanel, createdView)
    }

    @MainActor
    private func orderOutPanel() {
        removeScreenObserver()
        guard let panel, panel.isVisible else { return }
        panel.alphaValue = 0
        CATransaction.flush()
        panel.orderOut(nil)
        RecordingCaptureWindowRegistry.shared.unregister(panel)
        updateRecordingFilter()
    }

    @MainActor
    private func updateRecordingFilter() {
        Task { @MainActor in
            try? await RecordingCaptureWindowRegistry.shared.updateFilterIfNeeded()
        }
    }

    @MainActor
    private func installScreenObserver() {
        guard screenObserver == nil else { return }
        screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification,
            object: NSApp,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                self?.repositionPanelIfVisible()
            }
        }
    }

    @MainActor
    private func removeScreenObserver() {
        if let observer = screenObserver {
            NotificationCenter.default.removeObserver(observer)
            screenObserver = nil
        }
    }

    @MainActor
    private func repositionPanelIfVisible() {
        guard let panel, shouldShowPanel() else { return }
        let frame = panelFrame(for: panel.frame.size)
        panel.setFrame(frame, display: true)
    }

    @MainActor
    private func measurePillSize(for text: String) -> NSSize {
        let font = NSFont.systemFont(ofSize: 12, weight: .medium)
        let textWidth = ceil((text as NSString).size(withAttributes: [.font: font]).width)
        let totalWidth = Self.horizontalPadding * 2 + Self.dotSize + Self.dotSpacing + textWidth + 2
        return NSSize(width: max(Self.minPillWidth, totalWidth), height: Self.pillHeight)
    }

    @MainActor
    private func panelFrame(for size: NSSize) -> NSRect {
        let visible = targetScreen()?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let origin = Self.cornerOrigin(size: size, corner: state.corner, visibleFrame: visible, margin: Self.screenMargin)
        return NSRect(origin: origin, size: size)
    }

    @MainActor
    private func targetScreen() -> NSScreen? {
        if let displayID = state.displayID {
            if let matching = NSScreen.screens.first(where: { screen in
                (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID) == displayID
            }) {
                return matching
            }
        }
        return NSScreen.main ?? NSScreen.screens.first
    }

    static func cornerOrigin(
        size: NSSize,
        corner: ReplayHudCorner,
        visibleFrame: NSRect,
        margin: CGFloat
    ) -> NSPoint {
        let minX = visibleFrame.minX + margin
        let maxX = max(minX, visibleFrame.maxX - size.width - margin)
        let minY = visibleFrame.minY + margin
        let maxY = max(minY, visibleFrame.maxY - size.height - margin)

        switch corner {
        case .topLeft:
            return NSPoint(x: minX, y: maxY)
        case .topRight:
            return NSPoint(x: maxX, y: maxY)
        case .bottomLeft:
            return NSPoint(x: minX, y: minY)
        case .bottomRight:
            return NSPoint(x: maxX, y: minY)
        }
    }
}

private final class ReplayHudPillView: NSView, ThemedView {
    private static let horizontalPadding: CGFloat = 12
    private static let dotSize: CGFloat = 8
    private static let dotSpacing: CGFloat = 7

    private let effectView: NSVisualEffectView
    private let dotView: NSView
    private let labelField: NSTextField

    private var dark = true
    private var dotColor = NSColor.systemRed
    private var accentColor = NSColor.systemBlue
    private var highlighted = false

    override init(frame frameRect: NSRect) {
        effectView = NSVisualEffectView(frame: NSRect(origin: .zero, size: frameRect.size))
        dotView = NSView(frame: .zero)
        labelField = NSTextField(labelWithString: "")
        super.init(frame: frameRect)
        setupSubviews()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError()
    }

    private func setupSubviews() {
        wantsLayer = true
        layer?.backgroundColor = NSColor.clear.cgColor

        effectView.autoresizingMask = [.width, .height]
        effectView.blendingMode = .behindWindow
        effectView.state = .active
        effectView.wantsLayer = true
        effectView.layer?.masksToBounds = true
        effectView.layer?.borderWidth = 1

        dotView.wantsLayer = true
        dotView.layer?.cornerRadius = Self.dotSize / 2
        dotView.layer?.masksToBounds = true

        labelField.font = NSFont.systemFont(ofSize: 12, weight: .medium)
        labelField.lineBreakMode = .byTruncatingTail
        labelField.maximumNumberOfLines = 1

        effectView.addSubview(dotView)
        effectView.addSubview(labelField)
        addSubview(effectView)
        applyTheme()
    }

    func configure(
        text: String,
        dark: Bool,
        dotColor: NSColor,
        accentColor: NSColor,
        highlighted: Bool
    ) {
        self.dark = dark
        self.dotColor = dotColor
        self.accentColor = accentColor
        self.highlighted = highlighted
        labelField.stringValue = text
        applyTheme()
        needsLayout = true
    }

    func applyTheme() {
        effectView.material = dark ? .hudWindow : .popover
        effectView.layer?.cornerRadius = bounds.height / 2
        let borderColor: NSColor
        if highlighted {
            borderColor = accentColor.withAlphaComponent(dark ? 0.72 : 0.65)
        } else {
            borderColor = dark
                ? NSColor.white.withAlphaComponent(0.14)
                : NSColor.black.withAlphaComponent(0.12)
        }
        effectView.layer?.borderColor = borderColor.cgColor
        dotView.layer?.backgroundColor = dotColor.cgColor
        labelField.textColor = dark
            ? NSColor.white.withAlphaComponent(0.94)
            : NSColor.black.withAlphaComponent(0.88)
    }

    override func layout() {
        super.layout()
        effectView.frame = bounds
        effectView.layer?.cornerRadius = bounds.height / 2

        let dotY = ((bounds.height - Self.dotSize) / 2).rounded()
        dotView.frame = NSRect(
            x: Self.horizontalPadding,
            y: dotY,
            width: Self.dotSize,
            height: Self.dotSize
        )

        let labelSize = labelField.fittingSize
        let labelX = Self.horizontalPadding + Self.dotSize + Self.dotSpacing
        let labelWidth = max(0, bounds.width - labelX - Self.horizontalPadding)
        let labelY = ((bounds.height - labelSize.height) / 2).rounded()
        labelField.frame = NSRect(
            x: labelX,
            y: labelY,
            width: labelWidth,
            height: labelSize.height
        )
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }
}
