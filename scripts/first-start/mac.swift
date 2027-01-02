// What mac.py needs of the system: the words of a picture of the screen with their places, the
// windows there, and a click. Built on the machine before Apple's tools are taken away.
import AppKit
import Vision

struct Line: Encodable { let text: String, x, y, width, height: Double }
struct Window: Encodable { let owner: String, pid: Int32, x, y, width, height: Double }
struct Seen: Encodable { let windows: [Window], lines: [Line] }

func fail(_ why: String) -> Never {
    FileHandle.standardError.write(Data("\(why)\n".utf8))
    exit(1)
}

/// The windows as large as one a person works in, from the front.
func windows() -> [Window] {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    return all.compactMap { window in
        guard window[kCGWindowLayer as String] as? Int == 0, let bounds = window[kCGWindowBounds as String] as? NSDictionary,
            let place = CGRect(dictionaryRepresentation: bounds as CFDictionary), place.width >= 200, place.height >= 80
        else { return nil }
        return Window(
            owner: window[kCGWindowOwnerName as String] as? String ?? "?", pid: window[kCGWindowOwnerPID as String] as? Int32 ?? 0,
            x: place.minX, y: place.minY, width: place.width, height: place.height)
    }
}

/// Where the program in front has its windows. All of them: one that it closed can still be listed,
/// in front of the one that is seen, as the question of Apple's installer before its licence.
func front(of windows: [Window]) -> CGRect? {
    guard let first = windows.first else { return nil }
    return windows.filter { $0.pid == first.pid }.map { CGRect(x: $0.x, y: $0.y, width: $0.width, height: $0.height) }
        .reduce(CGRect.null) { $0.union($1) }
}

/// The lines of the program in front, in points of the screen from its top left. Only its windows are
/// read, and twice as large: small letters are taken for others where the screen is not a Retina one.
func lines(in path: String, front: CGRect?) throws -> [Line] {
    let screen = CGDisplayBounds(CGMainDisplayID())
    guard let picture = NSImage(contentsOfFile: path)?.cgImage(forProposedRect: nil, context: nil, hints: nil)
    else { fail("no picture at \(path)") }
    let dots = Double(picture.width) / screen.width, larger = dots < 2 ? 2.0 : 1.0
    let part = front?.intersection(screen) ?? screen
    let cut = CGRect(x: part.minX * dots, y: part.minY * dots, width: part.width * dots, height: part.height * dots)
    guard let small = picture.cropping(to: cut),
        let canvas = CGContext(
            data: nil, width: Int(cut.width * larger), height: Int(cut.height * larger), bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
    else { fail("the windows in front could not be cut out") }
    canvas.interpolationQuality = .high
    canvas.draw(small, in: CGRect(x: 0, y: 0, width: canvas.width, height: canvas.height))
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.usesLanguageCorrection = false
    request.recognitionLanguages = ["en-US"]
    // A part of the height. By itself, all below 1/32 is left out.
    request.minimumTextHeight = 0.008
    try VNImageRequestHandler(cgImage: canvas.makeImage()!).perform([request])
    return (request.results ?? []).compactMap { found in
        guard let best = found.topCandidates(1).first else { return nil }
        let box = found.boundingBox  // Parts of the picture, from its bottom left.
        return Line(
            text: best.string, x: part.minX + box.minX * part.width, y: part.minY + (1 - box.maxY) * part.height,
            width: box.width * part.width, height: box.height * part.height)
    }
}

let given = CommandLine.arguments
switch given.count > 1 ? given[1] : "" {
case "look" where given.count == 3:
    let there = windows()
    FileHandle.standardOutput.write(try JSONEncoder().encode(Seen(windows: there, lines: try lines(in: given[2], front: front(of: there)))))
case "windows":
    FileHandle.standardOutput.write(try JSONEncoder().encode(windows()))
case "click" where given.count == 4:
    guard let x = Double(given[2]), let y = Double(given[3]) else { fail("no place") }
    for step in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
        let event = CGEvent(mouseEventSource: nil, mouseType: step, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)
        if step != .mouseMoved { event?.setIntegerValueField(.mouseEventClickState, value: 1) }
        event?.post(tap: .cghidEventTap)
        usleep(100_000)
    }
default:
    fail("look PICTURE | windows | click X Y")
}
