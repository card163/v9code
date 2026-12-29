import AppKit
import WebKit

// One private browser per helper. Only the parent process can issue commands via stdin.
private final class Browser: NSObject, WKNavigationDelegate, WKUIDelegate {
    let web: WKWebView
    let window: NSWindow?
    var navigation: ((String?) -> Void)?
    init(width: Int, height: Int, embedded: Bool = false) {
        let rect = NSRect(x: 0, y: 0, width: width, height: height)
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        web = WKWebView(frame: rect, configuration: config)
        window = embedded ? nil : NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
        super.init()
        window?.contentView = web
        window?.makeFirstResponder(web)
        web.navigationDelegate = self
        web.uiDelegate = self
    }

    func webView(_ view: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                 for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if action.targetFrame == nil { view.load(action.request) }
        return nil
    }

    func finish(_ message: String?) {
        let reply = navigation
        navigation = nil
        reply?(message)
    }

    func webView(_ view: WKWebView, didFinish nav: WKNavigation!) { finish(nil) }
    func webView(_ view: WKWebView, didFail nav: WKNavigation!, withError error: Error) {
        finish(error.localizedDescription)
    }
    func webView(_ view: WKWebView, didFailProvisionalNavigation nav: WKNavigation!, withError error: Error) {
        finish(error.localizedDescription)
    }

    func handle(_ request: [String:Any], send: @escaping (Data) -> Void = { FileHandle.standardOutput.write($0) }) {
        let id = request["id"] as? Int ?? 0
        let p = request["params"] as? [String:Any] ?? [:]
        func reply(_ result: Any = [:], error: String? = nil) {
            var obj: [String:Any] = ["id":id]
            if let error = error { obj["error"] = ["message":error] }
            else { obj["result"] = result }
            if !JSONSerialization.isValidJSONObject(obj) {
                obj = ["id":id, "error":["message":"Non-JSON JavaScript result"]]
            }
            if var data = try? JSONSerialization.data(withJSONObject:obj) {
                data.append(10)
                send(data)
            }
        }
        func script(_ body: String, _ args: [String:Any] = [:], value: Bool = false) {
            web.callAsyncJavaScript(body, arguments:args, in:nil, in:.page) { result in
                switch result {
                case .success(let v): reply(value ? ["result":["value":v]] : [:])
                case .failure(let e): reply(error:e.localizedDescription)
                }
            }
        }
        switch request["method"] as? String {
        case "Page.back": web.goBack(); reply()
        case "Page.forward": web.goForward(); reply()
        case "Page.reload": web.reload(); reply()
        case "Page.navigate":
            guard let raw = p["url"] as? String else { return reply(error:"Missing URL") }
            if navigation != nil { finish("Navigation superseded") }
            navigation = { message in reply(error:message) }
            if raw.hasPrefix("data:text/html,"), let html = String(raw.dropFirst(15)).removingPercentEncoding {
                web.loadHTMLString(html, baseURL:nil)
            } else if let url = URL(string:raw), ["http","https","about","data"].contains(url.scheme?.lowercased() ?? "") {
                web.load(URLRequest(url:url,timeoutInterval:20))
            } else { finish("Unsupported or invalid web URL") }
        case "Page.captureScreenshot":
            web.takeSnapshot(with:nil) { image, error in
                guard let image = image, let cg = image.cgImage(forProposedRect:nil, context:nil, hints:nil),
                      let ctx = CGContext(data:nil,width:Int(self.web.bounds.width),height:Int(self.web.bounds.height),
                        bitsPerComponent:8,bytesPerRow:0,space:CGColorSpaceCreateDeviceRGB(),
                        bitmapInfo:CGImageAlphaInfo.noneSkipLast.rawValue) else {
                    return reply(error:error?.localizedDescription ?? "WebKit snapshot failed")
                }
                ctx.draw(cg,in:self.web.bounds)
                guard let scaled = ctx.makeImage(), let data = NSBitmapImageRep(cgImage:scaled)
                    .representation(using:.jpeg,properties:[.compressionFactor:0.75]) else {
                    return reply(error:"JPEG encoding failed")
                }
                reply(["data":data.base64EncodedString()])
            }
        case "Runtime.evaluate":
            let expression = p["expression"] as? String ?? ""
            script("return (await (0,eval)(source)) ?? null", ["source":expression], value:true)
        case "Input.dispatchMouseEvent":
            let kind = p["type"] as? String
            if kind == "mouseWheel" {
                script("window.scrollBy(0,delta)",["delta":p["deltaY"] ?? 0])
            } else if kind == "mouseReleased" {
                script("""
                    const el = document.elementFromPoint(x,y);
                    if (!el) throw Error('No element at click position');
                    el.focus?.({preventScroll:true});
                    el.click();
                    """,["x":p["x"] ?? 0,"y":p["y"] ?? 0])
            } else { reply() }
        case "Input.insertText":
            script("if (!document.execCommand('insertText', false, text)) throw Error('Focus an editable field first')",
                   ["text":p["text"] ?? ""])
        case "Input.dispatchKeyEvent":
            script("""
                const el = document.activeElement || document.body;
                if (!el.dispatchEvent(new KeyboardEvent(up?'keyup':'keydown',
                    {key,code,bubbles:true,cancelable:true})) || up) return;
                const commands = {Backspace:'delete',Delete:'forwardDelete',ArrowUp:'moveUp',
                    ArrowDown:'moveDown',ArrowLeft:'moveLeft',ArrowRight:'moveRight',
                    Home:'moveToBeginningOfLine',End:'moveToEndOfLine'};
                if (key==='Enter') {
                    if (el.matches('textarea,[contenteditable=true]')) document.execCommand('insertLineBreak');
                    else if (el.matches('button,a')) el.click();
                    else el.form?.requestSubmit();
                } else if (key==='Tab') {
                    const items = [...document.querySelectorAll('input,textarea,button,select,a[href],[tabindex]')]
                        .filter(e=>e.tabIndex>=0 && !e.disabled && e.getClientRects().length);
                    items[(items.indexOf(el)+1)%items.length]?.focus();
                } else if (key===' ') {
                    if (el.matches('button,[type=checkbox]')) el.click();
                    else document.execCommand('insertText',false,' ');
                } else if (key==='Escape') el.blur();
                else if (key.startsWith('Page')) window.scrollBy(0,(key==='PageUp'?-1:1)*innerHeight);
                else if (commands[key]) document.execCommand(commands[key]);
                """,["up":p["type"] as? String == "keyUp","key":p["key"] ?? "","code":p["code"] ?? ""])
        default: reply(error:"Unsupported WebKit request")
        }
    }
}

