import AppKit
import CoreGraphics
import Foundation

// Renders a crisp 1024x1024 Twister app icon (obsidian studio backdrop + glowing indigo-cyan vortex + play core)
let size = 1024
let outPath = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "twister-icon-1024.png"

let colorSpace = CGColorSpaceCreateDeviceRGB()
guard let ctx = CGContext(
    data: nil,
    width: size,
    height: size,
    bitsPerComponent: 8,
    bytesPerRow: size * 4,
    space: colorSpace,
    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
) else {
    fatalError("Failed to create CGContext")
}

ctx.setAllowsAntialiasing(true)
ctx.setShouldAntialias(true)
let rect = CGRect(x: 0, y: 0, width: size, height: size)

// 1. Deep Obsidian-Indigo Studio Background
let bgColors = [
    CGColor(red: 0.11, green: 0.14, blue: 0.26, alpha: 1.0),
    CGColor(red: 0.05, green: 0.07, blue: 0.13, alpha: 1.0),
    CGColor(red: 0.03, green: 0.04, blue: 0.08, alpha: 1.0),
] as CFArray
let bgGrad = CGGradient(colorsSpace: colorSpace, colors: bgColors, locations: [0.0, 0.55, 1.0])!
ctx.drawRadialGradient(
    bgGrad,
    startCenter: CGPoint(x: 340, y: 740),
    startRadius: 40,
    endCenter: CGPoint(x: 512, y: 512),
    endRadius: 780,
    options: [.drawsBeforeStartLocation, .drawsAfterEndLocation]
)

// Subtle ambient cyan/indigo bloom behind emblem
let bloomColors = [
    CGColor(red: 0.39, green: 0.40, blue: 0.95, alpha: 0.34),
    CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 0.12),
    CGColor(red: 0.0, green: 0.0, blue: 0.0, alpha: 0.0),
] as CFArray
let bloomGrad = CGGradient(colorsSpace: colorSpace, colors: bloomColors, locations: [0.0, 0.5, 1.0])!
ctx.drawRadialGradient(
    bloomGrad,
    startCenter: CGPoint(x: 512, y: 512),
    startRadius: 30,
    endCenter: CGPoint(x: 512, y: 512),
    endRadius: 440,
    options: []
)

// Subtle inner frosted ring frame
ctx.saveGState()
let ringPath = CGPath(ellipseIn: CGRect(x: 136, y: 136, width: 752, height: 752), transform: nil)
ctx.addPath(ringPath)
ctx.setStrokeColor(CGColor(red: 1, green: 1, blue: 1, alpha: 0.07))
ctx.setLineWidth(6)
ctx.strokePath()
ctx.restoreGState()

// Helper to stroke a gradient arc with soft glow
func drawVortexArc(startAngle: CGFloat, endAngle: CGFloat, radius: CGFloat, lineWidth: CGFloat, colors: [CGColor], glowColor: CGColor) {
    ctx.saveGState()
    let arcPath = CGMutablePath()
    arcPath.addArc(center: CGPoint(x: 512, y: 512), radius: radius, startAngle: startAngle, endAngle: endAngle, clockwise: false)

    // Soft outer glow
    ctx.setShadow(offset: .zero, blur: 34, color: glowColor)
    ctx.addPath(arcPath)
    ctx.setLineWidth(lineWidth)
    ctx.setLineCap(.round)
    ctx.replacePathWithStrokedPath()
    ctx.clip()

    let grad = CGGradient(colorsSpace: colorSpace, colors: colors as CFArray, locations: [0.0, 0.5, 1.0])!
    ctx.drawLinearGradient(
        grad,
        start: CGPoint(x: 180, y: 840),
        end: CGPoint(x: 840, y: 180),
        options: [.drawsBeforeStartLocation, .drawsAfterEndLocation]
    )
    ctx.restoreGState()
}

// 2. Outer Twister Dual Vortex Arcs
drawVortexArc(
    startAngle: -0.35,
    endAngle: 2.35,
    radius: 308,
    lineWidth: 74,
    colors: [
        CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 1.0),
        CGColor(red: 0.39, green: 0.40, blue: 0.95, alpha: 1.0),
        CGColor(red: 0.55, green: 0.36, blue: 0.96, alpha: 1.0),
    ],
    glowColor: CGColor(red: 0.39, green: 0.40, blue: 0.95, alpha: 0.55)
)

