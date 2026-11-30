// Subpixel camera moves over settled native editor captures. No integer crop steps.
import Foundation
import CoreGraphics
import ImageIO

struct Timeline: Decodable {
    let width: Int, height: Int, fps: Int
    let duration: Double
    let features: [String: [[Double]]]
}
func image(_ path: String) -> CGImage {
    let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil)!
    return CGImageSourceCreateImageAtIndex(source, 0, nil)!
}
func smooth(_ t: Double) -> Double {
    let x = min(1, max(0, t))
    return x*x*x*(x*(x*6-15)+10)
}
func camera(_ t: Double, _ keys: [[Double]]) -> (Double, Double, Double) {
    var a = keys[0], b = keys.last!
    for i in 1..<keys.count where t <= keys[i][0] { a = keys[i-1]; b = keys[i]; break }
    let p = smooth((t-a[0]) / max(0.0001, b[0]-a[0]))
    return (exp(log(a[1])+(log(b[1])-log(a[1]))*p), a[2]+(b[2]-a[2])*p, a[3]+(b[3]-a[3])*p)
}
let args = CommandLine.arguments
let config = try JSONDecoder().decode(Timeline.self, from: Data(contentsOf: URL(fileURLWithPath: args[1])))
let feature = args[2], sourceImage = image(args[3]), destination = args[4], poster = args[5]
let after = args.count > 6 ? image(args[6]) : nil
let w = config.width, h = config.height
let iw = Double(sourceImage.width), ih = Double(sourceImage.height)
let size = w*h*4
let pixels = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 64)
defer { pixels.deallocate() }
let ctx = CGContext(data: pixels, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w*4,
                    space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue)!
ctx.interpolationQuality = .high
let process = Process(), pipe = Pipe()
process.executableURL = URL(fileURLWithPath: "/opt/homebrew/bin/ffmpeg")
process.arguments = ["-hide_banner","-loglevel","error","-f","rawvideo","-pixel_format","rgba","-video_size","\(w)x\(h)","-framerate","\(config.fps)","-i","pipe:0","-an","-c:v","libx264","-preset","fast","-crf","19","-pix_fmt","yuv420p","-movflags","+faststart","-y",destination]
process.standardInput = pipe
try process.run()
let count = Int(config.duration*Double(config.fps))
for frame in 0..<count {
    // Include both endpoints: the first and final frames have the same camera pose.
    let t = Double(frame) / Double(count-1) * config.duration
    let (zoom, x, y) = camera(t, config.features[feature]!)
    let viewW = iw/zoom, viewH = viewW*Double(h)/Double(w)
    let left = min(iw-viewW, max(0, x*iw-viewW/2))
    let top = min(ih-viewH, max(0, y*ih-viewH/2))
    let scale = Double(w)/viewW
    ctx.saveGState()
    ctx.clear(CGRect(x: 0,y: 0,width: w,height: h))
    // Source coordinates are expressed from the top; Quartz draws from the bottom.
    ctx.translateBy(x: -left*scale, y: -(ih-top-viewH)*scale)
    ctx.scaleBy(x: scale, y: scale)
    ctx.draw(sourceImage, in: CGRect(x: 0,y: 0,width: iw,height: ih))
    if let checked = after {
        // Matching native capture after the real checkbox interaction.
        precondition(checked.width == sourceImage.width && checked.height == sourceImage.height,
                     "Checkbox states must be matching native captures")
        let alpha = smooth((t-3.0)/0.22) * (1-smooth((t-10.1)/0.25))
        ctx.setAlpha(alpha)
        ctx.draw(checked, in: CGRect(x: 0,y: 0,width: iw,height: ih))
    }
    ctx.restoreGState()
    if frame == 0 {
        let dst = CGImageDestinationCreateWithURL(URL(fileURLWithPath: poster) as CFURL, "public.jpeg" as CFString, 1, nil)!
        CGImageDestinationAddImage(dst, ctx.makeImage()!, [kCGImageDestinationLossyCompressionQuality: 0.93] as CFDictionary)
        CGImageDestinationFinalize(dst)
    }
    try pipe.fileHandleForWriting.write(contentsOf: Data(bytesNoCopy: pixels, count: size, deallocator: .none))
}
try pipe.fileHandleForWriting.close()
process.waitUntilExit()
if process.terminationStatus != 0 { exit(process.terminationStatus) }
print("Rendered \(feature) at \(config.fps)fps: \(destination)")
