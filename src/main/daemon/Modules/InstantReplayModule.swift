import Cocoa
import Foundation

@available(macOS 12.3, *)
final class InstantReplayModule: Module {
    let name = DaemonContract.InstantReplay.module

    private static let allowedCodecs: Set<String> = ["auto", "h264", "hevc", "av1"]
    private static let allowedContainers: Set<String> = ["mp4", "mkv", "mov"]
    private static let allowedSourceModes: Set<String> = ["display", "active-window"]
    private static let allowedQualityPresets: Set<String> = ["low", "medium", "high", "custom"]

    private let recorder = InstantReplayRecorder()

    init() {
        recorder.onStateChanged = { [weak self] status in
            self?.emit(event: "state", data: status.dictionary)
        }
        recorder.onError = { [weak self] code, message, fatal in
            self?.emit(event: "error", data: [
                "code": code,
                "message": message,
                "fatal": fatal,
            ])
        }
        NotificationCenter.default.addObserver(
            forName: NSApplication.willTerminateNotification,
            object: nil,
            queue: nil
        ) { [recorder] _ in
            recorder.discardBuffer()
        }
        DispatchQueue.global(qos: .utility).async {
            ReplaySpillDirectoryName.removeOrphans(in: FileManager.default.temporaryDirectory)
        }
    }

    func handle(method: String, params: [String: AnyCodable]?, requestId: String) {
        guard let parsed = DaemonContract.InstantReplay.Method(rawValue: method) else {
            respondError(id: requestId, code: "METHOD_NOT_FOUND", message: "Unknown method: \(method)")
            return
        }

        switch parsed {
        case .start:
            handleStart(params: params, requestId: requestId)
        case .stop:
            handleStop(requestId: requestId)
        case .save:
            handleSave(params: params, requestId: requestId)
        case .status:
            handleStatus(requestId: requestId)
        case .configure:
            handleConfigure(params: params, requestId: requestId)
        case .setHud:
            handleSetHud(params: params, requestId: requestId)
        }
    }

    private func handleStart(params: [String: AnyCodable]?, requestId: String) {
        let map = params ?? [:]
        switch Self.parseStartConfig(from: map) {
        case .failure(let error):
            respondError(id: requestId, code: "INVALID_PARAMS", message: error.message)
        case .success(let config):
            Task { @MainActor in
                do {
                    let status = try await self.recorder.start(config)
                    self.respond(id: requestId, result: status.dictionary)
                } catch let error as RecorderError {
                    self.respondError(id: requestId, code: error.code, message: error.localizedDescription)
                } catch {
                    self.respondError(id: requestId, code: "START_FAILED", message: error.localizedDescription)
                }
            }
        }
    }

    private func handleStop(requestId: String) {
        Task { @MainActor in
            let status = await self.recorder.stop()
            self.respond(id: requestId, result: status.dictionary)
        }
    }

    private func handleSave(params: [String: AnyCodable]?, requestId: String) {
        guard let map = params else {
            respondError(id: requestId, code: "INVALID_PARAMS", message: "save requires params")
            return
        }
        guard let rawPath = map["outputPath"]?.value as? String,
              !rawPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            respondError(id: requestId, code: "INVALID_PARAMS", message: "outputPath is required")
            return
        }

        let durationSeconds: Int?
        switch Self.parseOptionalInt(map["durationSeconds"], range: 1...1200, field: "durationSeconds") {
        case .failure(let error):
            respondError(id: requestId, code: "INVALID_PARAMS", message: error.message)
            return
        case .success(let parsed):
            durationSeconds = parsed
        }