func runWebKit() -> Never {
    let app = NSApplication.shared
    app.setActivationPolicy(.prohibited)
    let browser = Browser(width:Int(CommandLine.arguments[2]) ?? 1000, height:Int(CommandLine.arguments[3]) ?? 700)
    DispatchQueue.global().async {
        while let line = readLine() {
            guard let request = try? JSONSerialization.jsonObject(with:Data(line.utf8)) as? [String:Any] else { continue }
            DispatchQueue.main.async { browser.handle(request) }
        }
        exit(0)
    }
    app.run()
    exit(0)
}

// Access the shared page only on AppKit's main thread.
private var embedded: Browser?
private func page() -> Browser {
    if let browser = embedded { return browser }
    let browser = Browser(width:1000, height:700, embedded:true)
    // Return keyboard input to winit when the user clicks outside the page.
    NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { [weak web = browser.web] event in
        if let web = web, let host = web.superview, let window = web.window,
           event.window === window, !web.bounds.contains(web.convert(event.locationInWindow, from:nil)),
           let responder = window.firstResponder as? NSView, responder.isDescendant(of:web) {
            window.makeFirstResponder(host)
        }
        return event
    }
    embedded = browser
    return browser
}

@_cdecl("v9_web_request")
public func webRequest(_ input: UnsafePointer<CChar>, _ respond: @escaping @convention(c) (UnsafePointer<CChar>) -> Void) {
    let data = Data(bytes:input, count:strlen(input))
    DispatchQueue.main.async {
        guard let request = try? JSONSerialization.jsonObject(with:data) as? [String:Any] else { return }
        page().handle(request) { output in
            String(decoding:output, as:UTF8.self).withCString(respond)
        }
    }
}

@_cdecl("v9_web_layout")
public func webLayout(_ parent: UnsafeRawPointer, _ x: Double, _ y: Double, _ w: Double, _ h: Double,
                      _ report: @convention(c) (UnsafePointer<CChar>) -> Void) {
    precondition(Thread.isMainThread)
    let host = Unmanaged<NSView>.fromOpaque(parent).takeUnretainedValue()
    guard w > 1, h > 1 else {
        if let web = embedded?.web, web.superview != nil {
            if let responder = host.window?.firstResponder as? NSView, responder.isDescendant(of:web) {
                host.window?.makeFirstResponder(host)
            }
            web.removeFromSuperview()
        }
        return
    }
    let web = page().web
    let rect = NSRect(x:x, y:host.isFlipped ? y : host.bounds.height-y-h, width:w, height:h)
    if web.frame != rect { web.frame = rect }
    if web.superview !== host { host.addSubview(web) }
    (web.url?.absoluteString ?? "").withCString(report)
}
