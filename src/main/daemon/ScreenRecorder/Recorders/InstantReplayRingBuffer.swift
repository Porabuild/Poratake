import Foundation

struct InstantReplayRingStats: Equatable, Sendable {
    let bufferedMilliseconds: UInt64
    let ramBytes: UInt64
    let diskBytes: UInt64
    let fragmentCount: Int
    let hasInit: Bool

    var bufferedSeconds: Double {
        Double(bufferedMilliseconds) / 1000.0
    }
}

struct InstantReplaySavedFile: Equatable, Sendable {
    let durationMilliseconds: UInt64
    let bytesWritten: UInt64
    let fragmentCount: Int
}

enum InstantReplayRingError: LocalizedError, Equatable {
    case missingInitSegment
    case noBufferedFragments
    case invalidOutputPath
    case unreadableSpillFile(String)
    case writeFailed(String)

    var errorDescription: String? {
        switch self {
        case .missingInitSegment:
            return "Instant replay buffer has no init segment yet"
        case .noBufferedFragments:
            return "Instant replay buffer has no buffered fragments yet"
        case .invalidOutputPath:
            return "Output path must include a file name"
        case .unreadableSpillFile(let path):
            return "Failed to read spilled replay fragment at \(path)"
        case .writeFailed(let reason):
            return reason
        }
    }
}

private let replayCounterLock = NSLock()
private var nextReplayRingIdentifier: UInt64 = 1
private var nextReplayTempIdentifier: UInt64 = 1

private func allocateReplayRingIdentifier() -> UInt64 {
    replayCounterLock.lock()
    defer { replayCounterLock.unlock() }
    let value = nextReplayRingIdentifier
    nextReplayRingIdentifier &+= 1
    return value
}

private func allocateReplayTempIdentifier() -> UInt64 {
    replayCounterLock.lock()
    defer { replayCounterLock.unlock() }
    let value = nextReplayTempIdentifier
    nextReplayTempIdentifier &+= 1
    return value
}

struct ReplaySpillDirectoryName: Equatable {
    private static let prefix = "poratake-replay"

    let pid: pid_t
    let ringID: UInt64
    let epoch: UInt64

    var text: String {
        "\(Self.prefix)-\(pid)-\(ringID)-\(epoch)"
    }

    private var isOwnerGone: Bool {
        kill(pid, 0) == -1 && errno == ESRCH
    }
}

extension ReplaySpillDirectoryName {
    init?(parsing name: String) {
        let parts = name.dropFirst(Self.prefix.count + 1).split(separator: "-", omittingEmptySubsequences: false)
        guard parts.count == 3,
              let pid = pid_t(parts[0]), pid > 0,
              let ringID = UInt64(parts[1]),
              let epoch = UInt64(parts[2]) else {
            return nil
        }
        self.init(pid: pid, ringID: ringID, epoch: epoch)
        guard text == name else { return nil }
    }

    static func removeOrphans(in baseDirectory: URL) {
        let fileManager = FileManager.default
        let entries = try? fileManager.contentsOfDirectory(atPath: baseDirectory.path)
        for name in (entries ?? []).compactMap(ReplaySpillDirectoryName.init(parsing:)) where name.isOwnerGone {
            let path = baseDirectory.appendingPathComponent(name.text).path
            let attributes = try? fileManager.attributesOfItem(atPath: path)
            guard attributes?[.type] as? FileAttributeType == .typeDirectory else { continue }
            try? fileManager.removeItem(atPath: path)
        }
    }
}

private final class SpillDirectoryGuard: @unchecked Sendable {
    let url: URL

    init(url: URL) {
        self.url = url
    }

    deinit {
        if let contents = try? FileManager.default.contentsOfDirectory(atPath: url.path),
           contents.isEmpty {
            try? FileManager.default.removeItem(at: url)
        }
    }
}

private final class SpilledFragmentFile: @unchecked Sendable {
    let url: URL
    let byteCount: Int
    private let directoryGuard: SpillDirectoryGuard?

    init(url: URL, byteCount: Int, directoryGuard: SpillDirectoryGuard?) {
        self.url = url
        self.byteCount = byteCount
        self.directoryGuard = directoryGuard
    }

    deinit {
        try? FileManager.default.removeItem(at: url)
    }
}

private enum FragmentStorage: @unchecked Sendable {
    case ram(Data)
    case spilled(SpilledFragmentFile)

    var byteCount: Int {
        switch self {
        case .ram(let data):
            return data.count
        case .spilled(let file):
            return file.byteCount
        }
    }

    func readData() throws -> Data {
        switch self {
        case .ram(let data):
            return data
        case .spilled(let file):
            do {
                return try Data(contentsOf: file.url)
            } catch {
                throw InstantReplayRingError.unreadableSpillFile(file.url.path)
            }
        }
    }
}

private struct ReplayFragment {
    let sequence: UInt64
    var storage: FragmentStorage
    let durationMilliseconds: UInt64
    let trackTfdts: [UInt32: UInt64]
}

private struct SnapshotFragment: @unchecked Sendable {
    let storage: FragmentStorage
    let trackTfdts: [UInt32: UInt64]
}

private struct TrackMetadata {
    var timescales: [UInt32: UInt32] = [:]
    var defaultSampleDurations: [UInt32: UInt32] = [:]
}

private struct ParsedMoof {
    var durationMilliseconds: UInt64 = 0
    var trackTfdts: [UInt32: UInt64] = [:]
}

private struct BoxSpan {
    let boxType: UInt32
    let headerLength: Int
    let totalLength: Int
}

private enum BoxHeaderStatus {
    case incomplete
    case invalid
    case valid(BoxSpan)
}

private enum SpillAttempt {
    case spilled
    case failed
    case noneInRam
}

