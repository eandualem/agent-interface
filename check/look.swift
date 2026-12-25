// Reads the words of a picture of the screen, with their places, and clicks at a place. It uses only
// what the system brings.
import CoreGraphics
import Foundation
import ImageIO
import Metal
import Vision

func fail(_ why: String) -> Never {
    FileHandle.standardError.write((why + "\n").data(using: .utf8)!)
    exit(1)
}

/// The window in front, in points of the screen from its top left.
func front() -> CGRect? {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    for window in all where (window[kCGWindowLayer as String] as? Int) == 0 {
        if let bounds = window[kCGWindowBounds as String] as? NSDictionary,
           let place = CGRect(dictionaryRepresentation: bounds as CFDictionary), place.width >= 200 {
            return place
        }
    }
    return nil
}

/// The part of the picture that is read, twice as large: Vision takes small letters on a screen
/// without Retina for others. With it, where that part is on the screen.
func readable(_ picture: CGImage) -> (picture: CGImage, part: CGRect) {
    let screen = CGDisplayBounds(CGMainDisplayID())
    let dots = CGFloat(picture.width) / screen.width
    let part = front()?.intersection(screen) ?? screen
    let cut = CGRect(x: part.minX * dots, y: part.minY * dots, width: part.width * dots, height: part.height * dots)
    let larger: CGFloat = dots < 2 ? 2 : 1
    guard let small = picture.cropping(to: cut),
          let canvas = CGContext(data: nil, width: Int(cut.width * larger), height: Int(cut.height * larger),
                                 bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                 bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
    else { return (picture, screen) }
    canvas.interpolationQuality = .high
    canvas.draw(small, in: CGRect(x: 0, y: 0, width: canvas.width, height: canvas.height))
    guard let large = canvas.makeImage() else { return (picture, screen) }
    return (large, part)
}

/// Each line of text in the picture, from the top, and the part of the screen it was read from.
func lines(in path: String) -> (all: [(text: VNRecognizedText, box: CGRect)], part: CGRect) {
    let file = URL(fileURLWithPath: path) as CFURL
    guard let source = CGImageSourceCreateWithURL(file, nil),
          let picture = CGImageSourceCreateImageAtIndex(source, 0, nil)
    else { fail("no picture at \(path)") }
    let (large, part) = readable(picture)
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.usesLanguageCorrection = false
    request.recognitionLanguages = ["en-US"]
    // A part of the height. What is lower is not looked for, and by itself that is all below 1/32.
    request.minimumTextHeight = 0.008
    do {
        try VNImageRequestHandler(cgImage: large, options: [:]).perform([request])
    } catch {
        fail("Vision: \(error)")
    }
    var found: [(text: VNRecognizedText, box: CGRect)] = []
    for seen in request.results ?? [] {
        if let best = seen.topCandidates(1).first {
            found.append((text: best, box: seen.boundingBox))
        }
    }
    return (found.sorted { $0.box.midY > $1.box.midY }, part)
}

/// The middle of a box, which counts from the bottom left and from 0 to 1, in points of the screen.
func place(_ box: CGRect, in part: CGRect) -> CGPoint {
    return CGPoint(x: part.minX + part.width * box.midX, y: part.minY + part.height * (1 - box.midY))
}

/// How many letters have to change to make one text of the other.
func distance(_ one: String, _ other: String) -> Int {
    let a = Array(one.lowercased()), b = Array(other.lowercased())
    var row = Array(0...b.count)
    for i in 0..<a.count {
        var before = row[0]
        row[0] = i + 1
        for j in 0..<b.count {
            let changed = before + (a[i] == b[j] ? 0 : 1)
            before = row[j + 1]
            row[j + 1] = min(changed, row[j] + 1, row[j + 1] + 1)
        }
    }
    return row[b.count]
}

func show(_ point: CGPoint) -> String {
    return "\(Int(point.x)) \(Int(point.y))"
}

func click(_ point: CGPoint) {
    let source = CGEventSource(stateID: .hidSystemState)
    let steps: [CGEventType] = [.mouseMoved, .leftMouseDown, .leftMouseUp]
    for step in steps {
        guard let event = CGEvent(mouseEventSource: source, mouseType: step,
                                  mouseCursorPosition: point, mouseButton: .left)
        else { fail("no event") }
        if step != .mouseMoved {
            event.setIntegerValueField(.mouseEventClickState, value: 1)
        }
        event.post(tap: .cghidEventTap)
        usleep(100_000)
    }
}

/// The keys of a US keyboard for what a walk types.
let keys: [Character: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12,
    "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "-": 27, "o": 31, "u": 32, "i": 34, "p": 35, "\r": 36,
    "l": 37, "j": 38, "k": 40, "n": 45, "m": 46, " ": 49, "6": 22, "7": 26, ",": 43, "\u{1b}": 53,
]
/// Those that need Shift, each on the key of another.
let shifted: [Character: CGKeyCode] = ["$": 21, "*": 28, "(": 25, ")": 29]
let modifiers: [String: (key: CGKeyCode, flag: CGEventFlags)] = [
    "cmd": (55, .maskCommand), "shift": (56, .maskShift),
]

func post(_ key: CGKeyCode, down: Bool, flags: CGEventFlags) {
    let source = CGEventSource(stateID: .hidSystemState)
    guard let event = CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: down)
    else { fail("no event") }
    event.flags = flags
    event.post(tap: .cghidEventTap)
    usleep(30_000)
}

