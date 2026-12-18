// Regenerate the checked-in vector artwork from the project root with swift assets/pkg/artwork.swift
import AppKit

for dark in [false, true] {
    let name = dark ? "background-dark" : "background"
    let url = URL(fileURLWithPath: "assets/pkg/resources/\(name).pdf")
    var box = CGRect(x: 0, y: 0, width: 166, height: 155)
    let c = CGContext(url as CFURL, mediaBox: &box, nil)!
    c.beginPDFPage(nil)
    func ink(_ hex: Int, _ alpha: CGFloat = 1) -> CGColor {
        CGColor(red: CGFloat(hex >> 16)/255, green: CGFloat((hex >> 8)&255)/255,
                blue: CGFloat(hex&255)/255, alpha: alpha)
    }
    let blue = dark ? 0x65cdff : 0x1664f0
    let violet = dark ? 0xa398ff : 0x554be4
    c.setLineCap(.round)
    c.setLineJoin(.round)
    // Two fans of fine curves cross below the code mark.
    for i in 0...24 {
        let t = CGFloat(i)/24
        c.setLineWidth(0.65)
        c.setStrokeColor(ink(blue, 0.32*(1-t)+0.06))
        c.move(to: CGPoint(x: -2, y: 18+95*t))
        c.addCurve(to: CGPoint(x: 133+30*t, y: -2),
                   control1: CGPoint(x: 48, y: 95*t-8), control2: CGPoint(x: 88, y: -42*t+63))
        c.strokePath()
        c.setStrokeColor(ink(violet, 0.22*(1-t)+0.05))
        c.move(to: CGPoint(x: -2, y: 8+40*t))
        c.addCurve(to: CGPoint(x: 154, y: -2),
                   control1: CGPoint(x: 76, y: 8-65*t), control2: CGPoint(x: 94, y: 117-66*t))
        c.strokePath()
    }
    for (x,y,r) in [(22,85,2),(124,115,3),(133,76,1),(41,122,1)] {
        c.setFillColor(ink(blue, 0.55))
        c.fillEllipse(in: CGRect(x:x-r,y:y-r,width:r*2,height:r*2))
    }
    // Match the app icon's </> proportions.
    c.translateBy(x: 78, y: 89)
    c.scaleBy(x: 0.112, y: 0.112)
    c.setLineWidth(76)
    for s: CGFloat in [-1,1] {
        c.setStrokeColor(ink(blue))
        c.move(to: CGPoint(x: 134*s, y: 146))
        c.addLine(to: CGPoint(x: 280*s, y: 0))
        c.addLine(to: CGPoint(x: 134*s, y: -146))
        c.strokePath()
    }
    c.setStrokeColor(ink(violet))
    c.move(to: CGPoint(x: 62, y: 182))
    c.addLine(to: CGPoint(x: -62, y: -182))
    c.strokePath()
    c.endPDFPage()
    c.closePDF()
}