private enum IsoBmffBox {
    static let maxBoxSize = 256 * 1024 * 1024
    static let ftyp = fourCC("ftyp")
    static let moov = fourCC("moov")
    static let trak = fourCC("trak")
    static let tkhd = fourCC("tkhd")
    static let mdia = fourCC("mdia")
    static let mdhd = fourCC("mdhd")
    static let mvex = fourCC("mvex")
    static let trex = fourCC("trex")
    static let moof = fourCC("moof")
    static let mfhd = fourCC("mfhd")
    static let traf = fourCC("traf")
    static let tfhd = fourCC("tfhd")
    static let tfdt = fourCC("tfdt")
    static let trun = fourCC("trun")
    static let mdat = fourCC("mdat")
    static let styp = fourCC("styp")
    static let sidx = fourCC("sidx")
    static let free = fourCC("free")
    static let skip = fourCC("skip")
    static let mfra = fourCC("mfra")

    static func fourCC(_ text: StaticString) -> UInt32 {
        text.withUTF8Buffer { buffer in
            precondition(buffer.count == 4)
            return (UInt32(buffer[0]) << 24)
                | (UInt32(buffer[1]) << 16)
                | (UInt32(buffer[2]) << 8)
                | UInt32(buffer[3])
        }
    }

    static func isKnownTopLevel(_ boxType: UInt32) -> Bool {
        switch boxType {
        case ftyp, moov, moof, mdat, styp, sidx, free, skip, mfra:
            return true
        default:
            return false
        }
    }

    static func readUInt24BE(_ buffer: UnsafeRawBufferPointer, at offset: Int) -> UInt32? {
        guard offset >= 0, buffer.count >= 3, offset <= buffer.count - 3 else { return nil }
        return (UInt32(buffer[offset]) << 16)
            | (UInt32(buffer[offset + 1]) << 8)
            | UInt32(buffer[offset + 2])
    }

    static func readUInt32BE(_ buffer: UnsafeRawBufferPointer, at offset: Int) -> UInt32? {
        guard offset >= 0, buffer.count >= 4, offset <= buffer.count - 4 else { return nil }
        return (UInt32(buffer[offset]) << 24)
            | (UInt32(buffer[offset + 1]) << 16)
            | (UInt32(buffer[offset + 2]) << 8)
            | UInt32(buffer[offset + 3])
    }

    static func readUInt64BE(_ buffer: UnsafeRawBufferPointer, at offset: Int) -> UInt64? {
        guard offset >= 0, buffer.count >= 8, offset <= buffer.count - 8 else { return nil }
        let high = UInt64(readUInt32BE(buffer, at: offset) ?? 0)
        let low = UInt64(readUInt32BE(buffer, at: offset + 4) ?? 0)
        return (high << 32) | low
    }

    static func writeUInt32BE(_ value: UInt32, to buffer: UnsafeMutableRawBufferPointer, at offset: Int) {
        guard offset >= 0, buffer.count >= 4, offset <= buffer.count - 4 else { return }
        buffer[offset] = UInt8((value >> 24) & 0xFF)
        buffer[offset + 1] = UInt8((value >> 16) & 0xFF)
        buffer[offset + 2] = UInt8((value >> 8) & 0xFF)
        buffer[offset + 3] = UInt8(value & 0xFF)
    }

    static func writeUInt64BE(_ value: UInt64, to buffer: UnsafeMutableRawBufferPointer, at offset: Int) {
        guard offset >= 0, buffer.count >= 8, offset <= buffer.count - 8 else { return }
        buffer[offset] = UInt8((value >> 56) & 0xFF)
        buffer[offset + 1] = UInt8((value >> 48) & 0xFF)
        buffer[offset + 2] = UInt8((value >> 40) & 0xFF)
        buffer[offset + 3] = UInt8((value >> 32) & 0xFF)
        buffer[offset + 4] = UInt8((value >> 24) & 0xFF)
        buffer[offset + 5] = UInt8((value >> 16) & 0xFF)
        buffer[offset + 6] = UInt8((value >> 8) & 0xFF)
        buffer[offset + 7] = UInt8(value & 0xFF)
    }

    static func parseHeader(in buffer: UnsafeRawBufferPointer, at offset: Int, limit: Int) -> BoxHeaderStatus {
        guard offset >= 0, offset <= limit, limit <= buffer.count else {
            return .invalid
        }
        let available = limit - offset
        if available < 8 {
            return .incomplete
        }
        guard let size32 = readUInt32BE(buffer, at: offset),
              let boxType = readUInt32BE(buffer, at: offset + 4) else {
            return .invalid
        }
        for index in 4..<8 {
            let byte = buffer[offset + index]
            if byte < 0x20 || byte > 0x7E {
                return .invalid
            }
        }

        let headerLength: Int
        let totalU64: UInt64
        switch size32 {
        case 0:
            return .invalid
        case 1:
            if available < 16 {
                return .incomplete
            }
            guard let size64 = readUInt64BE(buffer, at: offset + 8), size64 >= 16 else {
                return .invalid
            }
            headerLength = 16
            totalU64 = size64
        case 2...7:
            return .invalid
        default:
            headerLength = 8
            totalU64 = UInt64(size32)
        }

        guard let totalLength = Int(exactly: totalU64), totalLength <= maxBoxSize else {
            return .invalid
        }
        return .valid(BoxSpan(boxType: boxType, headerLength: headerLength, totalLength: totalLength))
    }

    static func nextChild(
        in buffer: UnsafeRawBufferPointer,
        offset: Int,
        limit: Int
    ) -> (span: BoxSpan, nextOffset: Int)? {
        guard case .valid(let span) = parseHeader(in: buffer, at: offset, limit: limit) else {
            return nil
        }
        let (nextOffset, overflow) = offset.addingReportingOverflow(span.totalLength)
        guard !overflow, nextOffset <= limit else {
            return nil
        }
        return (span, nextOffset)
    }

