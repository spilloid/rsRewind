import AppKit
import ScreenCaptureKit
import CoreGraphics
import CoreImage
import Metal

// This bridge only reports what macOS says. Every decision about it (which windows count, when the
// list or the session is unknown) is made in Rust, in `macos_facts.rs`, where it is unit-tested.
// Nothing here logs, and no error code carries window content.

private func json(_ value: Any) -> UnsafeMutablePointer<CChar>? {
    guard JSONSerialization.isValidJSONObject(value),
          let data = try? JSONSerialization.data(withJSONObject: value),
          let s = String(data: data, encoding: .utf8) else { return nil }
    return strdup(s)
}
@_cdecl("rs_capture_free") public func release(_ p: UnsafeMutableRawPointer?) { free(p) }
@_cdecl("rs_capture_permission") public func permission(_ request: Bool) -> Bool {
    return CGPreflightScreenCaptureAccess() || (request && CGRequestScreenCaptureAccess())
}
private struct Display {
    let id: CGDirectDisplayID
    let bounds: CGRect
    let x: Int
    let width: Int
    let height: Int
    var sx: Double { Double(width) / bounds.width }
    var sy: Double { Double(height) / bounds.height }
}
private func displays() -> [Display]? {
    var count: UInt32 = 0
    guard CGGetActiveDisplayList(0, nil, &count) == .success, count > 0 else { return nil }
    var ids = [CGDirectDisplayID](repeating: 0, count: Int(count))
    guard CGGetActiveDisplayList(count, &ids, &count) == .success else { return nil }
    // Preserve the flattened pixel coordinates used for window intersection, but construct
    // them in physical left-to-right order for both capture and window facts.
    let active = ids.prefix(Int(count)).map { ($0, CGDisplayBounds($0)) }
    guard active.allSatisfy({ $0.1.minX.isFinite && $0.1.minY.isFinite }) else { return nil }
    let ordered = active.sorted { a, b in
        a.1.minX == b.1.minX ? a.1.minY < b.1.minY : a.1.minX < b.1.minX
    }
    var x = 0
    return ordered.map { id, bounds in
        let d = Display(id: id, bounds: bounds, x: x, width: CGDisplayPixelsWide(id), height: CGDisplayPixelsHigh(id))
        x += d.width
        return d
    }
}
/// Every display has a finite, positive size in points and pixels. `Display.sx` divides by the
/// point width, and `Int(...)` of an infinite or NaN value traps, so nothing may use a display
/// before this holds.
private func geometryUsable(_ ds: [Display]) -> Bool {
    return ds.allSatisfy { d in
        d.width > 0 && d.height > 0
            && d.bounds.minX.isFinite && d.bounds.minY.isFinite
            && d.bounds.width.isFinite && d.bounds.height.isFinite
            && d.bounds.width > 0 && d.bounds.height > 0
    }
}
private func displayFact(_ d: Display, _ name: String) -> [String: Any] {
    return ["device_name": name, "x": d.x, "min_x": Double(d.bounds.minX), "min_y": Double(d.bounds.minY),
            "width_pt": Double(d.bounds.width), "height_pt": Double(d.bounds.height),
            "width_px": d.width, "height_px": d.height]
}
private func displayFacts(_ ds: [Display]) -> [[String: Any]] {
    return ds.map { displayFact($0, deviceName($0.id) ?? "") }
}
private func deviceName(_ id: CGDirectDisplayID) -> String? {
    guard let uuid = CGDisplayCreateUUIDFromDisplayID(id)?.takeRetainedValue() else { return nil }
    return "macos-" + (CFUUIDCreateString(nil, uuid) as String)
}
@_cdecl("rs_capture_monitors") public func monitors() -> UnsafeMutablePointer<CChar>? {
    guard let ds = displays() else { return nil }
    guard geometryUsable(ds) else { return json(["error": "bad-display-geometry"]) }
    var facts: [[String: Any]] = []
    for d in ds {
        guard let name = deviceName(d.id) else { return nil }
        let info: [String: Any] = [
            "device_name": name, "left": d.x, "top": 0, "width": d.width, "height": d.height,
            "dpi": Int(96 * d.sx), "primary": d.id == CGMainDisplayID()
        ]
        facts.append(["id": d.id, "info": info, "layout": displayFact(d, name)])
    }
    return json(facts)
}
private func ownerPid(_ w: [String: Any]) -> Int32? {
    guard let pid = w[kCGWindowOwnerPID as String] as? Int else { return nil }
    return Int32(exactly: pid)
}
private func boundsOf(_ w: [String: Any]) -> CGRect? {
    guard let b = w[kCGWindowBounds as String] as? [String: Any] else { return nil }
    return CGRect(dictionaryRepresentation: b as CFDictionary)
}
/// Raw facts about the displays and every on-screen window, frontmost first, or `{"error": code}`.
/// Keys are omitted when macOS does not provide them.
@_cdecl("rs_capture_windows") public func windows() -> UnsafeMutablePointer<CChar>? {
    guard CGPreflightScreenCaptureAccess() else { return json(["error": "no-permission"]) }
    guard let ds = displays() else { return json(["error": "no-displays"]) }
    guard geometryUsable(ds) else { return json(["error": "bad-display-geometry"]) }
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
        return json(["error": "list-unavailable"])
    }
    var out: [[String: Any]] = []
    out.reserveCapacity(list.count)
    for w in list {
        var f: [String: Any] = [:]
        if let pid = ownerPid(w) {
            f["pid"] = Int(pid)
            if let app = NSRunningApplication(processIdentifier: pid) {
                if let exe = app.executableURL?.lastPathComponent { f["executable"] = exe }
                f["regular"] = app.activationPolicy == .regular
            }
        }
        if let owner = w[kCGWindowOwnerName as String] as? String { f["owner_name"] = owner }
        if let title = w[kCGWindowName as String] as? String { f["title"] = title }
        if let layer = w[kCGWindowLayer as String] as? Int { f["layer"] = layer }
        // Absent when missing, unparseable or not finite: Rust then treats the list as unknown.
        if let b = boundsFacts(w) { f["bounds"] = b }
        out.append(f)
    }
    let payload: [String: Any] = ["displays": displayFacts(ds), "windows": out]
    return json(payload)
}
private func boundsFacts(_ w: [String: Any]) -> [String: Double]? {
    guard let r = boundsOf(w), r.minX.isFinite, r.minY.isFinite, r.width.isFinite, r.height.isFinite else { return nil }
    return ["x": Double(r.minX), "y": Double(r.minY), "width": Double(r.width), "height": Double(r.height)]
}
/// Raw session facts: console/login/lock state, loginwindow windows on screen, idle seconds.
@_cdecl("rs_capture_session") public func session() -> UnsafeMutablePointer<CChar>? {
    var f: [String: Any] = [:]
    if let s = CGSessionCopyCurrentDictionary() as? [String: Any] {
        f["have_session"] = true
        if let v = s[kCGSessionOnConsoleKey as String] as? Bool { f["on_console"] = v }
        if let v = s[kCGSessionLoginDoneKey as String] as? Bool { f["login_done"] = v }
        if let v = s["CGSSessionScreenIsLocked"] as? Bool { f["screen_locked"] = v }
    }
    // All layers: the lock and login UI run as loginwindow.
    if let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] {
        f["windows_listed"] = true
        var login: [[String: Any]] = []
        var anonymous: [[String: Any]] = []
        var unresolved = 0
        for w in list {
            var exe: String? = nil
            if let pid = ownerPid(w), let app = NSRunningApplication(processIdentifier: pid) {
                exe = app.executableURL?.lastPathComponent
            }
            if exe == nil { unresolved += 1 }
            let owner = w[kCGWindowOwnerName as String] as? String
            // Nothing names this window: it could be a lock screen. Rust judges its coverage.
            if (exe ?? "").isEmpty && (owner ?? "").isEmpty {
                var a: [String: Any] = [:]
                if let b = boundsFacts(w) { a["bounds"] = b }
                anonymous.append(a)
            }
            if exe == "loginwindow" || owner == "loginwindow" {
                var l: [String: Any] = [:]
                if let layer = w[kCGWindowLayer as String] as? Int { l["layer"] = layer }
                if let alpha = w[kCGWindowAlpha as String] as? Double, alpha.isFinite { l["alpha"] = alpha }
                if let r = boundsOf(w), r.width.isFinite, r.height.isFinite {
                    l["width"] = Double(r.width); l["height"] = Double(r.height)
                }
                login.append(l)
            }
        }
        f["loginwindow"] = login
        f["anonymous"] = anonymous
        f["unresolved_owners"] = unresolved
    }
    // Geometry to judge unidentified windows against; omitted (Rust then clears nothing) when
    // unusable.
    if let ds = displays(), geometryUsable(ds) { f["displays"] = displayFacts(ds) }
    if let anyInput = CGEventType(rawValue: UInt32.max) {
        let seconds = CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: anyInput)
        if seconds.isFinite && seconds >= 0 { f["idle_seconds"] = seconds }
    }
    return json(f)
}
private final class FrameResult: @unchecked Sendable {
    let lock = NSLock()
    var image: CGImage?
    var reason: Int32 = 0
    var code: Int = 0
    func set(_ i: CGImage) { lock.lock(); image = i; lock.unlock() }
    func fail(_ r: Int32, _ e: Error?) {
        lock.lock()
        reason = r
        if let e = e { code = (e as NSError).code }
        lock.unlock()
    }
    func get() -> (CGImage?, Int32, Int) { lock.lock(); defer { lock.unlock() }; return (image, reason, code) }
}

