import Foundation
import Cocoa

let app = NSApplication.shared
app.setActivationPolicy(.accessory)

let router = Router()
router.register(OCRModule())
router.register(QRCodeModule())
router.register(DesktopWallpaperModule())
router.register(WindowSelectorModule())
router.register(FreezeScreenModule())
router.register(ScreenshotModule())
router.register(DesktopHelperModule())
router.register(RecordingOverlayModule())
router.register(RecordingControlModule())
router.register(TimerControlModule())
router.register(CameraPreviewModule())
router.register(MediaDevicesModule())
let printModule = PrintModule()
router.register(printModule)
router.register(ScrollCaptureModule())
if #available(macOS 12.3, *) {
    router.register(ScreenRecorderModule())
    router.register(InstantReplayModule())
}
if !router.matchesModules(DaemonContract.macOSModules) {
    fatalError("daemon modules do not match the generated contract")
}

var signalSources: [DispatchSourceSignal] = []

func setupSignalHandlers() {
    for sig in [SIGINT, SIGTERM] {
        signal(sig, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: sig, queue: DispatchQueue.global())
        source.setEventHandler {
            _exit(0)
        }
        source.resume()
        signalSources.append(source)
    }
}

func startStdinReader() {
    DispatchQueue.global(qos: .userInitiated).async {
        while let line = readLine() {
            let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty { continue }
            
            guard let request = parseRequest(trimmed) else {
                DispatchQueue.main.async {
                    sendResponse(.error(
                        id: "unknown",
                        code: "PARSE_ERROR",
                        message: "Failed to parse request"
                    ))
                }
                continue
            }

            if request.module == DaemonContract.Print.module && request.method == DaemonContract.Print.Method.image.rawValue {
                guard printModule.tryBeginPrinting() else {
                    sendResponse(.error(
                        id: request.id,
                        code: "PRINT_BUSY",
                        message: "A print dialog is already open"
                    ))
                    continue
                }
                DispatchQueue.main.async {
                    printModule.handlePreparedPrint(request: request)
                }
                continue
            }
            
            DispatchQueue.main.async {
                router.route(request)
            }
        }
        
        DispatchQueue.main.async {
            NSApp.terminate(nil)
        }
    }
}

setupSignalHandlers()
sendEvent(Event(event: "system:ready", data: ["pid": getpid()]))
startStdinReader()
app.run()