drawVortexArc(
    startAngle: CGFloat.pi - 0.35,
    endAngle: CGFloat.pi + 2.35,
    radius: 308,
    lineWidth: 74,
    colors: [
        CGColor(red: 0.55, green: 0.36, blue: 0.96, alpha: 0.85),
        CGColor(red: 0.39, green: 0.40, blue: 0.95, alpha: 0.92),
        CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 1.0),
    ],
    glowColor: CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 0.45)
)

// Inner broadcast wave accent arcs
drawVortexArc(
    startAngle: 0.45,
    endAngle: 2.15,
    radius: 215,
    lineWidth: 28,
    colors: [
        CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 0.85),
        CGColor(red: 0.65, green: 0.70, blue: 0.99, alpha: 0.9),
        CGColor(red: 0.39, green: 0.40, blue: 0.95, alpha: 0.75),
    ],
    glowColor: CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 0.35)
)

drawVortexArc(
    startAngle: CGFloat.pi + 0.45,
    endAngle: CGFloat.pi + 2.15,
    radius: 215,
    lineWidth: 28,
    colors: [
        CGColor(red: 0.65, green: 0.70, blue: 0.99, alpha: 0.75),
        CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 0.9),
        CGColor(red: 0.39, green: 0.40, blue: 0.95, alpha: 0.8),
    ],
    glowColor: CGColor(red: 0.39, green: 0.40, blue: 0.95, alpha: 0.35)
)

// 3. Central Luminous Broadcast Play Triangle (rounded vertices)
ctx.saveGState()
let tri = CGMutablePath()
let p1 = CGPoint(x: 444, y: 636)
let p2 = CGPoint(x: 644, y: 512)
let p3 = CGPoint(x: 444, y: 388)
let r: CGFloat = 26
tri.move(to: CGPoint(x: (p1.x + p3.x) / 2, y: (p1.y + p3.y) / 2))
tri.addArc(tangent1End: p1, tangent2End: p2, radius: r)
tri.addArc(tangent1End: p2, tangent2End: p3, radius: r)
tri.addArc(tangent1End: p3, tangent2End: p1, radius: r)
tri.closeSubpath()

ctx.setShadow(offset: CGSize(width: 0, height: -4), blur: 28, color: CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 0.65))
ctx.addPath(tri)
ctx.clip()

let playColors = [
    CGColor(red: 0.95, green: 0.98, blue: 1.0, alpha: 1.0),
    CGColor(red: 0.65, green: 0.85, blue: 1.0, alpha: 1.0),
    CGColor(red: 0.13, green: 0.83, blue: 0.93, alpha: 1.0),
] as CFArray
let playGrad = CGGradient(colorsSpace: colorSpace, colors: playColors, locations: [0.0, 0.5, 1.0])!
ctx.drawLinearGradient(
    playGrad,
    start: CGPoint(x: 430, y: 650),
    end: CGPoint(x: 650, y: 380),
    options: [.drawsBeforeStartLocation, .drawsAfterEndLocation]
)
ctx.restoreGState()

// Subtle top specular highlight overlay
ctx.saveGState()
let topColors = [
    CGColor(red: 1, green: 1, blue: 1, alpha: 0.11),
    CGColor(red: 1, green: 1, blue: 1, alpha: 0.0),
] as CFArray
let topGrad = CGGradient(colorsSpace: colorSpace, colors: topColors, locations: [0.0, 1.0])!
ctx.drawLinearGradient(topGrad, start: CGPoint(x: 512, y: 1024), end: CGPoint(x: 512, y: 580), options: [])
ctx.restoreGState()

guard let cgImage = ctx.makeImage() else {
    fatalError("Failed to render CGImage")
}
let rep = NSBitmapImageRep(cgImage: cgImage)
guard let pngData = rep.representation(using: .png, properties: [:]) else {
    fatalError("Failed to encode PNG")
}
try pngData.write(to: URL(fileURLWithPath: outPath))
print("Generated crisp 1024x1024 Twister icon at \(outPath) (\(pngData.count) bytes)")