// Both paths render top row first, four premultiplied BGRA bytes per pixel. Keep the
// old Core Graphics destination color space, including for color-managed displays.
private let bgraInfo = CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue
private let outputRGB = CGColorSpaceCreateDeviceRGB()

private func drawCPU(_ image: CGImage, into pixels: UnsafeMutableRawPointer) -> Bool {
    guard let ctx = CGContext(data: pixels, width: image.width, height: image.height,
                              bitsPerComponent: 8, bytesPerRow: image.width * 4,
                              space: outputRGB, bitmapInfo: bgraInfo) else { return false }
    // Replace every pixel, including transparent areas and any partial render after a GPU error.
    ctx.setBlendMode(.copy)
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    return true
}

private func drawMetal(_ image: CGImage, into pixels: UnsafeMutableRawPointer, using context: CIContext) -> Bool {
    let target = CIRenderDestination(bitmapData: pixels, width: image.width, height: image.height,
                                     bytesPerRow: image.width * 4, format: .BGRA8)
    target.colorSpace = outputRGB
    target.alphaMode = .premultiplied
    target.isFlipped = true // Core Image's origin is the lower left. Rust expects the upper left.
    target.isDithered = false
    do {
        let task = try context.startTask(toRender: CIImage(cgImage: image), to: target)
        // Rust copies and frees this allocation immediately on return.
        _ = try task.waitUntilCompleted()
        return true
    } catch {
        return false
    }
}

