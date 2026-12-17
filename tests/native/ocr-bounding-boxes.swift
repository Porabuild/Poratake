import AppKit
import CoreGraphics
import Darwin
import Foundation
import ImageIO

#if OCR_BOUNDING_BOXES_TEST
@main
struct OCRBoundingBoxesTests {
    static func main() throws {
        testCoordinateFlipNormalization()
        try testRecognizeReturnsTextAndBoxes()
    }

    private static func testCoordinateFlipNormalization() {
        let flipped = OCRModule.normalizedOCRBox(
            boundingBox: CGRect(x: 0.1, y: 0.7, width: 0.4, height: 0.2),
            text: "  Hello  ",
            confidence: 0.85
        )
        precondition(flipped != nil)
        precondition((flipped?["text"] as? String) == "Hello")
        precondition(abs((flipped?["x"] as? Double ?? -1) - 0.1) < 1e-6)
        precondition(abs((flipped?["y"] as? Double ?? -1) - 0.1) < 1e-6)
        precondition(abs((flipped?["width"] as? Double ?? -1) - 0.4) < 1e-6)
        precondition(abs((flipped?["height"] as? Double ?? -1) - 0.2) < 1e-6)
        precondition(abs((flipped?["confidence"] as? Double ?? -1) - 0.85) < 1e-6)

        let clamped = OCRModule.normalizedOCRBox(
            boundingBox: CGRect(x: -0.1, y: -0.1, width: 1.5, height: 1.5),
            text: "Clip",
            confidence: 1.5
        )
        precondition(clamped != nil)
        precondition(abs((clamped?["x"] as? Double ?? -1) - 0.0) < 1e-6)
        precondition(abs((clamped?["y"] as? Double ?? -1) - 0.0) < 1e-6)
        precondition(abs((clamped?["width"] as? Double ?? -1) - 1.0) < 1e-6)
        precondition(abs((clamped?["height"] as? Double ?? -1) - 1.0) < 1e-6)
        precondition(abs((clamped?["confidence"] as? Double ?? -1) - 1.0) < 1e-6)

        precondition(
            OCRModule.normalizedOCRBox(
                boundingBox: CGRect(x: 0.1, y: 0.1, width: 0.0, height: 0.2),
                text: "Empty",
                confidence: 0.9
            ) == nil
        )
        precondition(
            OCRModule.normalizedOCRBox(
                boundingBox: CGRect(x: 0.1, y: 0.1, width: 0.2, height: 0.2),
                text: "   ",
                confidence: 0.9
            ) == nil
        )
    }

    private static func testRecognizeReturnsTextAndBoxes() throws {
        let imagePath = NSTemporaryDirectory() + "poratake-ocr-boxes-\(UUID().uuidString).png"
        defer { try? FileManager.default.removeItem(atPath: imagePath) }
        try writeSampleTextImage(to: imagePath, text: "PORATAKE")

        let output = Pipe()
        let savedStdout = dup(STDOUT_FILENO)
        precondition(savedStdout >= 0)
        precondition(dup2(output.fileHandleForWriting.fileDescriptor, STDOUT_FILENO) >= 0)
        setbuf(stdout, nil)

        let ocr = OCRModule()
        ocr.handle(
            method: DaemonContract.OCR.Method.recognize.rawValue,
            params: ["imagePath": AnyCodable(imagePath)],
            requestId: "ocr-box-test"
        )

        let timer = Timer.scheduledTimer(withTimeInterval: 0.02, repeats: true) { _ in }
        defer { timer.invalidate() }

        var responseLine: String?
        let deadline = Date().addingTimeInterval(45.0)
        var captured = Data()
        let readFd = output.fileHandleForReading.fileDescriptor
        withExtendedLifetime(ocr) {
            while Date() < deadline {
                CFRunLoopRunInMode(CFRunLoopMode.defaultMode, 0.05, false)
                var descriptor = pollfd(fd: readFd, events: Int16(POLLIN), revents: 0)
                if poll(&descriptor, 1, 0) > 0 && (descriptor.revents & Int16(POLLIN)) != 0 {
                    let chunk = output.fileHandleForReading.availableData
                    if !chunk.isEmpty {
                        captured.append(chunk)
                        if let decoded = String(data: captured, encoding: .utf8),
                           decoded.contains("\n") {
                            let lines = decoded.split(separator: "\n", omittingEmptySubsequences: false)
                            if let line = lines.dropLast().first(where: { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }) {
                                responseLine = line.trimmingCharacters(in: .whitespacesAndNewlines)
                                break
                            }
                        }
                    }
                }
            }
        }

        fflush(stdout)
        _ = dup2(savedStdout, STDOUT_FILENO)
        close(savedStdout)
        try output.fileHandleForWriting.close()

        let jsonLine = responseLine ?? ""
        precondition(!jsonLine.isEmpty, "Timed out waiting for OCRModule response")
        let responseData = Data(jsonLine.utf8)
        let payload = try JSONSerialization.jsonObject(with: responseData) as? [String: Any]
        precondition((payload?["success"] as? Bool) == true, "Unexpected OCR response: \(jsonLine)")
        let result = payload?["result"] as? [String: Any]
        let text = result?["text"] as? String ?? ""
        let boxes = result?["boxes"] as? [[String: Any]] ?? []
        precondition(text.uppercased().contains("PORATAKE"), "Unexpected OCR text: \(text)")
        precondition(!boxes.isEmpty, "Expected OCR bounding boxes")
        for box in boxes {
            let x = box["x"] as? Double ?? -1
            let y = box["y"] as? Double ?? -1
            let width = box["width"] as? Double ?? -1
            let height = box["height"] as? Double ?? -1
            precondition(x >= 0.0 && x <= 1.0 && y >= 0.0 && y <= 1.0)
            precondition(width > 0.0 && x + width <= 1.000001)
            precondition(height > 0.0 && y + height <= 1.000001)
            precondition(!((box["text"] as? String ?? "").isEmpty))
        }
    }

    private static func writeSampleTextImage(to path: String, text: String) throws {
        let width = 400
        let height = 120
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        guard let context = CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            throw NSError(domain: "OCRTest", code: 1)
        }
        context.setFillColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0)
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))

        let graphicsContext = NSGraphicsContext(cgContext: context, flipped: false)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = graphicsContext
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.boldSystemFont(ofSize: 42),
            .foregroundColor: NSColor.black
        ]
        NSAttributedString(string: text, attributes: attributes).draw(at: NSPoint(x: 40, y: 36))
        NSGraphicsContext.restoreGraphicsState()

        guard let cgImage = context.makeImage(),
              let destination = CGImageDestinationCreateWithURL(
                URL(fileURLWithPath: path) as CFURL,
                "public.png" as CFString,
                1,
                nil
              ) else {
            throw NSError(domain: "OCRTest", code: 2)
        }
        CGImageDestinationAddImage(destination, cgImage, nil)
        precondition(CGImageDestinationFinalize(destination))
    }
}
#endif
