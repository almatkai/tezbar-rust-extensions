import AppKit
import Foundation
let source = URL(fileURLWithPath: CommandLine.arguments[1])
let destination = URL(fileURLWithPath: CommandLine.arguments[2])
try FileManager.default.createDirectory(at: destination, withIntermediateDirectories: true)
for file in try FileManager.default.contentsOfDirectory(at: source, includingPropertiesForKeys: nil).sorted(by: { $0.path < $1.path }) {
    guard file.pathExtension == "svg", let image = NSImage(contentsOf: file) else { fatalError("Cannot render \(file.lastPathComponent)") }
    let dimension = 36
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: dimension, pixelsHigh: dimension,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    let scale = 31 / max(image.size.width, image.size.height)
    let width = image.size.width * scale
    let height = image.size.height * scale
    image.draw(in: NSRect(x: (36 - width) / 2, y: (36 - height) / 2, width: width, height: height))
    NSGraphicsContext.restoreGraphicsState()
    let name = file.lastPathComponent.replacingOccurrences(of: ".fill.svg", with: ".png")
    try bitmap.representation(using: .png, properties: [:])!.write(to: destination.appendingPathComponent(name))
    print(name)
}

