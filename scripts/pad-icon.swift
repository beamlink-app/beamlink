// pad-icon.swift — turns full-bleed square artwork into a macOS app icon.
//
// macOS icons sit on a 1024 grid: the body is an 824x824 rounded rectangle
// (corner radius ~185) centered with 100 px of transparent margin and a soft
// shadow. Full-bleed artwork (like the Android Play Store icon) otherwise
// looks bigger than every other app in the Dock.
//
// usage: swift scripts/pad-icon.swift <source.png> <out-1024.png>

import AppKit

let arguments = CommandLine.arguments
guard arguments.count == 3, let source = NSImage(contentsOfFile: arguments[1]) else {
    FileHandle.standardError.write(Data("usage: pad-icon.swift <source.png> <out.png>\n".utf8))
    exit(1)
}

let canvas = 1024
let body = NSRect(x: 100, y: 100, width: 824, height: 824)
let radius: CGFloat = 185

guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: canvas, pixelsHigh: canvas,
                                 bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                 colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
      let context = NSGraphicsContext(bitmapImageRep: rep)
else { exit(1) }

NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = context
let path = NSBezierPath(roundedRect: body, xRadius: radius, yRadius: radius)

// Drop shadow under the body, as the system icons have.
NSGraphicsContext.saveGraphicsState()
let shadow = NSShadow()
shadow.shadowColor = NSColor.black.withAlphaComponent(0.28)
shadow.shadowBlurRadius = 18
shadow.shadowOffset = NSSize(width: 0, height: -8)
shadow.set()
NSColor.white.setFill()
path.fill()
NSGraphicsContext.restoreGraphicsState()

// Artwork clipped to the body.
NSGraphicsContext.saveGraphicsState()
path.addClip()
source.draw(in: body, from: .zero, operation: .sourceOver, fraction: 1)
NSGraphicsContext.restoreGraphicsState()

// Hairline edge so a white icon still reads on a white Dock.
NSColor.black.withAlphaComponent(0.08).setStroke()
path.lineWidth = 2
path.stroke()
NSGraphicsContext.restoreGraphicsState()

guard let png = rep.representation(using: .png, properties: [:]) else { exit(1) }
try png.write(to: URL(fileURLWithPath: arguments[2]))
