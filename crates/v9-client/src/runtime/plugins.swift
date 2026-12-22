import AppKit
import PDFKit
import CoreText

func require(_ ok: Bool, _ message: String) throws {
    if !ok { throw NSError(domain: "V9", code: 1, userInfo: [NSLocalizedDescriptionKey: message]) }
}

func run(_ a: [String: Any]) throws -> String {
    let action = a["action"] as? String ?? ""
    let text = a["text"] as? String
    if a["tool"] as? String == "computer" {
        let ws = NSWorkspace.shared
        if action == "list" {
            return ws.runningApplications.filter { $0.activationPolicy == .regular }.map {
                ($0.isActive ? "* " : "") + ($0.localizedName ?? "") + " " + ($0.bundleIdentifier ?? "")
            }.joined(separator: "\n")
        }
        guard let id = a["bundle_id"] as? String, !id.isEmpty else { throw NSError(domain:"V9",code:6,userInfo:[NSLocalizedDescriptionKey:"Missing bundle_id"]) }
        if action == "launch" {
            try require(ws.urlForApplication(withBundleIdentifier: id) != nil, "Application not found")
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/bin/open")
            p.arguments = ["-b", id]
            try p.run()
            p.waitUntilExit()
            try require(p.terminationStatus == 0, "Launch failed")
            return "Opened " + id
        }
        guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: id).first else {
            throw NSError(domain: "V9", code: 2, userInfo: [NSLocalizedDescriptionKey: "App is not running"])
        }
        switch action {
        case "activate": try require(app.activate(options: []), "Activation failed")
        case "hide": try require(app.hide(), "Hide failed")
        case "type", "click":
            try require(AXIsProcessTrusted(), "Enable Accessibility for V9 in System Settings")
            // The confirmation dialog may have brought V9 to the foreground.
            if !app.isActive {
                _ = app.activate(options: [])
                for _ in 0..<20 {
                    if ws.frontmostApplication?.processIdentifier == app.processIdentifier { break }
                    RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.05))
                }
            }
            try require(ws.frontmostApplication?.processIdentifier == app.processIdentifier, "Could not focus target app")
            let pid = app.processIdentifier
            if action == "type" {
                try require(text != nil, "Missing text")
                for char in text ?? "" {
                    let units = Array(String(char).utf16)
                    for down in [true, false] {
                        let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down)!
                        event.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
                        event.postToPid(pid)
                    }
                }
            } else {
                guard let x = a["x"] as? Double, let y = a["y"] as? Double else {
                    throw NSError(domain: "V9", code: 3, userInfo: [NSLocalizedDescriptionKey: "Missing coordinates"])
                }
                for kind in [CGEventType.leftMouseDown, .leftMouseUp] {
                    CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: CGPoint(x:x,y:y), mouseButton: .left)?.postToPid(pid)
                }
            }
        default: try require(false, "Unsupported computer action")
        }
        return action + " " + id
    }
    let url = URL(fileURLWithPath: a["path"] as! String)
    let ext = url.pathExtension.lowercased()
    if a["tool"] as? String == "documents" {
        let types: [String:NSAttributedString.DocumentType] = ["docx": .officeOpenXML, "rtf": .rtf, "txt": .plain, "md": .plain]
        guard let type = types[ext] else { throw NSError(domain:"V9",code:4,userInfo:[NSLocalizedDescriptionKey:"Use docx, rtf, txt or md"]) }
        let doc = NSMutableAttributedString(string: "")
        if action != "create" {
            if type == .plain { doc.mutableString.setString(try String(contentsOf: url, encoding: .utf8)) }
            else { doc.setAttributedString(try NSAttributedString(url: url, options: [.documentType:type], documentAttributes:nil)) }
        }
        if action == "read" { return doc.string }
        try require(text != nil, "Missing text")
        if action == "replace" {
            let find = a["find"] as? String ?? ""
            let range = (doc.string as NSString).range(of: find)
            try require(!find.isEmpty && range.location != NSNotFound, "Text not found")
            doc.replaceCharacters(in:range, with:text!)
        } else {
            try require(action == "create" || action == "append", "Unsupported document action")
            doc.mutableString.append(text!)
        }
        let data = type == .plain ? Data(doc.string.utf8) : try doc.data(from:NSRange(location:0,length:doc.length), documentAttributes:[.documentType:type])
        try data.write(to:url, options:action == "create" ? .withoutOverwriting : .atomic)
        return "Saved " + url.path
    }
    try require(ext == "pdf", "Expected .pdf")
    if action == "create" {
        try require(!(text ?? "").isEmpty, "Missing text")
        let data = NSMutableData()
        var box = CGRect(x:0,y:0,width:595,height:842)
        let ctx = CGContext(consumer: CGDataConsumer(data:data)!, mediaBox:&box,nil)!
        let str = NSAttributedString(string:text!, attributes:[.font:NSFont.systemFont(ofSize:13)])
        let setter = CTFramesetterCreateWithAttributedString(str)
        let path = CGPath(rect:box.insetBy(dx:48,dy:48),transform:nil)
        var pos = 0
        while pos < str.length {
            let frame = CTFramesetterCreateFrame(setter,CFRange(location:pos,length:0),path,nil)
            let n = CTFrameGetVisibleStringRange(frame).length
            try require(n > 0,"PDF layout failed")
            ctx.beginPDFPage(nil)
            CTFrameDraw(frame,ctx)
            ctx.endPDFPage()
            pos += n
        }
        ctx.closePDF()
        try (data as Data).write(to:url,options:.withoutOverwriting)
    }
    try require(["read","verify","create"].contains(action), "Unsupported PDF action")
    guard let pdf = PDFDocument(url:url), !pdf.isLocked, pdf.pageCount > 0 else {
        throw NSError(domain:"V9",code:5,userInfo:[NSLocalizedDescriptionKey:"Invalid, empty or locked PDF"])
    }
    let page = a["page"] as? Int
    var output = "\(pdf.pageCount) pages"
    if let p = page { try require((1...pdf.pageCount).contains(p), "Page out of range") }
    for i in 1...pdf.pageCount where action != "read" || page == nil || page == i {
        try autoreleasepool {
            let item = pdf.page(at:i-1)
            try require(item?.bounds(for:.mediaBox).isEmpty == false, "Invalid page \(i)")
            if action == "read" { output += "\n[\(i)] " + (item?.string ?? "") }
        }
    }
    return output
}
if CommandLine.arguments.dropFirst().first == "--webkit" {
    runWebKit()
}
do {
    let args = try JSONSerialization.jsonObject(with:FileHandle.standardInput.readDataToEndOfFile()) as! [String:Any]
    print(try run(args))
} catch {
    FileHandle.standardError.write(Data(error.localizedDescription.utf8))
    exit(1)
}