// Small, asymmetric synthetic image. Test the actual driver once before committing to
// Metal. This never asks for screen access or reads the desktop.
private func pixelProbe(_ context: CIContext?) -> Bool {
    let bgra: [UInt8] = [
        0, 0, 255, 255,    0, 255, 0, 255,     255, 0, 0, 255,
        0, 0, 0, 0,        33, 65, 127, 128,   76, 167, 239, 255,
    ]
    guard let provider = CGDataProvider(data: Data(bgra) as CFData),
          let image = CGImage(width: 3, height: 2, bitsPerComponent: 8, bitsPerPixel: 32,
                              bytesPerRow: 12, space: outputRGB, bitmapInfo: CGBitmapInfo(rawValue: bgraInfo),
                              provider: provider, decode: nil, shouldInterpolate: false,
                              intent: .defaultIntent) else { return false }
    var cpu = [UInt8](repeating: 0, count: bgra.count)
    let drawn = cpu.withUnsafeMutableBytes { drawCPU(image, into: $0.baseAddress!) }
    guard drawn, cpu == bgra else { return false }
    guard let context else { return true }
    var gpu = [UInt8](repeating: 0, count: bgra.count)
    let rendered = gpu.withUnsafeMutableBytes { drawMetal(image, into: $0.baseAddress!, using: context) }
    // Allow one quantization step for the GPU color-space round trip.
    return rendered && zip(cpu, gpu).allSatisfy { abs(Int($0.0) - Int($0.1)) <= 1 }
}

