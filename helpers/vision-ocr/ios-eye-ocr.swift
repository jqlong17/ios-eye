#!/usr/bin/env swift
// ios-eye-ocr: Zero-dependency macOS Vision OCR locator for `ios-eye touch tap-text`.
// Compiles standalone with `swiftc -O ios-eye-ocr.swift -o ios-eye-ocr`.
// Outputs JSON array of recognized text boxes in top-left normalized coordinates (0.0..1.0).

import AppKit
import Foundation
import Vision

struct OcrBox: Encodable {
    let text: String
    let confidence: Float
    /// Normalized center X (0.0 left .. 1.0 right)
    let nx: Double
    /// Normalized center Y (0.0 top .. 1.0 bottom)
    let ny: Double
    let nw: Double
    let nh: Double
}

func fail(_ msg: String) -> Never {
    FileHandle.standardError.write(Data("ios-eye-ocr error: \(msg)\n".utf8))
    exit(1)
}

let args = CommandLine.arguments
guard args.count >= 2 else {
    fail("usage: ios-eye-ocr <image.png>")
}

let imagePath = args[1]
guard let nsImg = NSImage(contentsOfFile: imagePath),
      let cgImg = nsImg.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
    fail("failed to load image at \(imagePath)")
}

var boxes: [OcrBox] = []
let req = VNRecognizeTextRequest { request, error in
    if let error {
        fail("Vision OCR failed: \(error.localizedDescription)")
    }
    guard let results = request.results as? [VNRecognizedTextObservation] else { return }
    for obs in results {
        guard let top = obs.topCandidates(1).first else { continue }
        let bb = obs.boundingBox
        // Vision uses bottom-left origin; convert to top-left normalized center coordinates
        let cx = Double(bb.origin.x + bb.size.width / 2.0)
        let cy = Double(1.0 - (bb.origin.y + bb.size.height / 2.0))
        boxes.append(OcrBox(
            text: top.string,
            confidence: top.confidence,
            nx: cx,
            ny: cy,
            nw: Double(bb.size.width),
            nh: Double(bb.size.height)
        ))
    }
}
req.recognitionLevel = .accurate
req.usesLanguageCorrection = true
req.recognitionLanguages = ["zh-Hans", "zh-Hant", "en-US"]

let handler = VNImageRequestHandler(cgImage: cgImg, options: [:])
do {
    try handler.perform([req])
} catch {
    fail("VNImageRequestHandler failed: \(error.localizedDescription)")
}

// Sort top-to-bottom, left-to-right for deterministic indexing
boxes.sort { a, b in
    if abs(a.ny - b.ny) > 0.015 {
        return a.ny < b.ny
    }
    return a.nx < b.nx
}

let encoder = JSONEncoder()
if let data = try? encoder.encode(boxes), let str = String(data: data, encoding: .utf8) {
    print(str)
} else {
    fail("failed to encode OCR JSON")
}