    static func findNextKnownTopLevel(in buffer: UnsafeRawBufferPointer, from start: Int) -> Int? {
        guard buffer.count >= 8, start >= 0, start <= buffer.count - 8 else { return nil }
        for index in start...(buffer.count - 8) {
            if case .valid(let span) = parseHeader(in: buffer, at: index, limit: buffer.count),
               isKnownTopLevel(span.boxType) {
                return index
            }
        }
        return nil
    }

    static func ticksToMilliseconds(ticks: UInt64, timescale: UInt32) -> UInt64 {
        guard ticks > 0, timescale > 0 else { return 0 }
        let scale = UInt64(timescale)
        let wholeSeconds = ticks / scale
        let remainder = ticks % scale
        let wholeMs = wholeSeconds.multipliedReportingOverflow(by: 1_000)
        if wholeMs.overflow {
            return UInt64.max
        }
        let remScaled = remainder.multipliedReportingOverflow(by: 1_000)
        let remainderMs: UInt64
        if remScaled.overflow {
            remainderMs = UInt64((Double(remainder) * 1_000.0 / Double(scale)).rounded())
        } else {
            let rounded = remScaled.partialValue.addingReportingOverflow(scale / 2)
            remainderMs = (rounded.overflow ? remScaled.partialValue : rounded.partialValue) / scale
        }
        let total = wholeMs.partialValue.addingReportingOverflow(remainderMs)
        return total.overflow ? UInt64.max : total.partialValue
    }

    static func parseMoovMetadata(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int,
        into metadata: inout TrackMetadata
    ) {
        var offset = start
        while let child = nextChild(in: buffer, offset: offset, limit: end) {
            let payloadStart = offset + child.span.headerLength
            switch child.span.boxType {
            case trak:
                parseTrakMetadata(in: buffer, start: payloadStart, end: child.nextOffset, into: &metadata)
            case mvex:
                parseMvexMetadata(in: buffer, start: payloadStart, end: child.nextOffset, into: &metadata)
            default:
                break
            }
            offset = child.nextOffset
        }
    }

    private static func parseTrakMetadata(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int,
        into metadata: inout TrackMetadata
    ) {
        var trackId: UInt32?
        var timescale: UInt32?
        var offset = start
        while let child = nextChild(in: buffer, offset: offset, limit: end) {
            let payloadStart = offset + child.span.headerLength
            switch child.span.boxType {
            case tkhd:
                trackId = parseTkhdTrackId(in: buffer, start: payloadStart, end: child.nextOffset)
            case mdia:
                timescale = parseMdiaTimescale(in: buffer, start: payloadStart, end: child.nextOffset)
            default:
                break
            }
            offset = child.nextOffset
        }
        if let id = trackId, let scale = timescale, scale > 0 {
            metadata.timescales[id] = scale
        }
    }

    private static func parseTkhdTrackId(in buffer: UnsafeRawBufferPointer, start: Int, end: Int) -> UInt32? {
        guard start < end else { return nil }
        switch buffer[start] {
        case 0:
            guard end - start >= 16 else { return nil }
            return readUInt32BE(buffer, at: start + 12)
        case 1:
            guard end - start >= 24 else { return nil }
            return readUInt32BE(buffer, at: start + 20)
        default:
            return nil
        }
    }

    private static func parseMdiaTimescale(in buffer: UnsafeRawBufferPointer, start: Int, end: Int) -> UInt32? {
        var offset = start
        while let child = nextChild(in: buffer, offset: offset, limit: end) {
            if child.span.boxType == mdhd {
                let payloadStart = offset + child.span.headerLength
                guard payloadStart < child.nextOffset else { return nil }
                switch buffer[payloadStart] {
                case 0:
                    guard child.nextOffset - payloadStart >= 16 else { return nil }
                    return readUInt32BE(buffer, at: payloadStart + 12)
                case 1:
                    guard child.nextOffset - payloadStart >= 24 else { return nil }
                    return readUInt32BE(buffer, at: payloadStart + 20)
                default:
                    return nil
                }
            }
            offset = child.nextOffset
        }
        return nil
    }

    private static func parseMvexMetadata(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int,
        into metadata: inout TrackMetadata
    ) {
        var offset = start
        while let child = nextChild(in: buffer, offset: offset, limit: end) {
            if child.span.boxType == trex {
                let payloadStart = offset + child.span.headerLength
                if child.nextOffset - payloadStart >= 16,
                   let trackId = readUInt32BE(buffer, at: payloadStart + 4),
                   let defaultDuration = readUInt32BE(buffer, at: payloadStart + 12) {
                    metadata.defaultSampleDurations[trackId] = defaultDuration
                }
            }
            offset = child.nextOffset
        }
    }

    static func parseFragmentMoof(in data: Data, metadata: TrackMetadata) -> ParsedMoof {
        var parsed = ParsedMoof()
        data.withUnsafeBytes { buffer in
            var offset = 0
            while let child = nextChild(in: buffer, offset: offset, limit: buffer.count) {
                if child.span.boxType == moof {
                    parseMoofChildren(
                        in: buffer,
                        start: offset + child.span.headerLength,
                        end: child.nextOffset,
                        metadata: metadata,
                        into: &parsed
                    )
                }
                offset = child.nextOffset
            }
        }
        return parsed
    }

    private static func parseMoofChildren(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int,
        metadata: TrackMetadata,
        into parsed: inout ParsedMoof
    ) {
        var offset = start
        while let child = nextChild(in: buffer, offset: offset, limit: end) {
            if child.span.boxType == traf {
                parseTrafBox(
                    in: buffer,
                    start: offset + child.span.headerLength,
                    end: child.nextOffset,
                    metadata: metadata,
                    into: &parsed
                )
            }
            offset = child.nextOffset
        }
    }

