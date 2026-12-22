import Foundation

@main
struct InstantReplayRingTests {
    private struct TrackFragSpec {
        let trackId: UInt32
        let tfdtVersion: UInt8
        let tfdt: UInt64
        let tfhdDefaultDuration: UInt32?
        let trunDurations: [UInt32]?
        let sampleCount: UInt32
    }

    static func main() throws {
        try testStreamsSplitChunksExtendedBoxesAndResyncsAfterGarbage()
        try testRebasesV0AndV1TfdtsAcrossTwoTracksAndRenumbersMfhd()
        try testDurationResolutionFallbackHierarchy()
        try testRamCapAndDiskSpillWithInFlightSnapshotAndCleanup()
        try testSharedOriginKeepsOffsetOfTrackMissingFromFirstFragment()
        try testSweepRemovesOnlySpillDirectoriesOfDeadProcesses()
        try testResetRemovesSpillDirectory()
        print("Instant replay fMP4 ring buffer tests passed")
    }

    private static func appendUInt32BE(_ value: UInt32, to data: inout Data) {
        var bigEndian = value.bigEndian
        withUnsafeBytes(of: &bigEndian) { data.append(contentsOf: $0) }
    }

    private static func appendUInt64BE(_ value: UInt64, to data: inout Data) {
        var bigEndian = value.bigEndian
        withUnsafeBytes(of: &bigEndian) { data.append(contentsOf: $0) }
    }

    private static func boxU32(_ type: String, payload: Data) -> Data {
        var out = Data(capacity: 8 + payload.count)
        appendUInt32BE(UInt32(8 + payload.count), to: &out)
        out.append(contentsOf: type.utf8)
        out.append(payload)
        return out
    }

    private static func boxU64(_ type: String, payload: Data) -> Data {
        var out = Data(capacity: 16 + payload.count)
        appendUInt32BE(1, to: &out)
        out.append(contentsOf: type.utf8)
        appendUInt64BE(UInt64(16 + payload.count), to: &out)
        out.append(payload)
        return out
    }

    private static func buildFtyp() -> Data {
        var payload = Data()
        payload.append(contentsOf: "iso5".utf8)
        appendUInt32BE(0x0000_0200, to: &payload)
        payload.append(contentsOf: "iso5mp41".utf8)
        return boxU32("ftyp", payload: payload)
    }

    private static func buildTkhd(version: UInt8, trackId: UInt32) -> Data {
        var payload = Data([version, 0, 0, 3])
        switch version {
        case 0:
            appendUInt32BE(0, to: &payload)
            appendUInt32BE(0, to: &payload)
            appendUInt32BE(trackId, to: &payload)
        default:
            appendUInt64BE(0, to: &payload)
            appendUInt64BE(0, to: &payload)
            appendUInt32BE(trackId, to: &payload)
        }
        return boxU32("tkhd", payload: payload)
    }

    private static func buildMdhd(version: UInt8, timescale: UInt32) -> Data {
        var payload = Data([version, 0, 0, 0])
        switch version {
        case 0:
            appendUInt32BE(0, to: &payload)
            appendUInt32BE(0, to: &payload)
            appendUInt32BE(timescale, to: &payload)
        default:
            appendUInt64BE(0, to: &payload)
            appendUInt64BE(0, to: &payload)
            appendUInt32BE(timescale, to: &payload)
        }
        return boxU32("mdhd", payload: payload)
    }

    private static func buildTrex(trackId: UInt32, defaultSampleDuration: UInt32) -> Data {
        var payload = Data([0, 0, 0, 0])
        appendUInt32BE(trackId, to: &payload)
        appendUInt32BE(1, to: &payload)
        appendUInt32BE(defaultSampleDuration, to: &payload)
        appendUInt32BE(0, to: &payload)
        appendUInt32BE(0, to: &payload)
        return boxU32("trex", payload: payload)
    }