private enum PixelBackend: Int32 {
    case metal = 1, noDevice = 2, forcedCPU = 3, incompatible = 4, renderFailed = 5
}

private func metalContext() -> CIContext? {
    guard let device = MTLCreateSystemDefaultDevice() else { return nil }
    return CIContext(mtlDevice: device, options: [.cacheIntermediates: false, .priorityRequestLow: true])
}

private final class PixelRenderer {
    static let shared = PixelRenderer()
    private let lock = NSLock()
    private var context: CIContext?
    private var backend: PixelBackend

    private init() {
        if ProcessInfo.processInfo.environment["RSREWIND_CAPTURE_CPU"] == "1" {
            backend = .forcedCPU
            return
        }
        guard let candidate = metalContext() else {
            backend = .noDevice
            return
        }
        guard pixelProbe(candidate) else {
            backend = .incompatible
            return
        }
        context = candidate
        backend = .metal
    }

    func draw(_ image: CGImage, into pixels: UnsafeMutableRawPointer) -> PixelBackend? {
        lock.lock()
        defer { lock.unlock() }
        if let context {
            if drawMetal(image, into: pixels, using: context) { return .metal }
            // Stop retrying a broken or removed GPU on every capture.
            self.context = nil
            backend = .renderFailed
        }
        return drawCPU(image, into: pixels) ? backend : nil
    }
}

// The native test can distinguish a runner without a Metal device from a failed GPU render.
@_cdecl("rs_capture_pixel_probe") public func probe() -> Int32 {
    guard pixelProbe(nil) else { return -1 }
    guard let context = metalContext() else { return 0 }
    return pixelProbe(context) ? 1 : -2
}

// This title is a protocol token. Keep it set before a viewer displays private transcript text.
private let protectedReplayTitle = "rsRewind — Private conversation"
private let rewindBundleID = "us.spillerstech.rsrewind"

private func isRewindApplication(_ pid: Int32) -> Bool {
    guard let owner = NSRunningApplication(processIdentifier: pid) else { return false }
    return owner.bundleIdentifier == rewindBundleID
        || owner.executableURL?.lastPathComponent.lowercased() == "rsrewind"
}

/// The display must be clear of protected windows throughout capture. Removing a window
/// from the ScreenCaptureKit filter would expose content occluded by that window.
private func replayDisplayIsClear(_ display: CGDirectDisplayID) -> Bool {
    guard let list = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID)
        as? [[String: Any]] else { return false }
    let displayBounds = CGDisplayBounds(display)
    for window in list {
        let title = window[kCGWindowName as String] as? String
        let owner = (window[kCGWindowOwnerName as String] as? String)?.lowercased()
        let identifiable = owner == "rsrewind" || ownerPid(window).map(isRewindApplication) == true
        let missingTitle = title?.isEmpty ?? true
        // A reserved title is enough even when macOS has not provided its owner.
        guard title == protectedReplayTitle || (identifiable && missingTitle) else { continue }
        guard let bounds = boundsOf(window) else { return false }
        if bounds.intersects(displayBounds) { return false }
    }
    return true
}