    private static func parseTrafBox(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int,
        metadata: TrackMetadata,
        into parsed: inout ParsedMoof
    ) {
        var trackId: UInt32?
        var tfhdDefaultDuration: UInt32?
        var tfdtValue: UInt64?
        var trunRanges: [(Int, Int)] = []

        var offset = start
        while let child = nextChild(in: buffer, offset: offset, limit: end) {
            let payloadStart = offset + child.span.headerLength
            switch child.span.boxType {
            case tfhd:
                if let info = parseTfhd(in: buffer, start: payloadStart, end: child.nextOffset) {
                    trackId = info.trackId
                    tfhdDefaultDuration = info.defaultDuration
                }
            case tfdt:
                tfdtValue = parseTfdt(in: buffer, start: payloadStart, end: child.nextOffset)
            case trun:
                trunRanges.append((payloadStart, child.nextOffset))
            default:
                break
            }
            offset = child.nextOffset
        }

        guard let resolvedTrackId = trackId else { return }
        if let decodeTime = tfdtValue {
            parsed.trackTfdts[resolvedTrackId] = decodeTime
        }

        let rawDefault = tfhdDefaultDuration ?? metadata.defaultSampleDurations[resolvedTrackId]
        let defaultSampleDuration = rawDefault.flatMap { $0 > 0 ? $0 : nil }
        var totalTicks: UInt64 = 0
        for (trunStart, trunEnd) in trunRanges {
            let ticks = parseTrunDurationTicks(
                in: buffer,
                start: trunStart,
                end: trunEnd,
                defaultSampleDuration: defaultSampleDuration
            )
            let added = totalTicks.addingReportingOverflow(ticks)
            totalTicks = added.overflow ? UInt64.max : added.partialValue
        }
        if totalTicks > 0, let timescale = metadata.timescales[resolvedTrackId] {
            let ms = ticksToMilliseconds(ticks: totalTicks, timescale: timescale)
            if ms > parsed.durationMilliseconds {
                parsed.durationMilliseconds = ms
            }
        }
    }

    private static func parseTfhd(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int
    ) -> (trackId: UInt32, defaultDuration: UInt32?)? {
        guard end - start >= 8,
              let flags = readUInt24BE(buffer, at: start + 1),
              let trackId = readUInt32BE(buffer, at: start + 4) else {
            return nil
        }
        var cursor = start + 8
        if flags & 0x000001 != 0 {
            cursor += 8
        }
        if flags & 0x000002 != 0 {
            cursor += 4
        }
        let defaultDuration: UInt32?
        if flags & 0x000008 != 0 {
            defaultDuration = cursor + 4 <= end ? readUInt32BE(buffer, at: cursor) : nil
        } else {
            defaultDuration = nil
        }
        return (trackId, defaultDuration)
    }

    private static func parseTfdt(in buffer: UnsafeRawBufferPointer, start: Int, end: Int) -> UInt64? {
        guard start < end else { return nil }
        switch buffer[start] {
        case 0:
            guard end - start >= 8 else { return nil }
            return readUInt32BE(buffer, at: start + 4).map(UInt64.init)
        case 1:
            guard end - start >= 12 else { return nil }
            return readUInt64BE(buffer, at: start + 4)
        default:
            return nil
        }
    }

    private static func parseTrunDurationTicks(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int,
        defaultSampleDuration: UInt32?
    ) -> UInt64 {
        guard end - start >= 8,
              let flags = readUInt24BE(buffer, at: start + 1),
              let sampleCount = readUInt32BE(buffer, at: start + 4) else {
            return 0
        }
        let hasDuration = (flags & 0x000100) != 0
        if !hasDuration {
            guard let fallback = defaultSampleDuration else { return 0 }
            let product = UInt64(sampleCount).multipliedReportingOverflow(by: UInt64(fallback))
            return product.overflow ? UInt64.max : product.partialValue
        }

        var cursor = start + 8
        if flags & 0x000001 != 0 {
            cursor += 4
        }
        if flags & 0x000004 != 0 {
            cursor += 4
        }

        var entryFields = 1
        if flags & 0x000200 != 0 { entryFields += 1 }
        if flags & 0x000400 != 0 { entryFields += 1 }
        if flags & 0x000800 != 0 { entryFields += 1 }
        let entrySize = entryFields * 4
        let count = Int(sampleCount)
        let (totalEntryBytes, mulOverflow) = count.multipliedReportingOverflow(by: entrySize)
        guard !mulOverflow else { return 0 }
        let (entriesEnd, addOverflow) = cursor.addingReportingOverflow(totalEntryBytes)
        guard !addOverflow, entriesEnd <= end else { return 0 }

        var totalTicks: UInt64 = 0
        for index in 0..<count {
            let entryOffset = cursor + index * entrySize
            if let duration = readUInt32BE(buffer, at: entryOffset) {
                let added = totalTicks.addingReportingOverflow(UInt64(duration))
                totalTicks = added.overflow ? UInt64.max : added.partialValue
            }
        }
        return totalTicks
    }

    static func patchFragmentMoof(
        _ fragmentData: inout Data,
        sequenceNumber: UInt32,
        baseTfdt: [UInt32: UInt64]
    ) {
        fragmentData.withUnsafeMutableBytes { mutableBuffer in
            let readBuffer = UnsafeRawBufferPointer(mutableBuffer)
            var offset = 0
            while let child = nextChild(in: readBuffer, offset: offset, limit: readBuffer.count) {
                if child.span.boxType == moof {
                    patchMoofChildren(
                        mutableBuffer,
                        start: offset + child.span.headerLength,
                        end: child.nextOffset,
                        sequenceNumber: sequenceNumber,
                        baseTfdt: baseTfdt
                    )
                }
                offset = child.nextOffset
            }
        }
    }