    private static func buildInitSegment(tracks: [(UInt8, UInt32, UInt32, UInt32?)]) -> Data {
        var moovChildren = Data()
        var mvexChildren = Data()
        for (version, trackId, timescale, defaultDuration) in tracks {
            let mdia = boxU32("mdia", payload: buildMdhd(version: version, timescale: timescale))
            var trakChildren = buildTkhd(version: version, trackId: trackId)
            trakChildren.append(mdia)
            moovChildren.append(boxU32("trak", payload: trakChildren))
            if let duration = defaultDuration {
                mvexChildren.append(buildTrex(trackId: trackId, defaultSampleDuration: duration))
            }
        }
        if !mvexChildren.isEmpty {
            moovChildren.append(boxU32("mvex", payload: mvexChildren))
        }
        var initData = buildFtyp()
        initData.append(boxU32("moov", payload: moovChildren))
        return initData
    }

    private static func buildMfhd(sequenceNumber: UInt32) -> Data {
        var payload = Data([0, 0, 0, 0])
        appendUInt32BE(sequenceNumber, to: &payload)
        return boxU32("mfhd", payload: payload)
    }

    private static func buildTfhd(trackId: UInt32, defaultDuration: UInt32?) -> Data {
        let flags: UInt32 = defaultDuration != nil ? 0x02_0008 : 0x02_0000
        var payload = Data([
            0,
            UInt8((flags >> 16) & 0xFF),
            UInt8((flags >> 8) & 0xFF),
            UInt8(flags & 0xFF),
        ])
        appendUInt32BE(trackId, to: &payload)
        if let duration = defaultDuration {
            appendUInt32BE(duration, to: &payload)
        }
        return boxU32("tfhd", payload: payload)
    }

    private static func buildTfdt(version: UInt8, decodeTime: UInt64) -> Data {
        var payload = Data([version, 0, 0, 0])
        switch version {
        case 0:
            appendUInt32BE(UInt32(truncatingIfNeeded: decodeTime), to: &payload)
        default:
            appendUInt64BE(decodeTime, to: &payload)
        }
        return boxU32("tfdt", payload: payload)
    }

    private static func buildTrun(durations: [UInt32]?, sampleCountWithoutDurations: UInt32) -> Data {
        if let durations {
            var payload = Data([0, 0x00, 0x03, 0x01])
            appendUInt32BE(UInt32(durations.count), to: &payload)
            appendUInt32BE(0, to: &payload)
            for dur in durations {
                appendUInt32BE(dur, to: &payload)
                appendUInt32BE(16, to: &payload)
            }
            return boxU32("trun", payload: payload)
        }
        var payload = Data([0, 0x00, 0x02, 0x01])
        appendUInt32BE(sampleCountWithoutDurations, to: &payload)
        appendUInt32BE(0, to: &payload)
        for _ in 0..<sampleCountWithoutDurations {
            appendUInt32BE(16, to: &payload)
        }
        return boxU32("trun", payload: payload)
    }

    private static func buildFragment(
        sequenceNumber: UInt32,
        tracks: [TrackFragSpec],
        mdatPayloadLength: Int,
        extendedMdat: Bool = false
    ) -> Data {
        var moofChildren = buildMfhd(sequenceNumber: sequenceNumber)
        for spec in tracks {
            var trafChildren = buildTfhd(trackId: spec.trackId, defaultDuration: spec.tfhdDefaultDuration)
            trafChildren.append(buildTfdt(version: spec.tfdtVersion, decodeTime: spec.tfdt))
            trafChildren.append(buildTrun(durations: spec.trunDurations, sampleCountWithoutDurations: spec.sampleCount))
            moofChildren.append(boxU32("traf", payload: trafChildren))
        }
        var fragment = boxU32("moof", payload: moofChildren)
        let mdatPayload = Data(repeating: 0xAB, count: mdatPayloadLength)
        fragment.append(extendedMdat ? boxU64("mdat", payload: mdatPayload) : boxU32("mdat", payload: mdatPayload))
        return fragment
    }