        Task { @MainActor in
            do {
                let result = try await self.recorder.save(
                    outputPath: rawPath,
                    durationSeconds: durationSeconds
                )
                self.emit(event: "saved", data: result.dictionary)
                self.respond(id: requestId, result: result.dictionary)
            } catch let error as RecorderError {
                self.respondError(id: requestId, code: error.code, message: error.localizedDescription)
            } catch {
                self.respondError(id: requestId, code: "SAVE_FAILED", message: error.localizedDescription)
            }
        }
    }

    private func handleStatus(requestId: String) {
        respond(id: requestId, result: recorder.getStatus().dictionary)
    }

    private func handleConfigure(params: [String: AnyCodable]?, requestId: String) {
        let map = params ?? [:]
        switch Self.parseConfigureUpdate(from: map) {
        case .failure(let error):
            respondError(id: requestId, code: "INVALID_PARAMS", message: error.message)
        case .success(let update):
            Task { @MainActor in
                do {
                    let status = try self.recorder.configure(update)
                    self.respond(id: requestId, result: status.dictionary)
                } catch let error as RecorderError {
                    self.respondError(id: requestId, code: error.code, message: error.localizedDescription)
                } catch {
                    self.respondError(id: requestId, code: "CONFIGURE_FAILED", message: error.localizedDescription)
                }
            }
        }
    }

    private func handleSetHud(params: [String: AnyCodable]?, requestId: String) {
        guard let map = params else {
            respondError(id: requestId, code: "INVALID_PARAMS", message: "setHud requires params")
            return
        }
        switch Self.parseHudUpdate(from: map) {
        case .failure(let error):
            respondError(id: requestId, code: "INVALID_PARAMS", message: error.message)
        case .success(let update):
            Task { @MainActor in
                let visible = self.recorder.setHud(update)
                self.respond(id: requestId, result: ["visible": visible])
            }
        }
    }

    struct ValidationError: Error {
        let message: String
    }

    private enum NullableValue<T> {
        case absent
        case clear
        case value(T)
    }

    private static func parseStartConfig(from params: [String: AnyCodable]) -> Result<InstantReplayConfig, ValidationError> {
        var config = InstantReplayConfig()

        if let rawDisplay = params["displayId"], !(rawDisplay.value is NSNull) {
            guard let integer = rawDisplay.value as? Int, let displayId = UInt32(exactly: integer) else {
                return .failure(ValidationError(message: "displayId has an invalid value"))
            }
            config.displayID = CGDirectDisplayID(displayId)
        }

        switch parseOptionalAllowedString(params["sourceMode"], allowed: allowedSourceModes, message: "sourceMode must be display or active-window") {
        case .failure(let error): return .failure(error)
        case .success(let mode): if let mode { config.sourceMode = mode }
        }

        if let rawExcluded = params["excludedPids"], !(rawExcluded.value is NSNull) {
            guard let values = rawExcluded.value as? [Any] else {
                return .failure(ValidationError(message: "excludedPids must be an array of unsigned integers"))
            }
            var pids: [pid_t] = []
            pids.reserveCapacity(values.count)
            for item in values {
                guard let integer = item as? Int, let pid = pid_t(exactly: integer), pid >= 0 else {
                    return .failure(ValidationError(message: "excludedPids must contain unsigned integers"))
                }
                pids.append(pid)
            }
            config.excludedPids = pids
        }

        switch parseOptionalAllowedString(params["qualityPreset"], allowed: allowedQualityPresets, message: "qualityPreset must be low, medium, high, or custom") {
        case .failure(let error): return .failure(error)
        case .success(let preset): config.qualityPreset = preset
        }

        switch parseOptionalInt(params["frameRate"], range: 1...240, field: "frameRate") {
        case .failure(let error): return .failure(error)
        case .success(let fps): if let fps { config.frameRate = fps }
        }

        switch parseOptionalAllowedString(params["codec"], allowed: allowedCodecs, message: "codec must be auto, h264, hevc, or av1") {
        case .failure(let error): return .failure(error)
        case .success(let codec): config.codec = codec
        }

        switch parseOptionalAllowedString(params["container"], allowed: allowedContainers, message: "container must be mp4, mkv, or mov") {
        case .failure(let error): return .failure(error)
        case .success(let container): config.container = container
        }

        switch parseOptionalInt(params["bitrateKbps"], range: 500...200_000, field: "bitrateKbps") {
        case .failure(let error): return .failure(error)
        case .success(let bitrate): config.bitrateKbps = bitrate
        }

        switch parseOptionalInt(params["qualityLevel"], range: 0...51, field: "qualityLevel") {
        case .failure(let error): return .failure(error)
        case .success(let quality): config.qualityLevel = quality
        }

        let widthResult = parseOptionalPositiveInt32(params["outputWidth"], field: "outputWidth")
        let heightResult = parseOptionalPositiveInt32(params["outputHeight"], field: "outputHeight")
        switch (widthResult, heightResult) {
        case (.failure(let error), _): return .failure(error)
        case (_, .failure(let error)): return .failure(error)
        case (.success(let width), .success(let height)):
            if (width == nil) != (height == nil) {
                return .failure(ValidationError(message: "outputWidth and outputHeight must be provided together"))
            }
            config.outputWidth = width
            config.outputHeight = height
        }

        switch parseOptionalBool(params["includeAudio"], field: "includeAudio") {
        case .failure(let error): return .failure(error)
        case .success(let flag): if let flag { config.includeAudio = flag }
        }
        switch parseOptionalBool(params["micEnabled"], field: "micEnabled") {
        case .failure(let error): return .failure(error)
        case .success(let flag): if let flag { config.micEnabled = flag }
        }
        switch parseOptionalBool(params["captureCursor"], field: "captureCursor") {
        case .failure(let error): return .failure(error)
        case .success(let flag): if let flag { config.captureCursor = flag }
        }
        switch parseOptionalBool(params["diskSpillEnabled"], field: "diskSpillEnabled") {
        case .failure(let error): return .failure(error)
        case .success(let flag): if let flag { config.diskSpillEnabled = flag }
        }
        switch parseOptionalBool(params["dark"], field: "dark") {
        case .failure(let error): return .failure(error)
        case .success(let flag): if let flag { config.dark = flag }
        }

        switch parseNullableString(params["micDeviceId"], field: "micDeviceId") {
        case .failure(let error): return .failure(error)
        case .success(.value(let id)): config.micDeviceId = id
        case .success(.absent), .success(.clear): break
        }
        switch parseNullableString(params["micDeviceName"], field: "micDeviceName") {
        case .failure(let error): return .failure(error)
        case .success(.value(let name)): config.micDeviceName = name
        case .success(.absent), .success(.clear): break
        }

        switch parseOptionalInt(params["bufferDurationSeconds"], range: 15...1200, field: "bufferDurationSeconds") {
        case .failure(let error): return .failure(error)
        case .success(let seconds): if let seconds { config.bufferDurationSeconds = seconds }
        }
        switch parseOptionalInt(params["maxRamMb"], range: 128...8192, field: "maxRamMb") {
        case .failure(let error): return .failure(error)
        case .success(let ramMb): if let ramMb { config.maxRamMb = ramMb }
        }

        switch parseOptionalHudMode(params["hudMode"]) {
        case .failure(let error): return .failure(error)
        case .success(let mode): if let mode { config.hudMode = mode }
        }
        switch parseOptionalHudCorner(params["hudCorner"]) {
        case .failure(let error): return .failure(error)
        case .success(let corner): if let corner { config.hudCorner = corner }
        }
        switch parseNullableAccentColor(params["accentColor"]) {
        case .failure(let error): return .failure(error)
        case .success(.value(let color)): config.accentColor = color
        case .success(.absent), .success(.clear): break
        }

        return .success(config)
    }

    static func parseConfigureUpdate(from params: [String: AnyCodable]) -> Result<InstantReplayConfigureUpdate, ValidationError> {
        var update = InstantReplayConfigureUpdate()

        switch parseOptionalInt(params["bufferDurationSeconds"], range: 15...1200, field: "bufferDurationSeconds") {
        case .failure(let error): return .failure(error)
        case .success(let seconds): update.bufferDurationSeconds = seconds
        }
        switch parseOptionalInt(params["maxRamMb"], range: 128...8192, field: "maxRamMb") {
        case .failure(let error): return .failure(error)
        case .success(let ramMb): update.maxRamMb = ramMb
        }
        switch parseOptionalBool(params["diskSpillEnabled"], field: "diskSpillEnabled") {
        case .failure(let error): return .failure(error)
        case .success(let flag): update.diskSpillEnabled = flag
        }
        switch parseOptionalHudMode(params["hudMode"]) {
        case .failure(let error): return .failure(error)
        case .success(let mode): update.hudMode = mode
        }
        switch parseOptionalHudCorner(params["hudCorner"]) {
        case .failure(let error): return .failure(error)
        case .success(let corner): update.hudCorner = corner
        }
        switch parseOptionalBool(params["dark"], field: "dark") {
        case .failure(let error): return .failure(error)
        case .success(let flag): update.dark = flag
        }
        switch parseNullableAccentColor(params["accentColor"]) {
        case .failure(let error): return .failure(error)
        case .success(.clear): update.clearAccentColor = true
        case .success(.value(let color)): update.accentColor = color
        case .success(.absent): break
        }
        switch parseOptionalBool(params["includeAudio"], field: "includeAudio") {
        case .failure(let error): return .failure(error)
        case .success(let flag): update.includeAudio = flag
        }
        switch parseOptionalBool(params["micEnabled"], field: "micEnabled") {
        case .failure(let error): return .failure(error)
        case .success(let flag): update.micEnabled = flag
        }
        switch parseNullableString(params["micDeviceId"], field: "micDeviceId") {
        case .failure(let error): return .failure(error)
        case .success(.clear): update.clearMicDeviceId = true
        case .success(.value(let id)): update.micDeviceId = id
        case .success(.absent): break
        }
        switch parseNullableString(params["micDeviceName"], field: "micDeviceName") {
        case .failure(let error): return .failure(error)
        case .success(.clear): update.clearMicDeviceName = true
        case .success(.value(let name)): update.micDeviceName = name
        case .success(.absent): break
        }

        return .success(update)
    }

    private static func parseHudUpdate(from params: [String: AnyCodable]) -> Result<InstantReplayHudUpdate, ValidationError> {
        guard let visible = params["visible"]?.value as? Bool else {
            return .failure(ValidationError(message: "visible is required"))
        }

        var update = InstantReplayHudUpdate(visible: visible)

        switch parseOptionalHudMode(params["hudMode"]) {
        case .failure(let error): return .failure(error)
        case .success(let mode): update.hudMode = mode
        }
        switch parseOptionalHudCorner(params["hudCorner"]) {
        case .failure(let error): return .failure(error)
        case .success(let corner): update.hudCorner = corner
        }
        switch parseNullableString(params["label"], field: "label") {
        case .failure(let error): return .failure(error)
        case .success(.value(let label)): update.label = label
        case .success(.absent), .success(.clear): break
        }
        switch parseOptionalBool(params["savedFlash"], field: "savedFlash") {
        case .failure(let error): return .failure(error)
        case .success(let flash): if let flash { update.savedFlash = flash }
        }
        switch parseOptionalBool(params["dark"], field: "dark") {
        case .failure(let error): return .failure(error)
        case .success(let flag): update.dark = flag
        }
        switch parseNullableAccentColor(params["accentColor"]) {
        case .failure(let error): return .failure(error)
        case .success(.clear): update.clearAccentColor = true
        case .success(.value(let color)): update.accentColor = color
        case .success(.absent): break
        }

        return .success(update)
    }

    private static func parseOptionalInt(
        _ value: AnyCodable?,
        range: ClosedRange<Int>,
        field: String
    ) -> Result<Int?, ValidationError> {
        guard let value, !(value.value is NSNull) else {
            return .success(nil)
        }
        guard let integer = value.value as? Int, range.contains(integer) else {
            return .failure(ValidationError(message: "\(field) must be between \(range.lowerBound) and \(range.upperBound)"))
        }
        return .success(integer)
    }

    private static func parseOptionalPositiveInt32(
        _ value: AnyCodable?,
        field: String
    ) -> Result<Int?, ValidationError> {
        guard let value, !(value.value is NSNull) else {
            return .success(nil)
        }
        guard let integer = value.value as? Int, Int32(exactly: integer) != nil, integer > 0 else {
            return .failure(ValidationError(message: "\(field) must be a positive integer"))
        }
        return .success(integer)
    }

    private static func parseOptionalBool(
        _ value: AnyCodable?,
        field: String
    ) -> Result<Bool?, ValidationError> {
        guard let value, !(value.value is NSNull) else {
            return .success(nil)
        }
        guard let flag = value.value as? Bool else {
            return .failure(ValidationError(message: "\(field) has an invalid type"))
        }
        return .success(flag)
    }

    private static func parseOptionalAllowedString(
        _ value: AnyCodable?,
        allowed: Set<String>,
        message: String
    ) -> Result<String?, ValidationError> {
        guard let value, !(value.value is NSNull) else {
            return .success(nil)
        }
        guard let string = value.value as? String, allowed.contains(string) else {
            return .failure(ValidationError(message: message))
        }
        return .success(string)
    }

    private static func parseNullableString(
        _ value: AnyCodable?,
        field: String
    ) -> Result<NullableValue<String>, ValidationError> {
        guard let value else {
            return .success(.absent)
        }
        if value.value is NSNull {
            return .success(.clear)
        }
        guard let string = value.value as? String else {
            return .failure(ValidationError(message: "\(field) has an invalid type"))
        }
        return .success(.value(string))
    }

    private static func parseOptionalHudMode(_ value: AnyCodable?) -> Result<ReplayHudMode?, ValidationError> {
        guard let value, !(value.value is NSNull) else {
            return .success(nil)
        }
        guard let raw = value.value as? String, let mode = ReplayHudMode(rawValue: raw) else {
            return .failure(ValidationError(message: "hudMode must be pill-and-toast, toast-only, sound-only, or off"))
        }
        return .success(mode)
    }

    private static func parseOptionalHudCorner(_ value: AnyCodable?) -> Result<ReplayHudCorner?, ValidationError> {
        guard let value, !(value.value is NSNull) else {
            return .success(nil)
        }
        guard let raw = value.value as? String, let corner = ReplayHudCorner(rawValue: raw) else {
            return .failure(ValidationError(message: "hudCorner must be top-left, top-right, bottom-left, or bottom-right"))
        }
        return .success(corner)
    }

    private static func parseNullableAccentColor(_ value: AnyCodable?) -> Result<NullableValue<String>, ValidationError> {
        guard let value else {
            return .success(.absent)
        }
        if value.value is NSNull {
            return .success(.clear)
        }
        guard let color = value.value as? String, themeColor(color) != nil else {
            return .failure(ValidationError(message: "accentColor must be a six-digit hex color"))
        }
        return .success(.value(color))
    }
}