    private static func patchMoofChildren(
        _ buffer: UnsafeMutableRawBufferPointer,
        start: Int,
        end: Int,
        sequenceNumber: UInt32,
        baseTfdt: [UInt32: UInt64]
    ) {
        let readBuffer = UnsafeRawBufferPointer(buffer)
        var offset = start
        while let child = nextChild(in: readBuffer, offset: offset, limit: end) {
            let payloadStart = offset + child.span.headerLength
            switch child.span.boxType {
            case mfhd:
                if child.nextOffset - payloadStart >= 8 {
                    writeUInt32BE(sequenceNumber, to: buffer, at: payloadStart + 4)
                }
            case traf:
                patchTrafTfdt(buffer, start: payloadStart, end: child.nextOffset, baseTfdt: baseTfdt)
            default:
                break
            }
            offset = child.nextOffset
        }
    }

    private static func patchTrafTfdt(
        _ buffer: UnsafeMutableRawBufferPointer,
        start: Int,
        end: Int,
        baseTfdt: [UInt32: UInt64]
    ) {
        let readBuffer = UnsafeRawBufferPointer(buffer)
        guard let trackId = findTrafTrackId(in: readBuffer, start: start, end: end),
              let base = baseTfdt[trackId] else { return }
        var offset = start
        while let child = nextChild(in: readBuffer, offset: offset, limit: end) {
            if child.span.boxType == tfdt {
                let payloadStart = offset + child.span.headerLength
                let payloadLength = child.nextOffset - payloadStart
                guard payloadLength >= 1 else {
                    offset = child.nextOffset
                    continue
                }
                switch readBuffer[payloadStart] {
                case 0 where payloadLength >= 8:
                    guard let original32 = readUInt32BE(readBuffer, at: payloadStart + 4) else { break }
                    let original = UInt64(original32)
                    let rebased = original > base ? original - base : 0
                    writeUInt32BE(UInt32(truncatingIfNeeded: rebased), to: buffer, at: payloadStart + 4)
                case 1 where payloadLength >= 12:
                    guard let original = readUInt64BE(readBuffer, at: payloadStart + 4) else { break }
                    let rebased = original > base ? original - base : 0
                    writeUInt64BE(rebased, to: buffer, at: payloadStart + 4)
                default:
                    break
                }
            }
            offset = child.nextOffset
        }
    }

    private static func findTrafTrackId(
        in buffer: UnsafeRawBufferPointer,
        start: Int,
        end: Int
    ) -> UInt32? {
        var offset = start
        while let child = nextChild(in: buffer, offset: offset, limit: end) {
            if child.span.boxType == tfhd {
                let payloadStart = offset + child.span.headerLength
                guard child.nextOffset - payloadStart >= 8 else { return nil }
                return readUInt32BE(buffer, at: payloadStart + 4)
            }
            offset = child.nextOffset
        }
        return nil
    }
}

final class InstantReplaySaveSnapshot: @unchecked Sendable {
    private let initSegment: Data
    private let fragments: [SnapshotFragment]
    private let timescales: [UInt32: UInt32]
    let durationMilliseconds: UInt64

    fileprivate init(
        initSegment: Data,
        fragments: [SnapshotFragment],
        timescales: [UInt32: UInt32],
        durationMilliseconds: UInt64
    ) {
        self.initSegment = initSegment
        self.fragments = fragments
        self.timescales = timescales
        self.durationMilliseconds = durationMilliseconds
    }

    var fragmentCount: Int {
        fragments.count
    }

    var isEmpty: Bool {
        fragments.isEmpty
    }

    func write(to outputURL: URL) throws -> InstantReplaySavedFile {
        guard !fragments.isEmpty else {
            throw InstantReplayRingError.noBufferedFragments
        }
        let fileName = outputURL.lastPathComponent
        guard !fileName.isEmpty, fileName != "/", fileName != "." else {
            throw InstantReplayRingError.invalidOutputPath
        }
        let parentURL = outputURL.deletingLastPathComponent()
        let fileManager = FileManager.default
        do {
            try fileManager.createDirectory(at: parentURL, withIntermediateDirectories: true)
        } catch {
            throw InstantReplayRingError.writeFailed("Failed to create replay output directory: \(error.localizedDescription)")
        }

        let pid = ProcessInfo.processInfo.processIdentifier
        let tempID = allocateReplayTempIdentifier()
        let tempURL = parentURL.appendingPathComponent(".\(fileName).poratake-tmp-\(pid)-\(tempID)")

        do {
            return try writeTempAndFinalize(tempURL: tempURL, outputURL: outputURL)
        } catch {
            try? fileManager.removeItem(at: tempURL)
            throw error
        }
    }

    private func sharedOriginTfdts() -> [UInt32: UInt64] {
        var starts: [UInt32: UInt64] = [:]
        for fragment in fragments {
            starts.merge(fragment.trackTfdts) { first, _ in first }
        }
        let origin = starts.compactMap { trackID, start in
            timescales[trackID].map { Double(start) / Double($0) }
        }.min()
        guard let origin else { return starts }
        for (trackID, timescale) in timescales where starts[trackID] != nil {
            starts[trackID] = UInt64((origin * Double(timescale)).rounded())
        }
        return starts
    }

