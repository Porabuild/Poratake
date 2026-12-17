import Vision
import Foundation
import ImageIO

class OCRModule: Module {
    let name = DaemonContract.OCR.module
    
    func handle(method: String, params: [String: AnyCodable]?, requestId: String) {
        guard let method = DaemonContract.OCR.Method(rawValue: method) else {
            respondError(id: requestId, code: "METHOD_NOT_FOUND", message: "Unknown method: \(method)")
            return
        }

        switch method {
        case .recognize:
            handleRecognize(params: params, requestId: requestId)
        }
    }
    
    private func handleRecognize(params: [String: AnyCodable]?, requestId: String) {
        guard let imagePath = params?["imagePath"]?.string() else {
            respondError(id: requestId, code: "INVALID_PARAMS", message: "Missing imagePath parameter")
            return
        }
        
        guard FileManager.default.fileExists(atPath: imagePath) else {
            respondError(id: requestId, code: "FILE_NOT_FOUND", message: "Image file not found: \(imagePath)")
            return
        }
        
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self = self else { return }
            let result = Result { try self.recognizeText(from: imagePath) }
            DispatchQueue.main.async {
                switch result {
                case .success(let recognition):
                    self.respond(id: requestId, result: [
                        "text": recognition.text,
                        "boxes": recognition.boxes
                    ])
                case .failure(let error):
                    self.respondError(id: requestId, code: "OCR_FAILED", message: error.localizedDescription)
                }
            }
        }
    }
    
    private func recognizeText(from imagePath: String) throws -> OCRRecognitionResult {
        let imageUrl = URL(fileURLWithPath: imagePath) as CFURL
        guard let source = CGImageSourceCreateWithURL(imageUrl, nil),
              let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
            throw OCRError.imageDecodeFailed
        }

        let mixedLanguage = try performRecognition(cgImage: cgImage) { request in
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = false
            request.revision = VNRecognizeTextRequestRevision3
            let languages = recognitionLanguages(for: request)
            if !languages.isEmpty {
                request.recognitionLanguages = languages
            }
        }
        if !mixedLanguage.text.isEmpty {
            return mixedLanguage
        }

        return try performRecognition(cgImage: cgImage) { request in
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = true
            request.revision = VNRecognizeTextRequestRevision3
            request.automaticallyDetectsLanguage = true
        }
    }

    private func performRecognition(
        cgImage: CGImage,
        configure: (VNRecognizeTextRequest) -> Void
    ) throws -> OCRRecognitionResult {
        var recognizedText = ""
        var recognizedBoxes: [[String: Any]] = []
        var recognitionError: Error?
        let semaphore = DispatchSemaphore(value: 0)

        let request = VNRecognizeTextRequest { request, error in
            defer { semaphore.signal() }

            if let error = error {
                recognitionError = error
                return
            }

            guard let observations = request.results as? [VNRecognizedTextObservation] else {
                return
            }

            var texts: [String] = []
            for observation in observations {
                guard let candidate = self.bestCandidate(from: observation) else {
                    continue
                }
                let trimmed = candidate.string.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !trimmed.isEmpty else {
                    continue
                }
                texts.append(trimmed)
                if let box = Self.normalizedOCRBox(
                    boundingBox: observation.boundingBox,
                    text: trimmed,
                    confidence: candidate.confidence
                ) {
                    recognizedBoxes.append(box)
                }
            }

            recognizedText = texts.joined(separator: "\n")
        }

        configure(request)

        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try handler.perform([request])
        semaphore.wait()

        if let recognitionError = recognitionError {
            throw recognitionError
        }

        return OCRRecognitionResult(
            text: recognizedText.trimmingCharacters(in: .whitespacesAndNewlines),
            boxes: recognizedBoxes
        )
    }

    static func normalizedOCRBox(boundingBox: CGRect, text: String, confidence: Float) -> [String: Any]? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              boundingBox.origin.x.isFinite,
              boundingBox.origin.y.isFinite,
              boundingBox.size.width.isFinite,
              boundingBox.size.height.isFinite,
              boundingBox.size.width > 0.0,
              boundingBox.size.height > 0.0 else {
            return nil
        }
        let left = min(max(Double(boundingBox.origin.x), 0.0), 1.0)
        let flippedTop = 1.0 - Double(boundingBox.origin.y) - Double(boundingBox.size.height)
        let flippedBottom = 1.0 - Double(boundingBox.origin.y)
        let top = min(max(flippedTop, 0.0), 1.0)
        let right = min(max(Double(boundingBox.origin.x) + Double(boundingBox.size.width), 0.0), 1.0)
        let bottom = min(max(flippedBottom, 0.0), 1.0)
        let width = right - left
        let height = bottom - top
        guard width > 0.0, height > 0.0 else {
            return nil
        }
        var payload: [String: Any] = [
            "x": left,
            "y": top,
            "width": width,
            "height": height,
            "text": trimmed
        ]
        if confidence.isFinite {
            payload["confidence"] = min(max(Double(confidence), 0.0), 1.0)
        }
        return payload
    }

    private func recognitionLanguages(for request: VNRecognizeTextRequest) -> [String] {
        let preferredLanguages = [
            "zh-Hans", "zh-Hant", "zh-HK", "zh-TW",
            "en-US", "en-GB",
            "es-ES", "es-MX",
            "hi-IN",
            "ar-SA", "ar",
            "pt-BR", "pt-PT",
            "ru-RU",
            "ja-JP",
            "de-DE",
            "fr-FR"
        ]
        let supportedLanguages = Set((try? request.supportedRecognitionLanguages()) ?? [])
        return preferredLanguages.filter { supportedLanguages.contains($0) }
    }

    private func bestCandidate(from observation: VNRecognizedTextObservation) -> VNRecognizedText? {
        let candidates = observation.topCandidates(5)
        if let cjkCandidate = candidates.first(where: { containsCJK($0.string) }) {
            return cjkCandidate
        }

        return candidates.first
    }

    private func containsCJK(_ text: String) -> Bool {
        text.unicodeScalars.contains { scalar in
            let value = scalar.value
            return (value >= 0x3400 && value <= 0x4DBF) ||
                (value >= 0x4E00 && value <= 0x9FFF) ||
                (value >= 0xF900 && value <= 0xFAFF)
        }
    }
}

private struct OCRRecognitionResult {
    let text: String
    let boxes: [[String: Any]]
}

private enum OCRError: LocalizedError {
    case imageDecodeFailed

    var errorDescription: String? {
        "Failed to decode image"
    }
}