// Failure codes. They must equal `macos_facts::frame_reason`; a Rust test reads these lines.
private let FRAME_NO_PERMISSION: Int32 = 1
private let FRAME_OS_TOO_OLD: Int32 = 2
private let FRAME_SHAREABLE_CONTENT: Int32 = 3
private let FRAME_DISPLAY_NOT_FOUND: Int32 = 4
private let FRAME_SCREENSHOT: Int32 = 5
private let FRAME_TIMEOUT: Int32 = 6
private let FRAME_NO_IMAGE: Int32 = 7
private let FRAME_BAD_SIZE: Int32 = 8
private let FRAME_DRAW: Int32 = 9
private let FRAME_REPLAY_WINDOW: Int32 = 10
@_cdecl("rs_capture_frame") public func frame(_ id: UInt32, _ name: UnsafePointer<CChar>, _ width: UnsafeMutablePointer<UInt32>, _ height: UnsafeMutablePointer<UInt32>, _ length: UnsafeMutablePointer<Int>, _ reason: UnsafeMutablePointer<Int32>, _ osCode: UnsafeMutablePointer<Int>, _ backend: UnsafeMutablePointer<Int32>) -> UnsafeMutableRawPointer? {
    reason.pointee = 0
    osCode.pointee = 0
    guard #available(macOS 14.0, *) else { reason.pointee = FRAME_OS_TOO_OLD; return nil }
    guard CGPreflightScreenCaptureAccess() else { reason.pointee = FRAME_NO_PERMISSION; return nil }
    let expectedName = String(cString: name)
    let done = DispatchSemaphore(value: 0)
    let result = FrameResult()
    SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { content, error in
        guard let content = content else { result.fail(FRAME_SHAREABLE_CONTENT, error); done.signal(); return }
        guard let display = content.displays.first(where: { $0.displayID == id }), deviceName(id) == expectedName else { result.fail(FRAME_DISPLAY_NOT_FOUND, nil); done.signal(); return }
        let config = SCStreamConfiguration()
        config.width = CGDisplayPixelsWide(id)
        config.height = CGDisplayPixelsHigh(id)
        config.showsCursor = true
        guard replayDisplayIsClear(id) else {
            result.fail(FRAME_REPLAY_WINDOW, nil)
            done.signal()
            return
        }
        let filter = SCContentFilter(display: display, excludingWindows: [])
        // A display ID can be reassigned while ScreenCaptureKit builds the filter.
        guard deviceName(id) == expectedName else { result.fail(FRAME_DISPLAY_NOT_FOUND, nil); done.signal(); return }
        SCScreenshotManager.captureImage(contentFilter: filter, configuration: config) { image, error in
            if replayDisplayIsClear(id) {
                if let image = image { result.set(image) } else { result.fail(FRAME_SCREENSHOT, error) }
            } else {
                result.fail(FRAME_REPLAY_WINDOW, nil)
            }
            done.signal()
        }
    }
    guard done.wait(timeout: .now() + 15) == .success else { reason.pointee = FRAME_TIMEOUT; return nil }
    guard deviceName(id) == expectedName else { reason.pointee = FRAME_DISPLAY_NOT_FOUND; return nil }
    let (captured, failure, code) = result.get()
    guard let image = captured else {
        reason.pointee = failure == 0 ? FRAME_NO_IMAGE : failure
        osCode.pointee = code
        return nil
    }
    guard image.width > 0, image.height > 0, image.width <= (512 * 1024 * 1024 / 4) / image.height else {
        reason.pointee = FRAME_BAD_SIZE
        return nil
    }
    let bytes = image.width * image.height * 4
    guard let p = malloc(bytes) else { reason.pointee = FRAME_BAD_SIZE; return nil }
    // The Rust recorder runs on a long-lived thread with no AppKit event-loop autorelease pool.
    let selected = autoreleasepool { PixelRenderer.shared.draw(image, into: p) }
    guard let selected else { free(p); reason.pointee = FRAME_DRAW; return nil }
    backend.pointee = selected.rawValue
    width.pointee = UInt32(image.width); height.pointee = UInt32(image.height); length.pointee = bytes
    return p
}