    private func writeTempAndFinalize(tempURL: URL, outputURL: URL) throws -> InstantReplaySavedFile {
        let fileManager = FileManager.default
        guard fileManager.createFile(atPath: tempURL.path, contents: nil) else {
            throw InstantReplayRingError.writeFailed("Failed to create temporary replay file")
        }

        let fileHandle: FileHandle
        do {
            fileHandle = try FileHandle(forWritingTo: tempURL)
        } catch {
            throw InstantReplayRingError.writeFailed("Failed to open temporary replay file: \(error.localizedDescription)")
        }

        var bytesWritten: UInt64 = 0
        var closed = false
        defer {
            if !closed {
                try? fileHandle.close()
            }
        }

        do {
            try fileHandle.write(contentsOf: initSegment)
            bytesWritten = bytesWritten &+ UInt64(initSegment.count)

            let baseTfdt = sharedOriginTfdts()
            for (index, fragment) in fragments.enumerated() {
                guard let sequenceNumber = UInt32(exactly: index + 1) else {
                    throw InstantReplayRingError.writeFailed("Replay fragment count exceeded UInt32.max")
                }
                var raw = try fragment.storage.readData()
                IsoBmffBox.patchFragmentMoof(&raw, sequenceNumber: sequenceNumber, baseTfdt: baseTfdt)
                try fileHandle.write(contentsOf: raw)
                bytesWritten = bytesWritten &+ UInt64(raw.count)
            }
            try fileHandle.close()
            closed = true
        } catch let ringError as InstantReplayRingError {
            throw ringError
        } catch {
            throw InstantReplayRingError.writeFailed("Failed to write replay data: \(error.localizedDescription)")
        }

        do {
            if fileManager.fileExists(atPath: outputURL.path) {
                _ = try fileManager.replaceItemAt(
                    outputURL,
                    withItemAt: tempURL,
                    backupItemName: nil,
                    options: []
                )
            } else {
                do {
                    try fileManager.moveItem(at: tempURL, to: outputURL)
                } catch let error as CocoaError where error.code == .fileWriteFileExists {
                    _ = try fileManager.replaceItemAt(
                        outputURL,
                        withItemAt: tempURL,
                        backupItemName: nil,
                        options: []
                    )
                }
            }
        } catch {
            throw InstantReplayRingError.writeFailed("Failed to finalize replay file: \(error.localizedDescription)")
        }

        return InstantReplaySavedFile(
            durationMilliseconds: durationMilliseconds,
            bytesWritten: bytesWritten,
            fragmentCount: fragments.count
        )
    }
}

final class InstantReplayRingBuffer: @unchecked Sendable {
    private static let defaultFragmentDurationMs: UInt64 = 2_000
    private static let retentionHeadroomMs: UInt64 = 2_000

    private let lock = NSLock()
    private let ringID: UInt64
    private let spillBaseDirectory: URL

    private var maxDurationMilliseconds: UInt64
    private var maxRamBytes: Int
    private var diskSpillEnabled: Bool
    private var spillEpoch: UInt64 = 0
    private var spillDirectoryGuard: SpillDirectoryGuard?

    private var nextSequence: UInt64 = 1
    private var initSegment: Data?
    private var metadata = TrackMetadata()
    private var pendingStreamBytes = Data()
    private var pendingFtyp: Data?
    private var pendingMoof: Data?

    private var fragments: [ReplayFragment] = []
    private var bufferedMilliseconds: UInt64 = 0
    private var ramBytes: UInt64 = 0
    private var diskBytes: UInt64 = 0

    init(
        maxDurationSeconds: Int = 30,
        maxRamBytes: Int = 1024 * 1024 * 1024,
        diskSpillEnabled: Bool = false,
        spillBaseDirectory: URL? = nil
    ) {
        self.ringID = allocateReplayRingIdentifier()
        self.maxDurationMilliseconds = UInt64(max(1, maxDurationSeconds)) * 1_000
        self.maxRamBytes = max(1, maxRamBytes)
        self.diskSpillEnabled = diskSpillEnabled
        self.spillBaseDirectory = spillBaseDirectory ?? FileManager.default.temporaryDirectory
    }

    deinit {
        lock.lock()
        fragments.removeAll()
        spillDirectoryGuard = nil
        lock.unlock()
    }

    var stats: InstantReplayRingStats {
        withLock {
            InstantReplayRingStats(
                bufferedMilliseconds: bufferedMilliseconds,
                ramBytes: ramBytes,
                diskBytes: diskBytes,
                fragmentCount: fragments.count,
                hasInit: initSegment != nil
            )
        }
    }

    var activeSpillDirectoryURL: URL? {
        withLock { spillDirectoryGuard?.url }
    }

    func reset() {
        withLock {
            initSegment = nil
            metadata = TrackMetadata()
            pendingStreamBytes.removeAll(keepingCapacity: false)
            pendingFtyp = nil
            pendingMoof = nil
            fragments.removeAll(keepingCapacity: false)
            bufferedMilliseconds = 0
            ramBytes = 0
            diskBytes = 0
            spillDirectoryGuard = nil
        }
    }

    func setInitSegment(_ data: Data) {
        guard !data.isEmpty else { return }
        withLock {
            setInitSegmentLocked(data)
        }
    }

    func pushFragment(_ data: Data, durationMsHint: UInt64? = nil) {
        guard !data.isEmpty else { return }
        withLock {
            var pairs: [Data] = []
            var localMoof: Data?
            data.withUnsafeBytes { buffer in
                var offset = 0
                while let child = IsoBmffBox.nextChild(in: buffer, offset: offset, limit: buffer.count) {
                    let sliceStart = data.startIndex + offset
                    let sliceEnd = data.startIndex + child.nextOffset
                    switch child.span.boxType {
                    case IsoBmffBox.moof:
                        localMoof = Data(data[sliceStart..<sliceEnd])
                    case IsoBmffBox.mdat:
                        if var moof = localMoof {
                            localMoof = nil
                            moof.append(data[sliceStart..<sliceEnd])
                            pairs.append(moof)
                        }
                    default:
                        break
                    }
                    offset = child.nextOffset
                }
            }

            guard !pairs.isEmpty else { return }
            let perFragmentHint: UInt64?
            if let hint = durationMsHint, hint > 0 {
                perFragmentHint = max(1, hint / UInt64(pairs.count))
            } else {
                perFragmentHint = nil
            }
            for fragmentData in pairs {
                appendFragmentLocked(fragmentData, durationMsHint: perFragmentHint)
            }
        }
    }

