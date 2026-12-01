import Foundation
import CoreGraphics
import CoreText
import ImageIO

let root = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/private/tmp/canvas-bezier-demo/output"
func load(_ filename: String) throws -> [[String:Any]] {
    let json = try JSONSerialization.jsonObject(with: Data(contentsOf:URL(fileURLWithPath:root+"/"+filename))) as! [String:Any]
    return json["rates"] as! [[String:Any]]
}
let tight = try load("replay.json"), relaxed = try load("relaxed.json")
let width=1920, height=1080, fps=60
let pixels = UnsafeMutableRawPointer.allocate(byteCount:width*height*4,alignment:64)
defer {pixels.deallocate()}
let ctx = CGContext(data:pixels,width:width,height:height,bitsPerComponent:8,bytesPerRow:width*4,space:CGColorSpaceCreateDeviceRGB(),bitmapInfo:CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue)!
func color(_ hex: Int, _ alpha: CGFloat = 1) -> CGColor { CGColor(red: CGFloat((hex>>16)&255)/255, green: CGFloat((hex>>8)&255)/255, blue: CGFloat(hex&255)/255, alpha: alpha) }
func text(_ string: String, _ x: CGFloat, _ y: CGFloat, _ size: CGFloat, _ hex: Int, bold: Bool = false) {
    ctx.saveGState(); defer {ctx.restoreGState()}
    let font = CTFontCreateWithName((bold ? "HelveticaNeue-Medium" : "HelveticaNeue") as CFString, size, nil)
    let attrs = [kCTFontAttributeName:font, kCTForegroundColorAttributeName:color(hex)] as CFDictionary
    let line = CTLineCreateWithAttributedString(CFAttributedStringCreate(nil, string as CFString, attrs)!)
    ctx.translateBy(x:x, y:y+size);ctx.scaleBy(x:1,y:-1);ctx.textPosition = .zero;CTLineDraw(line,ctx)
}
func point(_ item: Any) -> CGPoint { let a = item as! [Double]; return CGPoint(x:a[0],y:a[1]) }
func curves(_ segments: [[String:Any]], _ ink: Int, _ dots: Bool, _ zoom: CGFloat) {
    guard !segments.isEmpty else {return}
    ctx.beginPath();ctx.move(to:point(segments[0]["a"]!))
    for s in segments {
        if let c1 = s["c1"] as? [Double], let c2 = s["c2"] as? [Double] {
            ctx.addCurve(to: point(s["b"]!), control1: point(c1), control2: point(c2))
        } else { ctx.addLine(to:point(s["b"]!)) }
    }
    ctx.setStrokeColor(color(ink));ctx.setLineWidth(1.5);ctx.setLineCap(.round);ctx.setLineJoin(.round);ctx.strokePath()
    if dots {
        let anchors = [point(segments[0]["a"]!)] + segments.map {point($0["b"]!)}
        for p in anchors {
            let r: CGFloat = 3.3/zoom
            ctx.setFillColor(color(0xffffff));ctx.setStrokeColor(color(ink));ctx.setLineWidth(1.3/zoom)
            ctx.addEllipse(in:CGRect(x:p.x-r,y:p.y-r,width:r*2,height:r*2));ctx.drawPath(using:.fillStroke)
        }
    }
}
let process=Process();process.executableURL=URL(fileURLWithPath:"/opt/homebrew/bin/ffmpeg")
process.arguments=["-y","-loglevel","error","-f","rawvideo","-pixel_format","rgba","-video_size","\(width)x\(height)","-framerate","60","-i","pipe:0","-an","-c:v","libx264","-preset","fast","-crf","18","-pix_fmt","yuv420p","-movflags","+faststart",root+"/catmull-vs-bezier.mp4"]
let pipe=Pipe();process.standardInput=pipe;try process.run()
for frame in 0..<15*fps {
    let t=Double(frame)/Double(fps), zoomed=t>=9
    ctx.saveGState();ctx.translateBy(x:0,y:CGFloat(height));ctx.scaleBy(x:1,y:-1)
    ctx.setFillColor(color(0xf4f3ef));ctx.fill(CGRect(x:0,y:0,width:width,height:height))
    text("SVG pen: Catmull–Rom vs Bézier fitting",40,27,36,0x17252b,bold:true)
    text("Same motion and noise · 30 Hz and 240 Hz input · 60 fps playback",40,76,20,0x657077)
    text(zoomed ? "6× DETAIL · retained anchors" : "0.8× OVERVIEW · live stroke construction",40,116,17,0x17252b,bold:true)
    text("Point-reduction tolerance and fitting error are different controls; both fitter settings are shown.",690,116,17,0x657077)
    for row in 0..<2 {
        for col in 0..<3 {
            let rate=(col==2 ? relaxed:tight)[row]
            let hz=rate["hz"] as! Int
            let key=col==0 ? "old":"new"
            let ink=[0x076baa,0x7c4fa1,0x18765f][col]
            let frames=rate["frames"] as! [[String:Any]], final=rate["final"] as! [[String:Any]]
            let replayIndex=max(0,min(362,Int((t-0.75)*60)))
            let current=frames[replayIndex], active=current["stroke"] as! Int
            let x:CGFloat=40+CGFloat(col)*624, y:CGFloat=row==0 ? 159:575
            let rect=CGRect(x:x,y:y,width:592,height:388)
            ctx.setFillColor(color(0xffffff));ctx.addPath(CGPath(roundedRect:rect,cornerWidth:14,cornerHeight:14,transform:nil));ctx.fillPath()
            text(["Catmull–Rom","Bézier fit · tight","Bézier fit · relaxed"][col],x+20,y+15,22,ink,bold:true)
            text("\(hz) Hz",x+492,y+19,17,0x657077)
            text(col==0 ? "0.25 pt point reduction" : (col==1 ? "0.25 pt sample error":"0.75 pt sample error"),x+20,y+47,16,0x657077)
            ctx.saveGState();ctx.clip(to:CGRect(x:x+12,y:y+80,width:568,height:270))
            if zoomed {
                ctx.translateBy(x:x+296,y:y+215);ctx.scaleBy(x:6,y:6);ctx.translateBy(x:-272.5,y:-148)
                curves(final[1][key] as! [[String:Any]],ink,true,6)
            } else {
                ctx.translateBy(x:x+17,y:y+88);ctx.scaleBy(x:0.8,y:0.8)
                ctx.setStrokeColor(color(0xeff1f2));ctx.setLineWidth(0.6)
                for gy in stride(from:CGFloat(20),through:CGFloat(300),by:20) {
                    ctx.move(to:CGPoint(x:22,y:gy));ctx.addLine(to:CGPoint(x:680,y:gy))
                };ctx.strokePath()
                if t>=0.75 {
                    for s in 0..<active {curves(final[s][key] as! [[String:Any]],ink,false,1)}
                    curves(current[key] as! [[String:Any]],ink,false,1)
                }
            }
            ctx.restoreGState()
            let count:Int
            if t<0.75 {count=0} else if t>=6.8 {count=rate[key=="old" ? "old_segments":"new_segments"] as! Int}
            else {count=(0..<active).reduce(0){$0+(final[$1][key] as! [Any]).count}+(current[key] as! [Any]).count}
            text("Total: \(count) segments",x+20,y+359,16,0x657077)
            if t>=6.8 {
                let bytes=rate[key=="old" ? "old_svg_bytes":"new_svg_bytes"] as! Int
                text(String(format:"%.1f kB SVG",Double(bytes)/1000),x+414,y+359,16,ink,bold:true)
            }
        }
    }
    text("Synthetic replay of actual Rust implementations. Spatially bounded tails; no prediction or time-based filtering.",40,997,18,0x657077)
    text("Geometry comparison rendered with CoreGraphics — not a hardware-latency or app GPU benchmark.",40,1028,16,0x657077)
    ctx.restoreGState()
    if frame==510 || frame==780 {
        let image=ctx.makeImage()!
        let url=URL(fileURLWithPath:root+"/"+(frame==510 ? "overview.png":"detail.png"))
        let dest=CGImageDestinationCreateWithURL(url as CFURL,"public.png" as CFString,1,nil)!
        CGImageDestinationAddImage(dest,image,nil);CGImageDestinationFinalize(dest)
    }
    try pipe.fileHandleForWriting.write(contentsOf:Data(bytesNoCopy:pixels,count:width*height*4,deallocator:.none))
}
try pipe.fileHandleForWriting.close();process.waitUntilExit()
if process.terminationStatus != 0 {throw NSError(domain:"ffmpeg",code:Int(process.terminationStatus))}
print("Rendered 900 frames")