    private static func readU32(_ buffer: UnsafeRawBufferPointer, at offset: Int) -> UInt32 {
        (UInt32(buffer[offset]) << 24)
            | (UInt32(buffer[offset + 1]) << 16)
            | (UInt32(buffer[offset + 2]) << 8)
            | UInt32(buffer[offset + 3])
    }

    private static func readU64(_ buffer: UnsafeRawBufferPointer, at offset: Int) -> UInt64 {
        (UInt64(readU32(buffer, at: offset)) << 32) | UInt64(readU32(buffer, at: offset + 4))
    }

    private static func readBoxType(_ buffer: UnsafeRawBufferPointer, at offset: Int) -> String {
        let bytes = [buffer[offset], buffer[offset + 1], buffer[offset + 2], buffer[offset + 3]]
        return String(decoding: bytes, as: UTF8.self)
    }

    private static func nextBox(
        in buffer: UnsafeRawBufferPointer,
        offset: Int,
        limit: Int
    ) -> (type: String, headerLength: Int, nextOffset: Int)? {
        guard offset + 8 <= limit else { return nil }
        let size32 = readU32(buffer, at: offset)
        let type = readBoxType(buffer, at: offset + 4)
        let headerLength: Int
        let totalLength: Int
        if size32 == 1 {
            guard offset + 16 <= limit else { return nil }
            headerLength = 16
            totalLength = Int(readU64(buffer, at: offset + 8))
        } else {
            headerLength = 8
            totalLength = Int(size32)
        }
        guard totalLength >= headerLength, offset + totalLength <= limit else { return nil }
        return (type, headerLength, offset + totalLength)
    }

    private static func inspectSavedFile(_ data: Data) -> (
        topLevelTypes: [String],
        fragments: [(sequence: UInt32, tfdts: [UInt32: UInt64])]
    ) {
        var topLevelTypes: [String] = []
        var fragments: [(sequence: UInt32, tfdts: [UInt32: UInt64])] = []

        data.withUnsafeBytes { buffer in
            var offset = 0
            while let box = nextBox(in: buffer, offset: offset, limit: buffer.count) {
                topLevelTypes.append(box.type)
                if box.type == "moof" {
                    var sequence: UInt32 = 0
                    var tfdts: [UInt32: UInt64] = [:]
                    var moofOffset = offset + box.headerLength
                    while let child = nextBox(in: buffer, offset: moofOffset, limit: box.nextOffset) {
                        let childStart = moofOffset + child.headerLength
                        if child.type == "mfhd", child.nextOffset - childStart >= 8 {
                            sequence = readU32(buffer, at: childStart + 4)
                        }
                        if child.type == "traf" {
                            var trackId: UInt32 = 0
                            var trafOffset = childStart
                            while let tbox = nextBox(in: buffer, offset: trafOffset, limit: child.nextOffset) {
                                let tStart = trafOffset + tbox.headerLength
                                if tbox.type == "tfhd", tbox.nextOffset - tStart >= 8 {
                                    trackId = readU32(buffer, at: tStart + 4)
                                }
                                if tbox.type == "tfdt", tStart < tbox.nextOffset {
                                    switch buffer[tStart] {
                                    case 0 where tbox.nextOffset - tStart >= 8:
                                        tfdts[trackId] = UInt64(readU32(buffer, at: tStart + 4))
                                    case 1 where tbox.nextOffset - tStart >= 12:
                                        tfdts[trackId] = readU64(buffer, at: tStart + 4)
                                    default:
                                        break
                                    }
                                }
                                trafOffset = tbox.nextOffset
                            }
                        }
                        moofOffset = child.nextOffset
                    }
                    fragments.append((sequence, tfdts))
                }
                offset = box.nextOffset
            }
        }
        return (topLevelTypes, fragments)
    }