    func pushStreamBytes(_ data: Data) {
        guard !data.isEmpty else { return }
        withLock {
            pendingStreamBytes.append(data)
            while !pendingStreamBytes.isEmpty {
                let status: BoxHeaderStatus = pendingStreamBytes.withUnsafeBytes { buffer in
                    IsoBmffBox.parseHeader(in: buffer, at: 0, limit: buffer.count)
                }
                switch status {
                case .incomplete:
                    return
                case .valid(let span):
                    guard pendingStreamBytes.count >= span.totalLength else {
                        return
                    }
                    let start = pendingStreamBytes.startIndex
                    let end = start + span.totalLength
                    let boxData: Data
                    if span.totalLength == pendingStreamBytes.count {
                        boxData = pendingStreamBytes
                        pendingStreamBytes = Data()
                    } else {
                        boxData = Data(pendingStreamBytes[start..<end])
                        pendingStreamBytes = Data(pendingStreamBytes[end..<pendingStreamBytes.endIndex])
                    }
                    handleTopLevelBoxLocked(boxType: span.boxType, boxData: boxData)
                case .invalid:
                    let resyncOffset: Int? = pendingStreamBytes.withUnsafeBytes { buffer in
                        IsoBmffBox.findNextKnownTopLevel(in: buffer, from: 1)
                    }
                    if let pos = resyncOffset {
                        let start = pendingStreamBytes.startIndex + pos
                        pendingStreamBytes = Data(pendingStreamBytes[start..<pendingStreamBytes.endIndex])
                        continue
                    }
                    if pendingStreamBytes.count > 7 {
                        let keepStart = pendingStreamBytes.endIndex - 7
                        pendingStreamBytes = Data(pendingStreamBytes[keepStart..<pendingStreamBytes.endIndex])
                    }
                    return
                }
            }
        }
    }

    func reconfigure(
        maxDurationSeconds: Int? = nil,
        maxRamBytes: Int? = nil,
        diskSpillEnabled: Bool? = nil
    ) {
        withLock {
            if let seconds = maxDurationSeconds {
                maxDurationMilliseconds = UInt64(max(1, seconds)) * 1_000
            }
            if let ramLimit = maxRamBytes {
                self.maxRamBytes = max(1, ramLimit)
            }
            if let spillEnabled = diskSpillEnabled, spillEnabled != self.diskSpillEnabled {
                self.diskSpillEnabled = spillEnabled
                if !spillEnabled {
                    dropSpilledFragmentsLocked()
                    spillDirectoryGuard = nil
                }
            }
            enforceLimitsLocked()
        }
    }

    func snapshotForSave(durationOverrideSeconds: Int? = nil) throws -> InstantReplaySaveSnapshot {
        try withLock {
            guard let initData = initSegment else {
                throw InstantReplayRingError.missingInitSegment
            }
            guard !fragments.isEmpty else {
                throw InstantReplayRingError.noBufferedFragments
            }

            let targetMilliseconds: UInt64
            if let overrideSeconds = durationOverrideSeconds, overrideSeconds > 0 {
                targetMilliseconds = UInt64(overrideSeconds) * 1_000
            } else {
                targetMilliseconds = maxDurationMilliseconds
            }

            var selectedCount = 0
            var accumulatedMilliseconds: UInt64 = 0
            for fragment in fragments.reversed() {
                selectedCount += 1
                let added = accumulatedMilliseconds.addingReportingOverflow(fragment.durationMilliseconds)
                accumulatedMilliseconds = added.overflow ? UInt64.max : added.partialValue
                if targetMilliseconds > 0 && accumulatedMilliseconds >= targetMilliseconds {
                    break
                }
            }

            let startIndex = fragments.count - selectedCount
            let snapshotFragments = fragments[startIndex...].map { fragment in
                SnapshotFragment(storage: fragment.storage, trackTfdts: fragment.trackTfdts)
            }
            return InstantReplaySaveSnapshot(
                initSegment: initData,
                fragments: snapshotFragments,
                timescales: metadata.timescales,
                durationMilliseconds: accumulatedMilliseconds
            )
        }
    }

    func writeSnapshot(_ snapshot: InstantReplaySaveSnapshot, to outputURL: URL) throws -> InstantReplaySavedFile {
        try snapshot.write(to: outputURL)
    }

    private func withLock<T>(_ body: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try body()
    }

    private func setInitSegmentLocked(_ data: Data) {
        var parsedMetadata = TrackMetadata()
        data.withUnsafeBytes { buffer in
            var offset = 0
            while let child = IsoBmffBox.nextChild(in: buffer, offset: offset, limit: buffer.count) {
                if child.span.boxType == IsoBmffBox.moov {
                    IsoBmffBox.parseMoovMetadata(
                        in: buffer,
                        start: offset + child.span.headerLength,
                        end: child.nextOffset,
                        into: &parsedMetadata
                    )
                }
                offset = child.nextOffset
            }
        }
        metadata = parsedMetadata
        initSegment = data
        pendingFtyp = nil
    }

    private func handleTopLevelBoxLocked(boxType: UInt32, boxData: Data) {
        switch boxType {
        case IsoBmffBox.ftyp:
            pendingFtyp = boxData
        case IsoBmffBox.moov:
            var combined = pendingFtyp ?? Data()
            pendingFtyp = nil
            combined.append(boxData)
            setInitSegmentLocked(combined)
        case IsoBmffBox.moof:
            pendingMoof = boxData
        case IsoBmffBox.mdat:
            if var moof = pendingMoof {
                pendingMoof = nil
                moof.append(boxData)
                appendFragmentLocked(moof, durationMsHint: nil)
            }
        default:
            break
        }
    }