/// One key with those held down that `held` names.
func press(_ key: CGKeyCode, held: [String]) {
    var flags: CGEventFlags = []
    for name in held {
        guard let modifier = modifiers[name] else { fail("no key \(name)") }
        flags.insert(modifier.flag)
        post(modifier.key, down: true, flags: flags)
    }
    post(key, down: true, flags: flags)
    post(key, down: false, flags: flags)
    for name in held.reversed() {
        flags.remove(modifiers[name]!.flag)
        post(modifiers[name]!.key, down: false, flags: flags)
    }
}

func press(_ text: String) {
    for letter in text {
        if let key = keys[letter] {
            press(key, held: [])
        } else if let key = shifted[letter] {
            press(key, held: ["shift"])
        } else {
            fail("no key for \(letter)")
        }
    }
}

let arguments = CommandLine.arguments
switch arguments.count > 1 ? arguments[1] : "" {
case "metal":
    let devices = MTLCopyAllDevices()
    print("Metal devices: \(devices.count)")
    for device in devices {
        print("  \(device.name), low power: \(device.isLowPower), unified memory: \(device.hasUnifiedMemory)")
    }
    if let device = MTLCreateSystemDefaultDevice() {
        print("Metal's default device: \(device.name)")
    } else {
        print("Metal's default device: none")
    }
case "allowed":
    print("may take pictures: \(CGPreflightScreenCaptureAccess()), may click: \(CGPreflightPostEventAccess())")
    let screen = CGDisplayBounds(CGMainDisplayID())
    print("screen: \(Int(screen.width)) x \(Int(screen.height)) points")
case "windows":
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    for window in all {
        let owner = window[kCGWindowOwnerName as String] as? String ?? "?"
        let layer = window[kCGWindowLayer as String] as? Int ?? -1
        let bounds = window[kCGWindowBounds as String] as? [String: Double] ?? [:]
        let size = ["Width", "Height", "X", "Y"].map { String(Int(bounds[$0] ?? 0)) }
        print("\(owner) | layer \(layer) | \(size[0]) x \(size[1]) at \(size[2]), \(size[3])")
    }
case "words" where arguments.count == 3:
    let (all, part) = lines(in: arguments[2])
    for line in all {
        print("\(show(place(line.box, in: part)))\t\(line.text.string)")
    }
case "find" where arguments.count == 4:
    // A button says just these words, read with a wrong letter in ten at most; a text may contain them.
    let words = arguments[3]
    let (all, part) = lines(in: arguments[2])
    let nearest = all.map { distance($0.text.string, words) }.min() ?? Int.max
    if nearest <= max(1, words.count / 10),
       let line = all.last(where: { distance($0.text.string, words) == nearest }) {
        print(show(place(line.box, in: part)))
        exit(0)
    }
    for line in all.reversed() {
        if let range = line.text.string.range(of: words, options: .caseInsensitive),
           let piece = try? line.text.boundingBox(for: range) {
            print(show(place(piece.boundingBox, in: part)))
            exit(0)
        }
    }
    exit(1)
case "click" where arguments.count == 4:
    guard let x = Double(arguments[2]), let y = Double(arguments[3]) else { fail("no place") }
    click(CGPoint(x: x, y: y))
case "type" where arguments.count == 3:
    press(arguments[2] + "\r")
case "letters" where arguments.count == 3:
    press(arguments[2])
case "key" where arguments.count >= 3:
    // "key cmd shift n": the last one is pressed while the others are held. "esc" for Escape.
    let last = arguments[arguments.count - 1]
    guard let key = keys[last == "esc" ? "\u{1b}" : Character(last)] else { fail("no key \(last)") }
    press(key, held: Array(arguments[2..<(arguments.count - 1)]))
case "scroll" where arguments.count == 5:
    // The wheel over a place, in points: down for a number above 0.
    guard let x = Double(arguments[2]), let y = Double(arguments[3]), let by = Int32(arguments[4]) else { fail("no place") }
    let source = CGEventSource(stateID: .hidSystemState)
    CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)?
        .post(tap: .cghidEventTap)
    usleep(100_000)
    CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 1, wheel1: -by, wheel2: 0, wheel3: 0)?
        .post(tap: .cghidEventTap)
default:
    fail("look metal | allowed | windows | words PICTURE | find PICTURE WORDS | click X Y | type LINE | letters WORD | key [cmd] [shift] KEY | scroll X Y BY")
}