    private static func makeTempDir(label: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("poratake-instant-replay-test-\(label)-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private static func testStreamsSplitChunksExtendedBoxesAndResyncsAfterGarbage() throws {
        let initSegment = buildInitSegment(tracks: [(0, 1, 90_000, 1_500), (1, 2, 48_000, nil)])
        let frag1 = buildFragment(
            sequenceNumber: 1,
            tracks: [
                TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: 0, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 120),
                TrackFragSpec(trackId: 2, tfdtVersion: 1, tfdt: 0, tfhdDefaultDuration: 1_024, trunDurations: nil, sampleCount: 94),
            ],
            mdatPayloadLength: 64,
            extendedMdat: true
        )
        let frag2 = buildFragment(
            sequenceNumber: 2,
            tracks: [
                TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: 180_000, tfhdDefaultDuration: nil, trunDurations: [90_000, 90_000], sampleCount: 2),
                TrackFragSpec(trackId: 2, tfdtVersion: 1, tfdt: 96_000, tfhdDefaultDuration: nil, trunDurations: [48_000, 48_000], sampleCount: 2),
            ],
            mdatPayloadLength: 64
        )

        var stream = Data()
        stream.append(initSegment)
        stream.append(boxU32("styp", payload: Data("msdh".utf8)))
        stream.append(boxU32("free", payload: Data(repeating: 0, count: 12)))
        stream.append(frag1)
        stream.append(Data([0x00, 0x00, 0x00, 0x03, 0xFF, 0x01, 0x02, 0x03, 0xDE, 0xAD]))
        stream.append(frag2)
        stream.append(boxU32("mfra", payload: Data(repeating: 0, count: 8)))