    private func appendFragmentLocked(_ fragmentData: Data, durationMsHint: UInt64?) {
        let parsed = IsoBmffBox.parseFragmentMoof(in: fragmentData, metadata: metadata)
        let durationMs = resolveFragmentDurationLocked(parsed: parsed, durationMsHint: durationMsHint)
        let byteCount = UInt64(fragmentData.count)
        let seq = nextSequence
        nextSequence &+= 1
        fragments.append(
            ReplayFragment(
                sequence: seq,
                storage: .ram(fragmentData),
                durationMilliseconds: durationMs,
                trackTfdts: parsed.trackTfdts
            )
        )
        let addedDuration = bufferedMilliseconds.addingReportingOverflow(durationMs)
        bufferedMilliseconds = addedDuration.overflow ? UInt64.max : addedDuration.partialValue
        let addedRam = ramBytes.addingReportingOverflow(byteCount)
        ramBytes = addedRam.overflow ? UInt64.max : addedRam.partialValue
        enforceLimitsLocked()
    }

    private func resolveFragmentDurationLocked(parsed: ParsedMoof, durationMsHint: UInt64?) -> UInt64 {
        if parsed.durationMilliseconds > 0 {
            return parsed.durationMilliseconds
        }
        if let previous = fragments.last {
            var deltaMs: UInt64 = 0
            for (trackId, currentTfdt) in parsed.trackTfdts {
                guard let previousTfdt = previous.trackTfdts[trackId],
                      currentTfdt > previousTfdt,
                      let timescale = metadata.timescales[trackId] else {
                    continue
                }
                let ms = IsoBmffBox.ticksToMilliseconds(ticks: currentTfdt - previousTfdt, timescale: timescale)
                if ms > deltaMs {
                    deltaMs = ms
                }
            }
            if deltaMs > 0 {
                return deltaMs
            }
        }
        if let hint = durationMsHint, hint > 0 {
            return hint
        }
        return Self.defaultFragmentDurationMs
    }

    private func enforceLimitsLocked() {
        let (retentionMs, retentionOverflow) = maxDurationMilliseconds
            .addingReportingOverflow(Self.retentionHeadroomMs)
        let effectiveRetention = retentionOverflow ? UInt64.max : retentionMs

        while fragments.count > 1 {
            let frontDuration = fragments[0].durationMilliseconds
            let remaining = bufferedMilliseconds > frontDuration ? bufferedMilliseconds - frontDuration : 0
            if remaining >= effectiveRetention {
                popFrontFragmentLocked()
            } else {
                break
            }
        }

        let maxRam = UInt64(maxRamBytes)
        var spillFailed = false
        while ramBytes > maxRam {
            if !spillFailed && diskSpillEnabled {
                switch trySpillOldestRamFragmentLocked() {
                case .spilled:
                    continue
                case .failed:
                    spillFailed = true
                case .noneInRam:
                    return
                }
            }
            if !popFrontFragmentLocked() {
                break
            }
        }
    }

    private func trySpillOldestRamFragmentLocked() -> SpillAttempt {
        guard let index = fragments.firstIndex(where: { fragment in
            if case .ram = fragment.storage {
                return true
            }
            return false
        }) else {
            return .noneInRam
        }
        guard case .ram(let data) = fragments[index].storage else {
            return .noneInRam
        }
        guard let directoryGuard = ensureSpillDirectoryLocked() else {
            return .failed
        }
        let pid = ProcessInfo.processInfo.processIdentifier
        let sequence = fragments[index].sequence
        let fileName = String(format: "poratake-replay-%d-%llu-%06llu.m4s", pid, ringID, sequence)
        let spillURL = directoryGuard.url.appendingPathComponent(fileName, isDirectory: false)
        do {
            try data.write(to: spillURL, options: .atomic)
        } catch {
            try? FileManager.default.removeItem(at: spillURL)
            return .failed
        }

        let byteCount = data.count
        let spilledFile = SpilledFragmentFile(
            url: spillURL,
            byteCount: byteCount,
            directoryGuard: directoryGuard
        )
        fragments[index].storage = .spilled(spilledFile)
        let bytesU64 = UInt64(byteCount)
        ramBytes = ramBytes > bytesU64 ? ramBytes - bytesU64 : 0
        let addedDisk = diskBytes.addingReportingOverflow(bytesU64)
        diskBytes = addedDisk.overflow ? UInt64.max : addedDisk.partialValue
        return .spilled
    }

    private func ensureSpillDirectoryLocked() -> SpillDirectoryGuard? {
        if let existing = spillDirectoryGuard {
            return existing
        }
        spillEpoch &+= 1
        let name = ReplaySpillDirectoryName(
            pid: ProcessInfo.processInfo.processIdentifier,
            ringID: ringID,
            epoch: spillEpoch
        )
        let dirURL = spillBaseDirectory.appendingPathComponent(name.text, isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: dirURL, withIntermediateDirectories: true)
        } catch {
            return nil
        }
        let guardRef = SpillDirectoryGuard(url: dirURL)
        spillDirectoryGuard = guardRef
        return guardRef
    }

    @discardableResult
    private func popFrontFragmentLocked() -> Bool {
        guard !fragments.isEmpty else { return false }
        let removed = fragments.removeFirst()
        let dur = removed.durationMilliseconds
        bufferedMilliseconds = bufferedMilliseconds > dur ? bufferedMilliseconds - dur : 0
        let len = UInt64(removed.storage.byteCount)
        switch removed.storage {
        case .ram:
            ramBytes = ramBytes > len ? ramBytes - len : 0
        case .spilled:
            diskBytes = diskBytes > len ? diskBytes - len : 0
        }
        return true
    }

    private func dropSpilledFragmentsLocked() {
        var retained: [ReplayFragment] = []
        retained.reserveCapacity(fragments.count)
        for fragment in fragments {
            switch fragment.storage {
            case .ram:
                retained.append(fragment)
            case .spilled(let file):
                let dur = fragment.durationMilliseconds
                bufferedMilliseconds = bufferedMilliseconds > dur ? bufferedMilliseconds - dur : 0
                let len = UInt64(file.byteCount)
                diskBytes = diskBytes > len ? diskBytes - len : 0
            }
        }
        fragments = retained
    }
}