        for chunkSize in [1, 7, stream.count] {
            let ring = InstantReplayRingBuffer(maxDurationSeconds: 30, maxRamBytes: 1024 * 1024, diskSpillEnabled: false)
            var index = 0
            while index < stream.count {
                let end = min(index + chunkSize, stream.count)
                ring.pushStreamBytes(Data(stream[index..<end]))
                index = end
            }
            let stats = ring.stats
            precondition(stats.hasInit)
            precondition(stats.fragmentCount == 2)
            precondition(stats.bufferedMilliseconds == 4_005)
            precondition(stats.diskBytes == 0)
            precondition(stats.ramBytes > 0)
        }
    }

    private static func testRebasesV0AndV1TfdtsAcrossTwoTracksAndRenumbersMfhd() throws {
        let initSegment = buildInitSegment(tracks: [(0, 1, 600, 600), (1, 2, 48_000, 48_000)])
        let ring = InstantReplayRingBuffer(maxDurationSeconds: 6, maxRamBytes: 1024 * 1024, diskSpillEnabled: false)
        ring.setInitSegment(initSegment)

        let baseV0: UInt64 = 62_500_000
        let baseV1: UInt64 = 5_000_000_480
        for index in UInt64(0)..<6 {
            var segment = boxU32("styp", payload: Data("msdh".utf8))
            segment.append(boxU32("sidx", payload: Data(repeating: 0, count: 16)))
            segment.append(boxU32("free", payload: Data(repeating: 0, count: 8)))
            segment.append(boxU32("skip", payload: Data(repeating: 0, count: 8)))
            segment.append(buildFragment(
                sequenceNumber: UInt32(index + 10),
                tracks: [
                    TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: baseV0 + index * 1_200, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 2),
                    TrackFragSpec(trackId: 2, tfdtVersion: 1, tfdt: baseV1 + index * 96_000, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 2),
                ],
                mdatPayloadLength: 48
            ))
            ring.pushFragment(segment)
        }

        precondition(ring.stats.fragmentCount == 4)
        precondition(ring.stats.bufferedMilliseconds == 8_000)

        let snapshot = try ring.snapshotForSave(durationOverrideSeconds: 6)
        precondition(snapshot.fragmentCount == 3)
        precondition(snapshot.durationMilliseconds == 6_000)

        let tempDir = try makeTempDir(label: "save")
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let outputURL = tempDir.appendingPathComponent("nested", isDirectory: true).appendingPathComponent("clip.mp4")

        let saved = try ring.writeSnapshot(snapshot, to: outputURL)
        precondition(saved.fragmentCount == 3)
        precondition(saved.durationMilliseconds == 6_000)

        let fileData = try Data(contentsOf: outputURL)
        precondition(saved.bytesWritten == UInt64(fileData.count))
        let inspected = inspectSavedFile(fileData)
        precondition(inspected.topLevelTypes == ["ftyp", "moov", "moof", "mdat", "moof", "mdat", "moof", "mdat"])
        precondition(inspected.fragments.count == 3)
        precondition(inspected.fragments[0].sequence == 1)
        precondition(inspected.fragments[1].sequence == 2)
        precondition(inspected.fragments[2].sequence == 3)
        precondition(inspected.fragments[0].tfdts[1] == 0)
        precondition(inspected.fragments[1].tfdts[1] == 1_200)
        precondition(inspected.fragments[2].tfdts[1] == 2_400)
        precondition(inspected.fragments[0].tfdts[2] == 480)
        precondition(inspected.fragments[1].tfdts[2] == 96_480)
        precondition(inspected.fragments[2].tfdts[2] == 192_480)

        let overwriteSaved = try snapshot.write(to: outputURL)
        precondition(overwriteSaved == saved)
        let directoryEntries = try FileManager.default.contentsOfDirectory(atPath: outputURL.deletingLastPathComponent().path)
        precondition(directoryEntries == ["clip.mp4"])
    }

    private static func testSharedOriginKeepsOffsetOfTrackMissingFromFirstFragment() throws {
        let ring = InstantReplayRingBuffer(maxDurationSeconds: 30, maxRamBytes: 1024 * 1024)
        ring.setInitSegment(buildInitSegment(tracks: [(0, 1, 90_000, 90_000), (0, 2, 48_000, 48_000)]))
        ring.pushFragment(buildFragment(
            sequenceNumber: 1,
            tracks: [
                TrackFragSpec(trackId: 2, tfdtVersion: 0, tfdt: 480_000, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 2),
            ],
            mdatPayloadLength: 32
        ))
        ring.pushFragment(buildFragment(
            sequenceNumber: 2,
            tracks: [
                TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: 945_000, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 2),
                TrackFragSpec(trackId: 2, tfdtVersion: 0, tfdt: 576_000, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 2),
            ],
            mdatPayloadLength: 32
        ))

        let tempDir = try makeTempDir(label: "origin")
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let outputURL = tempDir.appendingPathComponent("clip.mp4")
        _ = try ring.snapshotForSave().write(to: outputURL)
        let fragments = inspectSavedFile(try Data(contentsOf: outputURL)).fragments
        precondition(fragments.map(\.tfdts) == [[2: 0], [1: 45_000, 2: 96_000]])
    }

    private static func exitedProcessID() throws -> pid_t {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/true")
        try process.run()
        process.waitUntilExit()
        return process.processIdentifier
    }

    private static func testSweepRemovesOnlySpillDirectoriesOfDeadProcesses() throws {
        let base = try makeTempDir(label: "sweep")
        defer { try? FileManager.default.removeItem(at: base) }
        let dead = try exitedProcessID()
        let orphan = ReplaySpillDirectoryName(pid: dead, ringID: 3, epoch: 1).text
        let kept = [
            ReplaySpillDirectoryName(pid: getpid(), ringID: 1, epoch: 1).text,
            ReplaySpillDirectoryName(pid: 1, ringID: 1, epoch: 1).text,
            "poratake-replay-\(dead)",
            "poratake-replay-\(dead)-1",
            "poratake-replay-\(dead)-1-1-1",
            "poratake-replay-\(dead)-1-x",
            "poratake-replay-0-1-1",
            "poratake-replay--\(dead)-1-1",
            "poratake-replay-+\(dead)-1-1",
            "other-replay-xx-\(dead)-1-1",
            "poratake_replay-\(dead)-1-1",
        ]
        for name in kept + [orphan] {
            let directory = base.appendingPathComponent(name, isDirectory: true)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try Data([1]).write(to: directory.appendingPathComponent("segment.m4s"))
        }
        let file = ReplaySpillDirectoryName(pid: dead, ringID: 9, epoch: 9).text
        try Data([1]).write(to: base.appendingPathComponent(file))

        ReplaySpillDirectoryName.removeOrphans(in: base)

        let remaining = try FileManager.default.contentsOfDirectory(atPath: base.path)
        precondition(Set(remaining) == Set(kept + [file]), "Unexpected sweep result: \(remaining)")
    }

    private static func testResetRemovesSpillDirectory() throws {
        let base = try makeTempDir(label: "reset")
        defer { try? FileManager.default.removeItem(at: base) }
        let ring = InstantReplayRingBuffer(
            maxDurationSeconds: 20,
            maxRamBytes: 1,
            diskSpillEnabled: true,
            spillBaseDirectory: base
        )
        ring.setInitSegment(buildInitSegment(tracks: [(0, 1, 90_000, 90_000)]))
        ring.pushFragment(buildFragment(
            sequenceNumber: 1,
            tracks: [TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: 0, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 2)],
            mdatPayloadLength: 32
        ))
        guard let directory = ring.activeSpillDirectoryURL else { fatalError("Expected active spill directory") }
        precondition(ReplaySpillDirectoryName(parsing: directory.lastPathComponent)?.pid == getpid())
        ring.reset()
        let remaining = try FileManager.default.contentsOfDirectory(atPath: base.path)
        precondition(remaining.isEmpty)
    }

    private static func testDurationResolutionFallbackHierarchy() throws {
        let initSegment = buildInitSegment(tracks: [(0, 1, 1_000, nil)])
        let ring = InstantReplayRingBuffer(maxDurationSeconds: 30, maxRamBytes: 1024 * 1024, diskSpillEnabled: false)
        ring.setInitSegment(initSegment)

        let f1 = buildFragment(
            sequenceNumber: 1,
            tracks: [TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: 1_000, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 30)],
            mdatPayloadLength: 32
        )
        ring.pushFragment(f1, durationMsHint: 1_500)
        precondition(ring.stats.bufferedMilliseconds == 1_500)

        let f2 = buildFragment(
            sequenceNumber: 2,
            tracks: [TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: 3_500, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 30)],
            mdatPayloadLength: 32
        )
        ring.pushFragment(f2, durationMsHint: 999)
        precondition(ring.stats.bufferedMilliseconds == 4_000)

        let f3 = buildFragment(
            sequenceNumber: 3,
            tracks: [TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: 3_500, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 30)],
            mdatPayloadLength: 32
        )
        ring.pushFragment(f3, durationMsHint: nil)
        precondition(ring.stats.bufferedMilliseconds == 6_000)
    }

    private static func testRamCapAndDiskSpillWithInFlightSnapshotAndCleanup() throws {
        let initSegment = buildInitSegment(tracks: [(0, 1, 90_000, 90_000)])
        func makeFrag(_ seq: UInt32) -> Data {
            buildFragment(
                sequenceNumber: seq,
                tracks: [TrackFragSpec(trackId: 1, tfdtVersion: 0, tfdt: UInt64(seq) * 180_000, tfhdDefaultDuration: nil, trunDurations: nil, sampleCount: 2)],
                mdatPayloadLength: 1_024
            )
        }
        let fragSize = makeFrag(1).count

        let ramOnly = InstantReplayRingBuffer(maxDurationSeconds: 60, maxRamBytes: fragSize * 2, diskSpillEnabled: false)
        ramOnly.setInitSegment(initSegment)
        for seq in UInt32(1)...5 {
            ramOnly.pushFragment(makeFrag(seq))
        }
        let ramStats = ramOnly.stats
        precondition(ramStats.fragmentCount == 2)
        precondition(ramStats.ramBytes == UInt64(fragSize * 2))
        precondition(ramStats.diskBytes == 0)

        let spillBase = try makeTempDir(label: "spill-base")
        defer { try? FileManager.default.removeItem(at: spillBase) }
        let outputDir = try makeTempDir(label: "spill-out")
        defer { try? FileManager.default.removeItem(at: outputDir) }

        var observedSpillDir: URL?
        var ring: InstantReplayRingBuffer? = InstantReplayRingBuffer(
            maxDurationSeconds: 6,
            maxRamBytes: fragSize * 2,
            diskSpillEnabled: true,
            spillBaseDirectory: spillBase
        )
        ring?.setInitSegment(initSegment)
        for seq in UInt32(1)...4 {
            ring?.pushFragment(makeFrag(seq))
        }

        let spillStats = ring!.stats
        precondition(spillStats.fragmentCount == 4)
        precondition(spillStats.ramBytes == UInt64(fragSize * 2))
        precondition(spillStats.diskBytes == UInt64(fragSize * 2))
        guard let spillDir = ring?.activeSpillDirectoryURL else {
            fatalError("Expected active spill directory")
        }
        observedSpillDir = spillDir
        let initialFiles = try FileManager.default.contentsOfDirectory(atPath: spillDir.path)
        precondition(initialFiles.filter { $0.hasSuffix(".m4s") }.count == 2)

        var inFlightSnapshot: InstantReplaySaveSnapshot? = try ring!.snapshotForSave(durationOverrideSeconds: nil)
        ring?.pushFragment(makeFrag(5))
        ring?.pushFragment(makeFrag(6))
        precondition(ring!.stats.fragmentCount == 4)

        let spilledOutput = outputDir.appendingPathComponent("spilled.mp4")
        let saved = try inFlightSnapshot!.write(to: spilledOutput)
        precondition(saved.fragmentCount == 3)
        let savedBytes = try Data(contentsOf: spilledOutput)
        let parsed = inspectSavedFile(savedBytes)
        precondition(parsed.fragments.count == 3)
        precondition(parsed.fragments[0].tfdts[1] == 0)
        precondition(parsed.fragments[1].tfdts[1] == 180_000)
        precondition(parsed.fragments[2].tfdts[1] == 360_000)
        inFlightSnapshot = nil

        let afterReleaseFiles = try FileManager.default.contentsOfDirectory(atPath: spillDir.path)
        precondition(afterReleaseFiles.filter { $0.hasSuffix(".m4s") }.count == 2)

        ring?.reconfigure(maxDurationSeconds: 4, maxRamBytes: fragSize * 2, diskSpillEnabled: true)
        precondition(ring!.stats.fragmentCount == 3)
        precondition(ring!.stats.diskBytes == UInt64(fragSize))

        ring?.reconfigure(maxDurationSeconds: 4, maxRamBytes: fragSize, diskSpillEnabled: false)
        precondition(ring!.stats.fragmentCount == 1)
        precondition(ring!.stats.ramBytes == UInt64(fragSize))
        precondition(ring!.stats.diskBytes == 0)
        precondition(!FileManager.default.fileExists(atPath: spillDir.path))
        ring = nil
        precondition(observedSpillDir.map { !FileManager.default.fileExists(atPath: $0.path) } == true)

        var deinitSpillDir: URL?
        var deinitRing: InstantReplayRingBuffer? = InstantReplayRingBuffer(
            maxDurationSeconds: 20,
            maxRamBytes: fragSize,
            diskSpillEnabled: true,
            spillBaseDirectory: spillBase
        )
        deinitRing?.setInitSegment(initSegment)
        deinitRing?.pushFragment(makeFrag(1))
        deinitRing?.pushFragment(makeFrag(2))
        deinitSpillDir = deinitRing?.activeSpillDirectoryURL
        precondition(deinitSpillDir.map { FileManager.default.fileExists(atPath: $0.path) } == true)
        deinitRing = nil
        precondition(deinitSpillDir.map { !FileManager.default.fileExists(atPath: $0.path) } == true)
    }
}
