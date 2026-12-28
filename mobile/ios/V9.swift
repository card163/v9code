import SwiftUI
import PhotosUI
import Speech
import ImageIO
import VisionKit
import Vision
import AVFoundation
import UserNotifications
import Security
import QuickLook

final class NotificationDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate, ObservableObject {
    #if DEBUG
    let provider = "apns_dev"
    #else
    let provider = "apns"
    #endif
    private var requested = false
    func disable() {
        requested = false
        token = ""
        notice = ""
        UIApplication.shared.unregisterForRemoteNotifications()
        UNUserNotificationCenter.current().removeAllDeliveredNotifications()
    }
    @Published var token = ""
    @Published var notice = ""
    @Published var openInbox = false
    func application(_ app:UIApplication,didFinishLaunchingWithOptions options:[UIApplication.LaunchOptionsKey:Any]? = nil)->Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }
    @MainActor func enable() async {
        do {
            let ok = try await UNUserNotificationCenter.current().requestAuthorization(options:[.alert,.sound,.badge])
            if ok {
                requested = true
                notice = "正在登记设备…"
                UIApplication.shared.registerForRemoteNotifications()
            } else { notice = "请在系统设置中允许通知" }
        } catch { notice = "无法申请通知权限" }
    }
    func application(_ app:UIApplication,didRegisterForRemoteNotificationsWithDeviceToken data:Data) {
        guard requested else { return }
        token = data.map { String(format:"%02x",$0) }.joined()
        notice = ""
    }
    func application(_ app:UIApplication,didFailToRegisterForRemoteNotificationsWithError error:Error) {
        notice = "无法注册通知，请检查网络及应用签名"
    }
    func userNotificationCenter(_ center:UNUserNotificationCenter,didReceive response:UNNotificationResponse,withCompletionHandler done:@escaping ()->Void) {
        DispatchQueue.main.async { self.openInbox = true; done() }
    }
}

typealias Row = [String:Any]
extension Dictionary where Key == String, Value == Any {
    func str(_ k:String) -> String { self[k] as? String ?? "" }
    func list(_ k:String) -> [Row] { self[k] as? [Row] ?? [] }
}
/// The phone's long-term key lives in the Keychain, so the computer sees the same device after every launch
/// and does not ask to allow it again. It stays on this phone and is not synced or backed up.
/// A folder of the app's own that is not backed up, where the core keeps the conversations with platform agents.
enum Storage {
    static func directory()->String {
        guard var url = FileManager.default.urls(for:.applicationSupportDirectory,in:.userDomainMask).first?.appendingPathComponent("V9Mobile",isDirectory:true) else {return ""}
        try? FileManager.default.createDirectory(at:url,withIntermediateDirectories:true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? url.setResourceValues(values)
        return url.path
    }
}
enum KeyStore {
    private static let query:[String:Any] = [kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:"hk.v8.v9.mobile",kSecAttrAccount as String:"device-key"]
    static func load()->String {
        var q = query; q[kSecReturnData as String] = true; q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out:AnyObject?
        guard SecItemCopyMatching(q as CFDictionary,&out) == errSecSuccess, let data = out as? Data else {return ""}
        return String(decoding:data,as:UTF8.self)
    }
    /// An id of this phone that outlives the app: made once (from the vendor id), kept in the Keychain.
    static func seed()->String {
        var q = query; q[kSecAttrAccount as String] = "device-seed"; q[kSecReturnData as String] = true; q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out:AnyObject?
        if SecItemCopyMatching(q as CFDictionary,&out) == errSecSuccess, let data = out as? Data, !data.isEmpty {return String(decoding:data,as:UTF8.self)}
        let made = UIDevice.current.identifierForVendor?.uuidString ?? UUID().uuidString
        var add = query; add[kSecAttrAccount as String] = "device-seed"
        add[kSecValueData as String] = Data(made.utf8); add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(add as CFDictionary,nil)
        return made
    }
    /// The kept sign-in (the platform's token for this phone and who is signed in), so a force quit does not sign the user out.
    /// It stays in the Keychain of this phone; signing out, or the platform refusing it, deletes it.
    static func session()->String {
        var q = query; q[kSecAttrAccount as String] = "session"; q[kSecReturnData as String] = true; q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out:AnyObject?
        guard SecItemCopyMatching(q as CFDictionary,&out) == errSecSuccess, let data = out as? Data else {return ""}
        return String(decoding:data,as:UTF8.self)
    }
    static func saveSession(_ value:String) {
        var q = query; q[kSecAttrAccount as String] = "session"
        SecItemDelete(q as CFDictionary)
        q[kSecValueData as String] = Data(value.utf8)
        q[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(q as CFDictionary,nil)
    }
    static func clearSession() {
        var q = query; q[kSecAttrAccount as String] = "session"
        SecItemDelete(q as CFDictionary)
    }
    static func save(_ value:String) {
        SecItemDelete(query as CFDictionary)
        var q = query
        q[kSecValueData as String] = Data(value.utf8)
        q[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(q as CFDictionary,nil)
    }
}
final class Model: ObservableObject {
    init() {
        run("identity",["saved":KeyStore.load(),"seed":KeyStore.seed(),"dir":Storage.directory()])
        // signed in before the app was killed: sign in again without a code
        let kept = KeyStore.session()
        if !kept.isEmpty { resuming = true; run("resume",["saved":kept]) }
    }
    /// A kept sign-in is being taken up again: the sign-in page would only flash.
    @Published var resuming = false
    fileprivate let clips = VoiceClips()
    @Published var state: Row = [:]
    @Published var busy = false
    @Published var draft = ""
    @Published var mediaFinished = ""
    private var pending = false
    private var lastTick = Data()
    private let queue = DispatchQueue(label:"v9.api")
    func stopRun() {
        guard let run = state["run"] as? Row, let start = run["start"] as? NSNumber else {return}
        self.run("cancel",["thread":state.str("thread"),"host":state.str("host"),"start":start.stringValue])
    }
    func run(_ op:String, _ fields:[String:String] = [:]) {
        if pending {
            if op != "tick" { DispatchQueue.main.asyncAfter(deadline:.now()+0.2){ self.run(op,fields) } }
            return
        }
        pending = true
        if op != "tick" {busy = true}
        var data = fields
        data["op"] = op
        let request = data
        queue.async {
            let input = String(decoding:try! JSONEncoder().encode(request),as:UTF8.self)
            let ptr = input.withCString { v9_call($0)! }
            defer { v9_free(ptr) }
            let output = Data(bytes:ptr,count:strlen(ptr))
            if output.isEmpty {
                DispatchQueue.main.async {self.pending = false}
                return
            }
            if op == "tick" {
                let same = DispatchQueue.main.sync { output == self.lastTick }
                if same { DispatchQueue.main.async {self.pending = false}; return }
            }
            var parsed = (try? JSONSerialization.jsonObject(with:output)) as? Row ?? [:]
            let reply = parsed.removeValue(forKey:"voiceReply") as? Row
            let audio = reply?["transcribe"] as? Bool == false ? Data(base64Encoded:reply?.str("value") ?? "") : nil
            let result = parsed
            DispatchQueue.main.async {
                if self.state.str("thread") != result.str("thread") {self.clips.reset()}
                self.lastTick = op == "tick" ? output : Data()
                self.state = result
                if let reply, reply.str("thread") == result.str("thread") {self.clips.receive(reply,audio)}
                if op == "voice" && !result.str("note").isEmpty {self.clips.pending = ""}
                if op == "identity" {
                    let key = result.str("identity")
                    if !key.isEmpty && key != KeyStore.load() {KeyStore.save(key)}
                }
                if op == "resume" {self.resuming = false}
                if op == "logout" {KeyStore.clearSession()}
                // the sign-in the core hands over when it is made or changes ("" when the platform refused it)
                if let kept = result["session"] as? String {
                    if kept.isEmpty {KeyStore.clearSession()} else {KeyStore.saveSession(kept)}
                }
                if op == "media" {self.mediaFinished = fields["token"] ?? ""}
                self.pending = false
                if self.busy {self.busy = false}
                if op == "logout" || (op == "send" && self.draft == result.str("sent")) { self.draft = "" }
            }
        }
    }
}
@main struct V9App: App {
    @UIApplicationDelegateAdaptor(NotificationDelegate.self) var notifications
    var body: some Scene { WindowGroup { Root().environmentObject(notifications).tint(Color(red:0.13,green:0.39,blue:0.89)) } }
}
struct Root: View {
    @StateObject var model = Model()
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var files = FileOpener()
    @EnvironmentObject var notifications:NotificationDelegate
    @State var phone = ""
    @State var code = ""
    @State var project = ""
    @State var cameraError = ""
    @State var smsLeft = 0
    @State var scan = false
    @State var tab = 0
    @State private var drawer = false
    @State private var approvalOpen = false
    @State private var questionOpen = false
    func approvalBadge(_ t:Row)->some View {
        let count=t["pending_approvals"] as? Int ?? 0
        return Group {
            if count>0 { Text("待审批 · "+String(count)).font(.caption.weight(.medium)).foregroundStyle(.orange).fixedSize() }
        }
    }

    /// The conversation the user asked to delete, until they confirm.
    @State private var deleting: Row? = nil
    @State private var searching = false
    @State private var query = ""
    @FocusState private var searchFocus: Bool
    let titles = ["会话","项目","消息","设置","机器人"]
    let symbols = ["bubble.left","folder","bell","gearshape","pawprint"]
    var active: Bool { !v.str("thread").isEmpty }
    /// The second working mode: chatting with an agent the platform gives the user, with no computer.
    var agentMode: Bool { v.str("mode") == "agent" }
    var projectName: String { v.list("projects").first {$0.str("id") == project}?.str("name") ?? "项目" }
    var currentTitle: String {
        let name = v.list("threads").first { $0.str("id") == v.str("thread") }?.str("title") ?? ""
        return name.isEmpty ? "V9 Code" : name
    }
    func navigate(_ i:Int) {
        drawer = false
        searching = false
        query = ""
        project = ""
        tab = i
        if active { model.run("back") }
        // the bots live on the computer, whichever way of working this phone is in: chatting with a platform agent
        // gives way to controlling the computer (what was said there is kept)
        if i == 4 && agentMode { model.run("mode",["value":"computer"]) }
    }
    func openThread(_ id:String) {
        drawer = false
        searching = false
        query = ""
        if id != v.str("thread") {
            model.draft = ""
            model.run("watch",["id":id])
        }
    }
    func showMenu(_ search:Bool = false) {
        // an open keyboard would shrink the sidebar and leave a blank block over the list
        if !search {UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder),to:nil,from:nil,for:nil)}
        drawer = true
        searching = search
        query = ""
        searchFocus = search
    }
    func icon(_ symbol:String,_ title:String,_ action:@escaping ()->Void)->some View {
        Button(action:action) {
            Image(systemName:symbol).font(.system(size:18,weight:.medium)).frame(width:44,height:44).contentShape(Rectangle())
        }.foregroundStyle(.primary).accessibilityLabel(title)
    }
    var header:some View {
        HStack {
            HStack(spacing:0) {
                icon("line.3.horizontal","菜单"){showMenu()}
                if active || tab == 0 { icon("magnifyingglass","搜索会话"){showMenu(true)} }
            }.background(.thinMaterial,in:Capsule()).overlay(Capsule().stroke(.primary.opacity(0.08)))
            Spacer()
            VStack(spacing:2) {
                Text(active ? currentTitle : (tab == 1 && !project.isEmpty ? projectName : titles[tab])).font(.headline).lineLimit(1)
                if active || tab < 2 || tab == 4 {
                    Text(v.str("status").count > 12 ? "正在连接" : v.str("status")).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            Spacer()
            HStack(spacing:0) {
                if active {
                    icon("slider.horizontal.3","Agent 与模型"){withAnimation {showChoices.toggle()}}
                    icon("bubble.left.and.bubble.right","全部会话"){navigate(0)}
                } else {
                    if tab == 1 && !project.isEmpty && !v.list("agents").isEmpty {
                        icon("square.and.pencil","在此项目中新建会话"){model.run("new_thread",["project_id":project])}
                    }
                    icon("arrow.clockwise","刷新"){model.run("refresh")}
                    if tab == 0 {
                        if agentMode { icon("square.and.pencil","新建对话"){model.run("new_thread")} }
                        else { icon("desktopcomputer","连接电脑"){navigate(3)} }
                    }
                }
            }.background(.thinMaterial,in:Capsule()).overlay(Capsule().stroke(.primary.opacity(0.08)))
        }.padding(.horizontal,12).padding(.vertical,6).background(.regularMaterial)
    }
    var sidebar:some View {
        VStack(spacing:0) {
            HStack {
                Text("V9 Code").font(.title2.bold())
                Spacer()
                if v["signed"] as? Bool == true && !v.list("agents").isEmpty {
                    Menu {
                        if agentMode {
                            ForEach(v.list("agents").indices,id:\.self) { i in
                                let a = v.list("agents")[i]
                                Button("新建对话 · "+a.str("name")){model.run("new_thread",["agent":a.str("id")])}
                            }
                        } else {
                            Button("新建会话"){model.run("new_thread")}
                            ForEach(v.list("projects").indices,id:\.self) { i in
                                let pr = v.list("projects")[i]
                                Button("新建会话 · "+pr.str("name")){model.run("new_thread",["project_id":pr.str("id")])}
                            }
                        }
                    } label: {
                        Image(systemName:"square.and.pencil").font(.system(size:18,weight:.medium)).frame(width:44,height:44).foregroundStyle(.primary).background(Color(.secondarySystemBackground),in:Circle())
                    }.accessibilityLabel("新建会话")
                }
                icon(searching ? "xmark" : "magnifyingglass",searching ? "取消搜索" : "搜索会话"){
                    searching.toggle(); query = ""; searchFocus = searching
                }.background(Color(.secondarySystemBackground),in:Circle())
            }.padding(.horizontal,18).padding(.vertical,10)
            if searching {
                TextField("搜索会话或项目",text:$query).focused($searchFocus).padding(12)
                    .background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:14)).padding(.horizontal)
            }
            ScrollView {
                // a plain stack: the lazy one mis-measured this changing list and left a blank block over the rows
                VStack(alignment:.leading,spacing:3) {
                    if !searching {
                        ForEach(agentMode ? [0,4,2] : [0,4,1,2],id:\.self) { i in
                            Button { navigate(i) } label: {
                                HStack(spacing:13) {
                                    Group {
                                        if i == 4 { BotGlyph().stroke(style:StrokeStyle(lineWidth:1.6,lineCap:.round,lineJoin:.round)).frame(width:22,height:22) }
                                        else { Image(systemName:symbols[i]) }
                                    }.frame(width:26)
                                    Text(titles[i]).fontWeight(.medium)
                                    Spacer()
                                }.padding(.horizontal,12).frame(height:48).background(!active && tab == i ? Color(.secondarySystemBackground) : .clear,in:RoundedRectangle(cornerRadius:14))
                            }
                        }
                    }
                    Text(searching ? "搜索结果" : "最近会话").font(.footnote).foregroundStyle(.secondary).padding(.leading,14).padding(.top,18).padding(.bottom,6)
                    let list = v.list("threads").filter { query.isEmpty || ($0.str("title")+" "+$0.str("project")).localizedCaseInsensitiveContains(query) }
                    if list.isEmpty { Text(query.isEmpty ? "暂无会话" : "没有匹配的会话").foregroundStyle(.secondary).padding() }
                    ForEach(list.indices,id:\.self) { n in
                        let t = list[n]
                        Button { openThread(t.str("id")) } label: {
                            HStack(spacing:12) {
                                AgentMark(names:[t.str("agent"),t.str("agent_kind")],size:20).frame(width:30,height:30).background(Color(.secondarySystemBackground),in:Circle())
                                approvalBadge(t)
                                Text(t.str("title").isEmpty ? "新会话" : t.str("title")).lineLimit(1)
                                Spacer()
                            }.padding(.horizontal,12).frame(height:46).background(v.str("thread") == t.str("id") ? Color(.secondarySystemBackground) : .clear,in:RoundedRectangle(cornerRadius:12))
                        }.contextMenu { Button(role:.destructive){deleting = t} label:{Label("删除会话",systemImage:"trash")} }
                    }
                }.padding(10)
            }.scrollDismissesKeyboard(.interactively)
            Divider()
            HStack(spacing:4) {
                Button {navigate(3)} label:{avatar; Text(v.str("user")).lineLimit(1)}
                Spacer()
                icon("bell","消息"){navigate(2)}
                icon("gearshape","设置"){navigate(3)}
            }.padding(.horizontal,14).padding(.vertical,10)
        }.buttonStyle(.plain).background(Color(.systemBackground).ignoresSafeArea())
    }
    var avatar:some View {
        let initial = Text(String(v.str("user").prefix(1))).font(.headline).foregroundStyle(.white).frame(width:40,height:40).background(Color.blue.gradient,in:Circle())
        return Group {
            if let url = URL(string:v.str("avatar")), !v.str("avatar").isEmpty {
                // no picture at the address (Gravatar answers 404) or no network: the default avatar
                AvatarImage(url:url) { image in
                    if let image { Image(uiImage:image).resizable().scaledToFill().frame(width:40,height:40).clipShape(Circle()) } else { initial }
                }
            } else { initial }
        }.frame(width:40,height:40)
    }
    var workspace:some View {
        ZStack(alignment:.leading) {
            VStack(spacing:0) {
                header
                if active { chat }
                else {
                    List { content(tab) }.listStyle(.insetGrouped).scrollContentBackground(.hidden)
                        .background(tab == 3 ? Color(.systemGroupedBackground) : Color(.systemBackground))
                }
            }.accessibilityHidden(drawer)
            if drawer {
                Color.black.opacity(0.22).ignoresSafeArea().onTapGesture { drawer = false }.transition(.opacity)
                GeometryReader { geo in
                    sidebar.frame(width:min(360,geo.size.width * 0.80),height:geo.size.height)
                }.transition(.move(edge:.leading))
            }
        }.animation(.easeOut(duration:0.22),value:drawer)
        .simultaneousGesture(DragGesture(minimumDistance:24).onEnded { g in
            if abs(g.translation.width) > abs(g.translation.height)*1.5 {
                if g.startLocation.x < 32 && g.translation.width > 55 {showMenu()}
                if g.translation.width < -55 {drawer = false}
            }
        })
    }
    var v:Row { model.state }
    var body: some View {
        VStack(spacing:0) {
            // signed in: the progress and the note take their own row; on the sign-in screen they float over it
            if v["signed"] as? Bool == true {
                if model.busy { ProgressView().padding(6) }
                if !v.str("note").isEmpty { Text(v.str("note")).font(.callout).foregroundStyle(.orange).padding(8) }
            }
            if !v.str("pairCode").isEmpty {
                PairingView(code:v.str("pairCode")) {model.run("cancel_scan")}
            } else if v["signed"] as? Bool != true && model.resuming {
                VStack(spacing:20) {
                    CodeMark().frame(width:76,height:76)
                    Text("正在恢复登录…").font(.subheadline).foregroundStyle(.secondary)
                }.frame(maxWidth:.infinity,maxHeight:.infinity)
            } else if v["signed"] as? Bool != true { login }
            else { workspace }
        }
        .environmentObject(files)
        .sheet(item:$files.preview) { item in QuickLookView(url:item.url).ignoresSafeArea() }
        .overlay(alignment:.bottom) {
            if let name = files.loading {
                HStack(spacing:10) {ProgressView(); Text("正在从电脑取「"+name+"」…").font(.footnote).lineLimit(1)}
                    .padding(.horizontal,16).padding(.vertical,12).background(.regularMaterial,in:Capsule()).shadow(radius:6).padding(.bottom,90)
            }
        }
        .alert("删除这个会话？",isPresented:Binding(get:{deleting != nil},set:{ if !$0 {deleting = nil} })) {
            Button("删除",role:.destructive){
                if let t = deleting { model.run("delete_thread",["id":t.str("id")]) }
                deleting = nil
            }
            Button("取消",role:.cancel){deleting = nil}
        } message: {
            let name = deleting?.str("title") ?? ""
            Text("「"+(name.isEmpty ? "新会话" : name)+"」将被永久删除，无法恢复。"+(agentMode ? "" : "电脑上的这个会话也会一起删除。"))
        }
        .alert("无法打开文件",isPresented:Binding(get:{!files.failure.isEmpty},set:{ if !$0 {files.failure = ""} })) {
            Button("好",role:.cancel){}
        } message: {Text(files.failure)}
        .background {
            if v["signed"] as? Bool != true {
                LinearGradient(colors:[Color.blue.opacity(0.08),Color(.systemBackground)],startPoint:.top,endPoint:.center).ignoresSafeArea()
            }
        }
        .overlay(alignment:.top) {
            if v["signed"] as? Bool != true {
                VStack(spacing:8) {
                    if !v.str("note").isEmpty {
                        Text(v.str("note")).font(.footnote.weight(.medium)).foregroundStyle(.orange).multilineTextAlignment(.center)
                            .padding(.horizontal,14).padding(.vertical,9).background(Color.orange.opacity(0.12),in:RoundedRectangle(cornerRadius:12))
                            .padding(.horizontal,24)
                    }
                    if model.busy { ProgressView() }
                }.padding(.top,6)
            }
        }
        // going to the background: what was said with a platform agent is written down now, not at the next change
        .onChange(of:scenePhase) { phase in
            if phase == .background && v["signed"] as? Bool == true { model.run("save") }
        }
        .onReceive(Timer.publish(every:0.8,on:.main,in:.common).autoconnect()) { _ in
            if v["signed"] as? Bool == true {
                if notifications.openInbox && !model.busy {
                    drawer = false; tab = 2
                    if !v.str("thread").isEmpty { model.run("back"); return }
                    notifications.openInbox = false
                }
                if !notifications.token.isEmpty && !model.busy {
                    model.run("push",["provider":notifications.provider,"token":notifications.token])
                    notifications.token = ""
                    return
                }
                if !v.str("newThread").isEmpty && !model.busy {
                    drawer = false
                    model.run("watch",["id":v.str("newThread")])
                    return
                }
                model.run("tick")
            } else if !v.str("pairCode").isEmpty { model.run("tick") }
        }
    }
    var login:some View {
        let validPhone = phone.count == 11
        return ScrollView {
            VStack(spacing:0) {
                CodeMark().frame(width:76,height:76)
                    .shadow(color:Color.blue.opacity(0.28),radius:14,y:6).padding(.top,52)
                Text("V9 Code").font(.system(size:32,weight:.bold)).padding(.top,18)
                Text("在手机上控制电脑里的智能体").font(.subheadline).foregroundStyle(.secondary).padding(.top,6)
                VStack(spacing:0) {
                    HStack(spacing:10) {
                        Text("+86").font(.body.weight(.medium)).foregroundStyle(.secondary).frame(width:44)
                        Divider().frame(height:22)
                        // no .telephoneNumber content type: iOS looks the phone's own numbers up when the keyboard first opens, a pause at the first digit
                        TextField("手机号",text:$phone).keyboardType(.phonePad)
                            .onChange(of:phone){ v in if v.count > 11 {phone = String(v.prefix(11))} }
                    }.padding(.horizontal,16).frame(height:54)
                    Divider().padding(.leading,16)
                    HStack(spacing:10) {
                        TextField("短信验证码",text:$code).keyboardType(.numberPad).textContentType(.oneTimeCode)
                            .onChange(of:code){ v in if v.count > 6 {code = String(v.prefix(6))} }
                        Button {
                            model.run("sms",["phone":phone])
                        } label:{
                            Text(smsLeft > 0 ? "\(smsLeft) 秒后重发" : "获取验证码").font(.subheadline.weight(.medium)).fixedSize()
                        }.disabled(!validPhone || smsLeft > 0)
                    }.padding(.horizontal,16).frame(height:54)
                }.background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:16)).padding(.top,34)
                Button { model.run("login",["phone":phone,"code":code]) } label:{
                    Text("登录").font(.body.weight(.semibold)).foregroundStyle(.white).frame(maxWidth:.infinity).frame(height:46)
                        .background(Color.blue.opacity(validPhone && code.count == 6 ? 1 : 0.35),in:RoundedRectangle(cornerRadius:12))
                }.buttonStyle(.plain).disabled(!validPhone || code.count != 6).padding(.top,16)
                HStack(spacing:12) {
                    Rectangle().fill(Color.secondary.opacity(0.25)).frame(height:1)
                    Text("或").font(.footnote).foregroundStyle(.secondary)
                    Rectangle().fill(Color.secondary.opacity(0.25)).frame(height:1)
                }.padding(.vertical,24)
                Button { Task {
                    let allowed = await AVCaptureDevice.requestAccess(for:.video)
                    if allowed && DataScannerViewController.isSupported && DataScannerViewController.isAvailable { scan = true }
                    else { cameraError = "相机不可用，请检查权限或使用短信登录" }
                }} label:{
                    Label("扫码登录",systemImage:"qrcode.viewfinder").font(.body.weight(.medium)).foregroundStyle(.blue).frame(maxWidth:.infinity).frame(height:46)
                        .background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:12))
                }.buttonStyle(.plain)
                Text("在电脑上点击用户头像上方的手机图标，会显示登录二维码").font(.caption).foregroundStyle(.secondary).multilineTextAlignment(.center).padding(.top,12)
                if !cameraError.isEmpty {Text(cameraError).font(.footnote).foregroundStyle(.red).multilineTextAlignment(.center).padding(.top,10)}
            }.padding(.horizontal,28).padding(.bottom,40).disabled(model.busy)
            // a tap on the empty part of the page puts the keyboard away; buttons and fields are not touched by it
            .background(Color.clear.contentShape(Rectangle()).onTapGesture {
                UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder),to:nil,from:nil,for:nil)
            })
        }.scrollDismissesKeyboard(.interactively)
        .toolbar {
            ToolbarItemGroup(placement:.keyboard) {
                Spacer()
                Button("完成"){UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder),to:nil,from:nil,for:nil)}
            }
        }
        .onReceive(Timer.publish(every:1,on:.main,in:.common).autoconnect()){_ in if smsLeft > 0 {smsLeft -= 1}}
        // the countdown starts when the code is really on its way, not when the button is tapped
        .onChange(of:model.state.str("note")) { note in if note == "验证码已发送" {smsLeft = 60} }
        .fullScreenCover(isPresented:$scan) {
            ScanScreen(close:{scan = false}) { ticket in scan = false; model.run("scan",["ticket":ticket]) }
        }
    }
    func settingIcon(_ symbol:String,_ tint:Color)->some View {
        Image(systemName:symbol).font(.system(size:15,weight:.semibold)).foregroundStyle(.white)
            .frame(width:30,height:30).background(tint.gradient,in:RoundedRectangle(cornerRadius:8))
    }
    /// One conversation: the agent's mark (with a dot while it works), the title, what it is doing or where it
    /// belongs, and what needs the user (approvals, questions).
    func sessionRow(_ t:Row,showProject:Bool)->some View {
        let busy = t["busy"] as? Bool == true
        let approvals = t["pending_approvals"] as? Int ?? 0
        let questions = (t["questions"] as? [Any] ?? []).count
        let operation = t.str("operation")
        let place = [showProject ? t.str("project") : "",t.str("botName").isEmpty ? t.str("agent") : t.str("botName")].filter {!$0.isEmpty}.joined(separator:" · ")
        return Button { openThread(t.str("id")) } label:{
            HStack(spacing:12) {
                ZStack(alignment:.bottomTrailing) {
                    if !t.str("botName").isEmpty {
                        BotFace(index:t["botAvatar"] as? Int ?? -1,name:t.str("botName"),size:42,round:true)
                    } else {
                        AgentMark(names:[t.str("agent"),t.str("agent_kind")],size:22).frame(width:42,height:42).background(Color(.secondarySystemBackground),in:Circle())
                    }
                    if busy {
                        Circle().fill(Color.blue).frame(width:13,height:13).overlay(Circle().stroke(Color(.systemBackground),lineWidth:2.5)).offset(x:2,y:2)
                    }
                }
                VStack(alignment:.leading,spacing:4) {
                    Text(t.str("title").isEmpty ? "新会话" : t.str("title")).font(.body.weight(.medium)).foregroundStyle(.primary).lineLimit(1)
                    if busy {
                        Text(operation.isEmpty ? "正在运行…" : operation).font(.caption).foregroundStyle(.blue).lineLimit(1)
                    } else if !place.isEmpty {
                        Text(place).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                }
                Spacer(minLength:8)
                if approvals > 0 {
                    Text("待审批 \(approvals)").font(.caption.weight(.semibold)).foregroundStyle(.white).padding(.horizontal,8).padding(.vertical,3).background(Color.orange,in:Capsule())
                } else if questions > 0 {
                    Text("待回答").font(.caption.weight(.semibold)).foregroundStyle(.white).padding(.horizontal,8).padding(.vertical,3).background(Color.blue,in:Capsule())
                } else {
                    Image(systemName:"chevron.right").font(.caption).foregroundStyle(.tertiary)
                }
            }.padding(.vertical,3)
        }.contextMenu { Button(role:.destructive){deleting = t} label:{Label("删除会话",systemImage:"trash")} }
        .swipeActions(edge:.trailing,allowsFullSwipe:false) { Button(role:.destructive){deleting = t} label:{Label("删除",systemImage:"trash")} }
    }
    /// The computer's bots: tap one to talk with it. What is said goes to the computer over the same encrypted
    /// channel as everything else (straight to it when the two can reach each other, else through the platform
    /// as ciphertext only), and the computer's bot answers.
    @ViewBuilder var botList:some View {
        let bots = v.list("bots")
        let connected = v["connected"] as? Bool == true && !agentMode
        Section {
            if bots.isEmpty {
                VStack(spacing:14) {
                    BotGlyph().stroke(style:StrokeStyle(lineWidth:2.2,lineCap:.round,lineJoin:.round)).foregroundStyle(.blue).frame(width:42,height:42)
                    if connected {
                        Text("电脑上还没有机器人").font(.headline)
                        Text("在电脑的客户端里添加机器人后，会显示在这里").font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    } else {
                        Text(agentMode ? "正在切换到电脑" : v.str("status")).multilineTextAlignment(.center)
                        if !agentMode { Button("查看电脑"){ navigate(3) }.buttonStyle(.bordered) }
                    }
                }.frame(maxWidth:.infinity).padding(.vertical,60).listRowSeparator(.hidden)
            }
            ForEach(bots.indices,id:\.self) { n in
                let b = bots[n]
                let working = b["working"] as? Bool == true
                Button { model.run("open_bot",["id":b.str("id")]) } label:{
                    HStack(spacing:14) {
                        BotFace(index:b["avatar"] as? Int ?? -1,name:b.str("name"),size:46,round:true)
                        VStack(alignment:.leading,spacing:4) {
                            Text(b.str("name")).font(.headline).foregroundStyle(.primary).lineLimit(1)
                            Text(working ? "工作中…" : (b["thread"] is String ? "空闲" : "还没有对话")).font(.caption).foregroundStyle(working ? Color.blue : .secondary)
                        }
                        Spacer()
                        Image(systemName:"chevron.right").font(.caption).foregroundStyle(.tertiary)
                    }.padding(.vertical,4)
                }
            }
        } footer: {
            if !bots.isEmpty {
                Text("对话内容端到端加密，只在这台手机和电脑之间传送。能直连时不经过平台，不能直连时平台只转发密文。").font(.caption2)
            }
        }
    }
    @ViewBuilder func content(_ i:Int)->some View {
        if i == 0 || i == 1 {
            Section {
                if i == 1 && project.isEmpty {
                    let all = v.list("threads")
                    let projects = v.list("projects").sorted {($0["pinned"] as? Bool == true ? 0 : 1) < ($1["pinned"] as? Bool == true ? 0 : 1)}
                    ForEach(projects.indices,id:\.self) { n in
                        let p = projects[n]
                        let mine = all.filter {$0.str("project_id") == p.str("id")}
                        let busy = mine.filter {$0["busy"] as? Bool == true}.count
                        let tint = [Color.blue,.indigo,.teal,.orange,.purple,.pink][Int(p.str("name").unicodeScalars.reduce(0){($0 &* 31 &+ $1.value) % 9973}) % 6]
                        Button { project = p.str("id") } label:{
                            HStack(spacing:14) {
                                Image(systemName:"folder.fill").font(.system(size:18)).foregroundStyle(.white)
                                    .frame(width:42,height:42).background(tint.gradient,in:RoundedRectangle(cornerRadius:12))
                                VStack(alignment:.leading,spacing:4) {
                                    HStack(spacing:6) {
                                        Text(p.str("name")).font(.headline).foregroundStyle(.primary).lineLimit(1)
                                        if p["pinned"] as? Bool == true {Image(systemName:"pin.fill").font(.caption2).foregroundStyle(.orange)}
                                    }
                                    Text(mine.isEmpty ? "还没有会话" : "\(mine.count) 个会话" + (busy > 0 ? " · \(busy) 个进行中" : "")).font(.caption).foregroundStyle(busy > 0 ? Color.blue : .secondary)
                                }
                                Spacer()
                                Image(systemName:"chevron.right").font(.caption).foregroundStyle(.tertiary)
                            }.padding(.vertical,4)
                        }
                    }
                    if v.list("projects").isEmpty {
                        VStack(spacing:12) {
                            Image(systemName:"folder.badge.plus").font(.system(size:38)).foregroundStyle(.blue)
                            Text("暂无项目").font(.headline)
                            Text("在电脑上添加项目后，会显示在这里").font(.footnote).foregroundStyle(.secondary)
                        }.frame(maxWidth:.infinity).padding(.vertical,60).listRowSeparator(.hidden)
                    }
                } else {
                    if i == 1 { Button {project = ""} label:{Label("全部项目",systemImage:"chevron.left").font(.subheadline)} }
                    let threads = v.list("threads").filter { i == 0 || $0.str("project_id") == project }
                    if threads.isEmpty {
                        VStack(spacing:14) {
                            Image(systemName:"bubble.left.and.bubble.right").font(.system(size:38)).foregroundStyle(.blue)
                            if agentMode {
                                Text(v.list("platformAgents").isEmpty ? "管理员还没有给你分配平台智能体" : "还没有对话").multilineTextAlignment(.center)
                                if !v.list("platformAgents").isEmpty { Button("新建对话"){ model.run("new_thread") }.buttonStyle(.bordered) }
                            } else {
                                Text(v["connected"] as? Bool == true ? "暂无会话" : v.str("status")).multilineTextAlignment(.center)
                                if v["connected"] as? Bool != true { Button("查看电脑"){ navigate(3) }.buttonStyle(.bordered) }
                            }
                        }.frame(maxWidth:.infinity).padding(.vertical,60).listRowSeparator(.hidden)
                    }
                    let needs = threads.filter {($0["pending_approvals"] as? Int ?? 0) > 0 || !($0["questions"] as? [Any] ?? []).isEmpty}
                    let needIds = Set(needs.map {$0.str("id")})
                    let running = threads.filter {$0["busy"] as? Bool == true && !needIds.contains($0.str("id"))}
                    let runIds = Set(running.map {$0.str("id")})
                    let rest = threads.filter {!needIds.contains($0.str("id")) && !runIds.contains($0.str("id"))}
                    let groups = [("需要你处理",needs),("进行中",running),(needs.isEmpty && running.isEmpty ? "" : "最近会话",rest)]
                    ForEach(groups.indices,id:\.self) { g in
                        if !groups[g].1.isEmpty {
                            if !groups[g].0.isEmpty {
                                Text(groups[g].0).font(.footnote.weight(.semibold)).foregroundStyle(.secondary)
                                    .listRowSeparator(.hidden).padding(.top,g == 0 ? 0 : 8)
                            }
                            ForEach(groups[g].1.indices,id:\.self) { n in sessionRow(groups[g].1[n],showProject:i == 0) }
                        }
                    }
                }
            }
        } else if i == 4 {
            botList
        } else if i == 2 {
            let messages = v["messages"] as? [String] ?? []
            if messages.isEmpty { Text("暂无新消息") }
            ForEach(messages.indices,id:\.self){ n in Label(messages[n],systemImage:"bell") }
        } else {
            Section {
                HStack(spacing:14) {
                    avatar.scaleEffect(1.4).frame(width:58,height:58)
                    VStack(alignment:.leading,spacing:4) {
                        Text(v.str("user")).font(.title3.bold()).lineLimit(1)
                    }
                }.padding(.vertical,8)
            }
            Section {
                Picker("工作模式",selection:Binding(get:{agentMode ? "agent" : "computer"},set:{ value in
                    if value != (agentMode ? "agent" : "computer") { project = ""; model.run("mode",["value":value]) }
                })) {
                    Text("控制电脑").tag("computer")
                    Text("平台智能体").tag("agent")
                }.pickerStyle(.segmented)
            } header: {Text("工作模式")} footer: {Text(agentMode ? "直接和平台提供的智能体对话，不需要电脑在线。" : "连接你的电脑，在手机上操作电脑里的智能体。")}
            if agentMode {
                Section {
                    let agents = v.list("platformAgents")
                    if agents.isEmpty {
                        Text("管理员还没有给你分配平台智能体。").font(.footnote).foregroundStyle(.secondary)
                    }
                    ForEach(agents.indices,id:\.self) { n in
                        let a = agents[n]
                        Button { tab = 0; model.run("new_thread",["agent":a.str("id")]) } label: {
                            HStack(spacing:12) {
                                AgentMark(names:[a.str("name"),a.str("agent")],size:22).frame(width:36,height:32)
                                VStack(alignment:.leading,spacing:2) {
                                    Text(a.str("name")).foregroundStyle(Color.primary)
                                    Text("新建对话").font(.caption).foregroundStyle(.secondary)
                                }
                                Spacer()
                                Image(systemName:"plus.circle.fill").foregroundStyle(.blue)
                            }.padding(.vertical,3)
                        }
                    }
                } header: {Text("平台智能体")} footer: {Text("对话数据经平台转发给智能体，不显示服务器地址。暂不支持图片和语音，请输入文字。")}
            } else {
            Section {
                let mode = v.str("status")
                let direct = mode.hasSuffix("直连")
                let linked = direct || mode == "平台中继"
                HStack(spacing:12) {
                    settingIcon(direct ? "bolt.horizontal.fill" : "antenna.radiowaves.left.and.right",linked ? (direct ? .green : .orange) : .gray)
                    VStack(alignment:.leading,spacing:2) {
                        Text("连接状态").font(.body)
                        Text(linked ? (direct ? "数据在手机和电脑之间直接传输" : "数据经平台加密转发") : (mode.isEmpty ? "未连接" : mode)).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                    }
                    Spacer()
                    if linked {
                        Text(mode).font(.caption.weight(.semibold)).foregroundStyle(direct ? Color.green : Color.orange)
                            .padding(.horizontal,9).padding(.vertical,4).background((direct ? Color.green : Color.orange).opacity(0.12),in:Capsule())
                    }
                }.padding(.vertical,3)
                if v.list("devices").isEmpty {
                    Text("没有可连接的电脑。请在电脑上登录同一账号并开启远程控制。").font(.footnote).foregroundStyle(.secondary)
                }
                ForEach(v.list("devices").indices,id:\.self) { n in
                    let d = v.list("devices")[n]
                    let online = d["online"] as? Bool == true && d["allow_remote"] as? Bool == true
                    let current = v.str("host") == d.str("id")
                    Button { project = "";model.run("connect",["id":d.str("id")]) } label: {
                        HStack(spacing:12) {
                            DeviceMark(icon:d.str("device_icon"),platform:d.str("platform"),size:32).opacity(online ? 1 : 0.45).frame(width:36,height:32)
                            VStack(alignment:.leading,spacing:2) {
                                Text(d.str("name")).foregroundStyle(Color.primary)
                                Text(online ? (current ? "已连接" : "在线") : (d["online"] as? Bool == true ? "未开启远程控制" : "离线")).font(.caption)
                                    .foregroundStyle(current ? Color.green : .secondary)
                            }
                            Spacer()
                            if current {Image(systemName:"checkmark.circle.fill").foregroundStyle(.green)}
                            else if online {Text("连接").font(.subheadline).foregroundStyle(.blue)}
                        }.padding(.vertical,3)
                    }.disabled(!online)
                }
            } header: {Text("我的电脑")} footer: {Text("可连接已登录同一账号、在线且允许远程控制的电脑。")}
            }
            Section {
                HStack(spacing:12) {
                    settingIcon("bell.badge.fill",.red)
                    VStack(alignment:.leading,spacing:2) {
                        Text("后台通知")
                        Text(notifications.notice.isEmpty ? (v.str("push").isEmpty ? "未开启" : "已开启 · 团队 @、待办、审批会推送到此设备") : notifications.notice)
                            .font(.caption).foregroundStyle(.secondary).lineLimit(3)
                    }
                    Spacer()
                    Toggle("",isOn:Binding(get:{!v.str("push").isEmpty},set:{ on in
                        if on {Task { await notifications.enable() }}
                        else {
                            notifications.disable()
                            model.run("push",["provider":notifications.provider,"token":""])
                        }
                    })).labelsHidden()
                }.padding(.vertical,3)
            } header: {Text("通知")}
            Section {
                HStack {Text("版本");Spacer();Text({ let info = Bundle.main.infoDictionary; return "\(info?["CFBundleShortVersionString"] as? String ?? "1.0") (\(info?["CFBundleVersion"] as? String ?? "1"))" }()).foregroundStyle(.secondary)}
            } header: {Text("关于")}
            Section {
                Button(role:.destructive){notifications.disable();phone="";code="";tab=0;project="";model.run("logout")} label:{Text("退出登录").frame(maxWidth:.infinity)}
            }
        }
    }
    @State private var following = true
    /// While a jump to the newest message is settling, leaving the end marker must not count as scrolling away.
    @State private var settleUntil = Date.distantPast
    /// A lazy stack only knows the heights of rows it has laid out, so one jump can land far up in the history:
    /// jump again as the rows below get measured.
    private func jumpToEnd(_ proxy:ScrollViewProxy) {
        settleUntil = Date().addingTimeInterval(1.0)
        following = true
        for delay in [0.0,0.08,0.25,0.5,0.9] {
            DispatchQueue.main.asyncAfter(deadline:.now()+delay) {
                if following {proxy.scrollTo("end",anchor:.bottom)}
            }
        }
    }
    @State private var showChoices = false
    var chat:some View {
        let messages=v.list("items")
        return VStack(spacing:0) {
            if showChoices {
                ChoiceBar(model:model,thread:v.str("thread")).padding(.horizontal,12).padding(.bottom,6).background(.regularMaterial)
            }
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment:.leading,spacing:14) {
                        // the bots of this conversation float over the top: room for them before the first message
                        // (always there, only its height changes: a row that comes and goes at the head of a lazy stack
                        // makes it lose its layout, and the list is blank until it is scrolled)
                        Color.clear.frame(height:v.list("participants").isEmpty ? 0 : 88).padding(.top,-14).id("top")
                        // command and plan steps are shown live in the run bar above the message box, not in the list
                        ForEach(messages.indices.filter{messages[$0].str("role") != "Tool" && messages[$0].str("role") != "Plan"},id:\.self) { n in
                            let item = messages[n]
                            if !item.str("voice").isEmpty {
                                VoiceBubble(item:item,clips:model.clips) { mode in
                                    model.run("voice",["thread":v.str("thread"),"name":item.str("voice"),"mode":mode])
                                }
                            } else if item.str("role") == "Tool" || item.str("role") == "Plan" {
                                WorkStep(item:item,live:!v.str("activity").isEmpty)
                                    .id(item.str("id")+"-"+String(n)+"-"+v.str("thread"))
                            } else if item.str("role") == "Elapsed" {
                                Label(item.str("text"),systemImage:"clock").font(.caption).foregroundStyle(.secondary)
                            } else if item["note"] as? Bool == true {
                                // a plain note of the computer ("handed to a bot")
                                Text(item.str("text")).font(.caption).foregroundStyle(.secondary).frame(maxWidth:.infinity,alignment:.leading)
                            } else if !item.str("bot").isEmpty {
                                // a bot of the computer speaking: its face and name, the words in a bubble
                                BotBubble(item:item)
                            } else if let images = item["images"] as? [String] {
                                ForEach(images,id:\.self) { id in
                                    ChatPicture(key:id).id(id).frame(maxWidth:.infinity,alignment:.trailing)
                                }
                            } else {
                            let mine = item.str("role") == "User"
                            VStack(alignment:.leading) {
                                if !mine, let blocks = item["blocks"] as? [Row], !blocks.isEmpty {
                                    MarkdownView(blocks:blocks)
                                    ForEach((item["files"] as? [Row] ?? []).indices,id:\.self) { n in
                                        FileCard(file:(item["files"] as? [Row] ?? [])[n]).padding(.top,6)
                                    }
                                } else {
                                    Text(item.str("text")).lineSpacing(5).foregroundStyle(mine ? Color.white : Color.primary)
                                }
                                if let p = item["permission"] as? Row {
                                    if !p.str("answer").isEmpty {
                                        Label("已处理 · "+p.str("answer"),systemImage:"checkmark.circle").font(.footnote).foregroundStyle(.secondary)
                                    } else if (v["approval"] as? Row)?.str("req") == p.str("req") {
                                        Button("查看审批"){approvalOpen = true}
                                    }
                                }
                            }.contextMenu { Button {UIPasteboard.general.string = item.str("text")} label:{Label("复制",systemImage:"doc.on.doc")} }
                            .padding(15).background(mine ? Color(red:0.02,green:0.34,blue:0.98) : Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:19)).padding(.leading,mine ? 46 : 0).frame(maxWidth:.infinity,alignment:mine ? .trailing : .leading)
                            }
                        }
                        Color.clear.frame(height:1).id("end").onAppear {following = true}.onDisappear {if Date() >= settleUntil {following = false}}
                    }.padding(12)
                }.scrollDismissesKeyboard(.interactively)
                .simultaneousGesture(TapGesture().onEnded{UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder),to:nil,from:nil,for:nil)})
                .onAppear {jumpToEnd(proxy)}.onChange(of:messages.count){_ in if following {jumpToEnd(proxy)}}.onChange(of:v.str("thread")){_ in jumpToEnd(proxy)}
                .overlay {
                    // the conversation was asked for and has not come yet
                    if v["loading"] as? Bool == true && messages.isEmpty {
                        VStack(spacing:10) {ProgressView();Text("正在加载对话…").font(.footnote).foregroundStyle(.secondary)}
                    }
                }
                .overlay(alignment:.top) {
                    let bots = v.list("participants")
                    if !bots.isEmpty {
                        BotStrip(bots:bots) { thread in if !thread.isEmpty {openThread(thread)} }.padding(.top,4)
                    }
                }
                .overlay(alignment:.bottom) {
                    if !following {
                        Button {withAnimation {proxy.scrollTo("end",anchor:.bottom)}} label:{
                            Image(systemName:"arrow.down").font(.system(size:16,weight:.semibold)).foregroundStyle(.primary)
                                .frame(width:40,height:40).background(.regularMaterial,in:Circle())
                                .overlay(Circle().stroke(.primary.opacity(0.1))).shadow(color:.black.opacity(0.12),radius:6,y:2)
                        }.padding(.bottom,10).accessibilityLabel("回到最新消息").transition(.opacity)
                    }
                }
            }
            if let approval = v["approval"] as? Row {
                let waiting = approval["waiting"] as? Bool == true
                Button {approvalOpen = true} label:{
                    HStack(spacing:10) {
                        Image(systemName:"shield.lefthalf.filled").foregroundStyle(.orange)
                        VStack(alignment:.leading,spacing:3) {
                            Text(waiting ? "正在等待电脑确认" : (agentMode ? "智能体请求执行操作" : "电脑操作待审批")).font(.subheadline.bold())
                            Text(approval.str("title")).lineLimit(2).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        if waiting {ProgressView()} else {Text("查看").foregroundStyle(.blue)}
                    }.padding(12).background(Color.orange.opacity(0.10),in:RoundedRectangle(cornerRadius:14))
                }.buttonStyle(.plain).padding(.horizontal,10)
                .sheet(isPresented:$approvalOpen){
                    ApprovalPanel(model:model,request:approval,thread:v.str("thread"),host:v.str("host"))
                        .presentationDetents([.medium,.large])
                }
                .onDisappear {approvalOpen = false}
            }
            if let question = pendingQuestions.first {
                Button {questionOpen = true} label:{
                    HStack(spacing:10) {
                        Image(systemName:"questionmark.circle.fill").foregroundStyle(.blue)
                        VStack(alignment:.leading,spacing:3) {
                            Text(pendingQuestions.count > 1 ? "智能体有 \(pendingQuestions.count) 个问题待回答" : "智能体在等你回答").font(.subheadline.bold())
                            Text(question.str("title")).lineLimit(2).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Text("回答").foregroundStyle(.blue)
                    }.padding(12).background(Color.blue.opacity(0.08),in:RoundedRectangle(cornerRadius:14))
                }.buttonStyle(.plain).padding(.horizontal,10)
                .sheet(isPresented:$questionOpen){
                    QuestionPanel(model:model,thread:v.str("thread"),question:question,count:pendingQuestions.count)
                        .id(question.str("title")).presentationDetents([.medium,.large])
                }
                .onChange(of:question.str("title")){_ in questionOpen = true}
                .onAppear {questionOpen = true}
                .onDisappear {questionOpen = false}
            }
            Composer(model:model, thread:v.str("thread")).id(v.str("thread"))
        }
    }
    /// What the agent is waiting on in the open thread (the computer lists them while the turn runs).
    var pendingQuestions:[Row] {
        (v.list("threads").first {$0.str("id") == v.str("thread")}?["questions"] as? [Row]) ?? []
    }
}
struct Scanner:UIViewControllerRepresentable {
    /// Where in the view the code is looked for (the frame on the screen); empty: everywhere.
    var region:CGRect = .zero
    let receive:(String)->Void
    class Delegate:NSObject, DataScannerViewControllerDelegate {
        let receive:(String)->Void
        init(_ f:@escaping(String)->Void){receive=f}
        func dataScanner(_ scanner:DataScannerViewController,didAdd addedItems:[RecognizedItem],allItems:[RecognizedItem]){
            for case .barcode(let b) in addedItems {
                if let text = b.payloadStringValue { scanner.stopScanning();receive(text);return }
            }
        }
    }
    func makeCoordinator()->Delegate {Delegate(receive)}
    func makeUIViewController(context:Context)->DataScannerViewController {
        // no yellow box and no "Slow down." of the system: the page draws its own frame and hint
        let c = DataScannerViewController(recognizedDataTypes:[.barcode(symbologies:[.qr])],qualityLevel:.balanced,recognizesMultipleItems:false,isHighFrameRateTrackingEnabled:false,isPinchToZoomEnabled:true,isGuidanceEnabled:false,isHighlightingEnabled:false)
        c.delegate=context.coordinator
        DispatchQueue.main.async { try? c.startScanning() }
        return c
    }
    func updateUIViewController(_ c:DataScannerViewController,context:Context){
        if !region.isEmpty { c.regionOfInterest = region }
    }
}

/// The scan page: the camera full screen, a back arrow and the title, a square frame with four corner brackets and a hint,
/// a line with a trail of grid sweeping down the whole width, and two round buttons (the torch, a picture from the album).
private struct ScanScreen:View {
    let close:()->Void
    let receive:(String)->Void
    @State private var torch = false
    @State private var album:PhotosPickerItem?
    @State private var notice = ""
    private func setTorch(_ on:Bool) {
        guard let device = AVCaptureDevice.default(for:.video), device.hasTorch, (try? device.lockForConfiguration()) != nil else {return}
        device.torchMode = on ? .on : .off
        device.unlockForConfiguration()
    }
    /// The QR code in a picture of the album.
    private func code(in image:UIImage)->String? {
        guard let cg = image.cgImage else {return nil}
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        try? VNImageRequestHandler(cgImage:cg,options:[:]).perform([request])
        return request.results?.compactMap {$0.payloadStringValue}.first
    }
    private func round(_ symbol:String,_ title:String,_ on:Bool = false,_ action:@escaping ()->Void)->some View {
        Button(action:action) {
            VStack(spacing:8) {
                Image(systemName:symbol).font(.system(size:21,weight:.regular)).foregroundStyle(.white)
                    .frame(width:46,height:46).background(Circle().fill(Color.white.opacity(on ? 0.55 : 0.37)))
                Text(title).font(.system(size:12)).foregroundStyle(.white)
            }
        }.buttonStyle(.plain)
    }
    var body:some View {
        GeometryReader { geo in
            let w = geo.size.width, h = geo.size.height
            let side = min(w*0.68,300)
            let box = CGRect(x:(w-side)/2,y:(h-side)/2,width:side,height:side)
            ZStack {
                Scanner(region:box,receive:receive)
                // everything but the frame is dimmed
                Path { p in p.addRect(CGRect(x:0,y:0,width:w,height:h)); p.addRect(box) }
                    .fill(Color.black.opacity(0.41),style:FillStyle(eoFill:true)).allowsHitTesting(false)
                // the scan: from the top of the frame down to above the buttons, the whole width, then again
                TimelineView(.animation) { tick in
                    Canvas { ctx,size in
                        let t = CGFloat(tick.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy:2.6)/2.6)
                        let from = box.minY, to = size.height*0.756
                        let y = from+(to-from)*t
                        let fade = min(1,t*12,(1-t)*12)
                        let band:CGFloat = 46, cell:CGFloat = 9
                        let top = max(from,y-band)
                        let clip = Path(CGRect(x:0,y:top,width:size.width,height:y-top))
                        ctx.drawLayer { l in
                            l.clip(to:clip)
                            l.fill(Path(CGRect(x:0,y:y-band,width:size.width,height:band)),with:.linearGradient(Gradient(colors:[.white.opacity(0),.white.opacity(0.27*fade)]),startPoint:CGPoint(x:0,y:y-band),endPoint:CGPoint(x:0,y:y)))
                            var grid = Path()
                            var x = cell/2
                            while x < size.width { grid.move(to:CGPoint(x:x,y:y-band)); grid.addLine(to:CGPoint(x:x,y:y)); x += cell }
                            var gy = y
                            while gy > y-band { grid.move(to:CGPoint(x:0,y:gy)); grid.addLine(to:CGPoint(x:size.width,y:gy)); gy -= cell }
                            l.stroke(grid,with:.linearGradient(Gradient(colors:[.white.opacity(0),.white.opacity(0.78*fade)]),startPoint:CGPoint(x:0,y:y-band),endPoint:CGPoint(x:0,y:y)),lineWidth:0.5)
                        }
                        var line = Path(); line.move(to:CGPoint(x:0,y:y)); line.addLine(to:CGPoint(x:size.width,y:y))
                        ctx.stroke(line,with:.color(.white.opacity(fade)),lineWidth:1)
                    }
                }.allowsHitTesting(false)
                // the corners
                Path { p in
                    let arm:CGFloat = 17, r:CGFloat = 8
                    for (cx,cy,sx,sy) in [(box.minX,box.minY,1.0,1.0),(box.maxX,box.minY,-1.0,1.0),(box.minX,box.maxY,1.0,-1.0),(box.maxX,box.maxY,-1.0,-1.0)] as [(CGFloat,CGFloat,CGFloat,CGFloat)] {
                        p.move(to:CGPoint(x:cx,y:cy+sy*arm)); p.addLine(to:CGPoint(x:cx,y:cy+sy*r))
                        p.addQuadCurve(to:CGPoint(x:cx+sx*r,y:cy),control:CGPoint(x:cx,y:cy))
                        p.addLine(to:CGPoint(x:cx+sx*arm,y:cy))
                    }
                }.stroke(Color.white,style:StrokeStyle(lineWidth:2.5,lineCap:.round,lineJoin:.round)).allowsHitTesting(false)
                Text("请将二维码对准扫码框中心").font(.system(size:14)).foregroundStyle(.white)
                    .position(x:w/2,y:box.maxY+34).allowsHitTesting(false)
                if !notice.isEmpty {
                    Text(notice).font(.footnote).foregroundStyle(.white).padding(.horizontal,14).padding(.vertical,9)
                        .background(Color.black.opacity(0.6),in:Capsule()).position(x:w/2,y:box.minY-36)
                }
                // the top: back arrow and the title
                ZStack {
                    Text("扫描二维码").font(.system(size:18)).foregroundStyle(.white)
                    HStack {
                        Button(action:close) {
                            Image(systemName:"chevron.left").font(.system(size:20,weight:.medium)).foregroundStyle(.white).frame(width:48,height:48).contentShape(Rectangle())
                        }.accessibilityLabel("返回")
                        Spacer()
                    }
                }.frame(height:48).frame(maxHeight:.infinity,alignment:.top).padding(.top,geo.safeAreaInsets.top)
                // the bottom: the torch on the left, the album on the right
                HStack(spacing:0) {
                    round(torch ? "flashlight.on.fill" : "flashlight.off.fill","手电筒",torch) { torch.toggle(); setTorch(torch) }.frame(maxWidth:.infinity)
                    PhotosPicker(selection:$album,matching:.images) {
                        VStack(spacing:8) {
                            Image(systemName:"photo").font(.system(size:21)).foregroundStyle(.white).frame(width:46,height:46).background(Circle().fill(Color.white.opacity(0.37)))
                            Text("相册").font(.system(size:12)).foregroundStyle(.white)
                        }
                    }.frame(maxWidth:.infinity)
                }.position(x:w/2,y:h*0.85)
            }.frame(width:w,height:h)
        }.ignoresSafeArea().background(Color.black.ignoresSafeArea()).preferredColorScheme(.dark)
        .onChange(of:album) { item in
            guard let item else {return}
            Task {
                let data = try? await item.loadTransferable(type:Data.self)
                await MainActor.run {
                    album = nil
                    if let data, let image = UIImage(data:data), let text = code(in:image) { receive(text) }
                    else {
                        notice = "图片中没有找到二维码"
                        DispatchQueue.main.asyncAfter(deadline:.now()+2) { notice = "" }
                    }
                }
            }
        }
        .onDisappear { if torch { setTorch(false) } }
    }
}

private struct ChatPicture: View {
    let key: String
    /// In an agent's reply the picture sits at the left and may be wider than the ones you sent.
    var leading = false
    @State private var picture: UIImage?
    @State private var failed = false
    @State private var expanded = false

    // an NSCache is safe to use from any thread
    nonisolated(unsafe) private static let cache:NSCache<NSString,UIImage> = {
        let cache=NSCache<NSString,UIImage>();cache.totalCostLimit=24*1024*1024;return cache
    }()
    static func load(_ key:String, limit:Int) async -> UIImage? {
        if limit==760, let cached=cache.object(forKey:key as NSString) {return cached}
        // a picture of the computer or the web comes after a request: ask again until it is there
        let remote = key.hasPrefix("file:") || key.hasPrefix("url:")
        for _ in 0..<(remote ? 60 : 1) {
            let (result,pending) = await Task.detached(priority:.userInitiated) { () -> (UIImage?,Bool) in
                guard let request = try? JSONEncoder().encode(["op":"image","id":key]),
                      let ptr = String(decoding:request,as:UTF8.self).withCString({v9_call($0)}) else { return (nil,false) }
                defer {v9_free(ptr)}
                let encoded = String(cString:ptr)
                if encoded.isEmpty {return (nil,remote)}
                guard let data = Data(base64Encoded:encoded),
                      let source = CGImageSourceCreateWithData(data as CFData,nil) else {return (nil,false)}
                let options: [CFString:Any] = [kCGImageSourceCreateThumbnailFromImageAlways:true,
                    kCGImageSourceCreateThumbnailWithTransform:true,kCGImageSourceShouldCacheImmediately:true,
                    kCGImageSourceThumbnailMaxPixelSize:limit]
                guard let image = CGImageSourceCreateThumbnailAtIndex(source,0,options as CFDictionary) else {return (nil,false)}
                let made=UIImage(cgImage:image)
                if limit==760 {cache.setObject(made,forKey:key as NSString,cost:image.bytesPerRow*image.height)}
                return (made,false)
            }.value
            if let result {return result}
            if !pending || Task.isCancelled {return nil}
            try? await Task.sleep(nanoseconds:400_000_000)
        }
        return nil
    }
    var body:some View {
        Group {
            if let picture {
                Button {expanded = true} label:{
                    Image(uiImage:picture).resizable().scaledToFit().frame(maxWidth:leading ? 320 : 245,maxHeight:leading ? 340 : 260,alignment:leading ? .leading : .trailing)
                }.buttonStyle(.plain).clipShape(RoundedRectangle(cornerRadius:15)).accessibilityLabel("查看大图")
            } else if failed { Label("图片无法加载",systemImage:"photo").foregroundStyle(.secondary) }
            else {ProgressView().frame(width:170,height:120)}
        }.task(id:key) {
            guard picture == nil else { return }
            let result = await Self.load(key,limit:760)
            if !Task.isCancelled {picture = result;failed = result == nil}
        }.fullScreenCover(isPresented:$expanded) {
            if let picture { PictureViewer(key:key,thumbnail:picture) }
        }
    }
}
private struct PictureViewer: View {
    let key:String
    let thumbnail:UIImage
    @Environment(\.dismiss) var dismiss
    @State private var detail:UIImage?
    var body:some View {
        ZStack(alignment:.topTrailing) {
            Color.black.ignoresSafeArea()
            ZoomPicture(image:detail ?? thumbnail)
            Button {dismiss()} label:{
                Image(systemName:"xmark.circle.fill").font(.title).foregroundStyle(.white,.gray).padding()
            }.accessibilityLabel("关闭图片")
        }.task { detail = await ChatPicture.load(key,limit:4096) }
    }
}
private struct ZoomPicture: UIViewRepresentable {
    let image:UIImage
    final class Coordinator:NSObject,UIScrollViewDelegate {
        let view = UIImageView()
        func viewForZooming(in scrollView:UIScrollView)->UIView? {view}
    }
    func makeCoordinator()->Coordinator {Coordinator()}
    func makeUIView(context:Context)->UIScrollView {
        let scroll = UIScrollView()
        scroll.delegate = context.coordinator
        scroll.maximumZoomScale = 8
        let view = context.coordinator.view
        view.frame = scroll.bounds
        view.autoresizingMask = [.flexibleWidth,.flexibleHeight]
        view.contentMode = .scaleAspectFit
        scroll.addSubview(view)
        return scroll
    }
    func updateUIView(_ scroll:UIScrollView,context:Context) {context.coordinator.view.image = image}
}

/// An agent reply drawn from the blocks that `mobile/core` splits it into (same on iOS and Android).
struct PreviewItem:Identifiable {
    let id = UUID()
    let url:URL
}

/// Fetches a file the agent named from the computer (it comes through the encrypted channel, in the core), puts it in
/// a temporary folder and hands it to the system preview.
@MainActor final class FileOpener:ObservableObject {
    @Published var loading:String?
    @Published var preview:PreviewItem?
    @Published var failure = ""
    func open(_ path:String) {
        guard loading == nil else {return}
        let name = (path as NSString).lastPathComponent
        loading = name
        Task {
            defer {loading = nil}
            for _ in 0..<150 {
                let encoded = await Task.detached(priority:.userInitiated) { () -> String in
                    guard let request = try? JSONEncoder().encode(["op":"image","id":"file:"+path]),
                          let ptr = String(decoding:request,as:UTF8.self).withCString({v9_call($0)}) else {return "!"}
                    defer {v9_free(ptr)}
                    return String(cString:ptr)
                }.value
                if encoded == "!" {failure = "文件不存在、超过 20 MB，或出于安全不允许在手机上查看";return}
                if !encoded.isEmpty {
                    guard let data = Data(base64Encoded:encoded) else {failure = "文件内容无效";return}
                    let folder = FileManager.default.temporaryDirectory.appendingPathComponent("v9-files").appendingPathComponent(UUID().uuidString)
                    do {
                        try FileManager.default.createDirectory(at:folder,withIntermediateDirectories:true)
                        let url = folder.appendingPathComponent(name)
                        try data.write(to:url)
                        preview = PreviewItem(url:url)
                    } catch {failure = "无法保存文件"}
                    return
                }
                try? await Task.sleep(nanoseconds:400_000_000)
            }
            failure = "电脑没有响应，请确认电脑端在线"
        }
    }
}

struct QuickLookView:UIViewControllerRepresentable {
    let url:URL
    final class Source:NSObject,QLPreviewControllerDataSource {
        let url:URL
        init(_ url:URL) {self.url = url}
        func numberOfPreviewItems(in controller:QLPreviewController)->Int {1}
        func previewController(_ controller:QLPreviewController,previewItemAt index:Int)->QLPreviewItem {url as NSURL}
    }
    func makeCoordinator()->Source {Source(url)}
    func makeUIViewController(context:Context)->UINavigationController {
        let controller = QLPreviewController()
        controller.dataSource = context.coordinator
        return UINavigationController(rootViewController:controller)
    }
    func updateUIViewController(_ controller:UINavigationController,context:Context) {}
}

/// A file of the computer an agent's reply names: tap to look at it (or hand it to another app).
private struct FileCard:View {
    let file:Row
    @EnvironmentObject var opener:FileOpener
    private var symbol:String {
        switch ((file.str("path") as NSString).pathExtension).lowercased() {
        case "pdf": return "doc.richtext"
        case "png","jpg","jpeg","gif","webp","heic": return "photo"
        case "zip","gz","tar","7z": return "doc.zipper"
        case "xls","xlsx","csv": return "tablecells"
        case "swift","rs","py","js","ts","kt","java","c","h","go","json","yaml","yml","toml","sh": return "chevron.left.forwardslash.chevron.right"
        default: return "doc.text"
        }
    }
    var body:some View {
        Button {opener.open(file.str("path"))} label:{
            HStack(spacing:12) {
                Image(systemName:symbol).font(.system(size:20)).foregroundStyle(.blue).frame(width:40,height:40)
                    .background(Color.blue.opacity(0.1),in:RoundedRectangle(cornerRadius:10))
                VStack(alignment:.leading,spacing:2) {
                    Text(file.str("name")).font(.subheadline.weight(.medium)).foregroundStyle(.primary).lineLimit(1)
                    Text("点击从电脑取回并查看").font(.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength:6)
                Image(systemName:"arrow.down.circle").foregroundStyle(.secondary)
            }.padding(10).background(Color(.tertiarySystemBackground),in:RoundedRectangle(cornerRadius:12))
        }.buttonStyle(.plain)
    }
}

private struct MarkdownView:View {
    let blocks:[Row]
    private func inline(_ text:String)->Text {
        guard var a = try? AttributedString(markdown:text,options:.init(interpretedSyntax:.inlineOnlyPreservingWhitespace)) else { return Text(text) }
        // bare addresses open as well
        if let detector = try? NSDataDetector(types:NSTextCheckingResult.CheckingType.link.rawValue) {
            let plain = String(a.characters)
            for m in detector.matches(in:plain,range:NSRange(plain.startIndex...,in:plain)) {
                guard let url = m.url, let r = Range(m.range,in:plain),
                      let lo = AttributedString.Index(r.lowerBound,within:a), let hi = AttributedString.Index(r.upperBound,within:a),
                      a[lo..<hi].link == nil else {continue}
                a[lo..<hi].link = url
            }
        }
        return Text(a)
    }
    private func headingFont(_ level:Int)->Font {
        switch level { case 1: return .title2.bold(); case 2: return .title3.bold(); case 3: return .headline; default: return .subheadline.bold() }
    }
    var body:some View {
        VStack(alignment:.leading,spacing:8) {
            ForEach(blocks.indices,id:\.self) { n in
                let b = blocks[n]
                switch b.str("k") {
                case "h": inline(b.str("t")).font(headingFont(b["l"] as? Int ?? 3)).padding(.top,4)
                case "li":
                    HStack(alignment:.firstTextBaseline,spacing:6) {
                        Text(b.str("m")).foregroundStyle(.secondary)
                        inline(b.str("t")).lineSpacing(4)
                    }.padding(.leading,CGFloat((b["d"] as? Int ?? 0)*16))
                case "code":
                    ScrollView(.horizontal,showsIndicators:false) {
                        Text(b.str("t")).font(.system(.footnote,design:.monospaced)).padding(10)
                    }.background(Color(.tertiarySystemBackground),in:RoundedRectangle(cornerRadius:10))
                case "quote":
                    HStack(spacing:8) {
                        Rectangle().fill(Color.secondary.opacity(0.4)).frame(width:3)
                        inline(b.str("t")).foregroundStyle(.secondary)
                    }.fixedSize(horizontal:false,vertical:true)
                case "table":
                    let rows = b["rows"] as? [[String]] ?? []
                    ScrollView(.horizontal,showsIndicators:false) {
                        Grid(alignment:.leading,horizontalSpacing:14,verticalSpacing:6) {
                            ForEach(rows.indices,id:\.self) { r in
                                GridRow { ForEach(rows[r].indices,id:\.self) { c in inline(rows[r][c]).font(r == 0 ? .footnote.bold() : .footnote) } }
                                if r == 0 { Divider() }
                            }
                        }.padding(10)
                    }.background(Color(.tertiarySystemBackground),in:RoundedRectangle(cornerRadius:10))
                case "img": ChatPicture(key:b.str("key"),leading:true).id(b.str("key")).frame(maxWidth:.infinity,alignment:.leading)
                case "hr": Divider()
                default: inline(b.str("t")).lineSpacing(5)
                }
            }
        }.frame(maxWidth:.infinity,alignment:.leading)
    }
}

/// The account picture, kept on disk (the Caches folder) so it shows at once on the next launch and without
/// a network; fetched again when its address changes.
struct AvatarImage<Content:View>:View {
    let url:URL
    @ViewBuilder let content:(UIImage?)->Content
    @State private var image:UIImage?
    private var file:URL {
        let name = String(url.absoluteString.unicodeScalars.reduce(UInt64(5381)){($0 &* 33) &+ UInt64($1.value)},radix:16)
        return FileManager.default.urls(for:.cachesDirectory,in:.userDomainMask)[0].appendingPathComponent("avatar-"+name)
    }
    var body:some View {
        content(image).task(id:url) {
            if let data = try? Data(contentsOf:file), let cached = UIImage(data:data) {image = cached}
            // refresh in the background; no picture (a 404) or no network keeps what is there
            if let (data,response) = try? await URLSession.shared.data(from:url), (response as? HTTPURLResponse)?.statusCode == 200,
               let fresh = UIImage(data:data) {
                image = fresh
                try? data.write(to:file,options:.atomic)
            }
        }
    }
}

/// A computer's picture: the animal picked for it on the computer, or its system's symbol. The same drawing as the
/// desktop app and the Android app.
struct DeviceMark:View {
    let icon:String
    let platform:String
    var size:CGFloat = 32
    private static let furs:[String:Color] = [
        "cat":Color(red:255/255,green:175/255,blue:76/255),"panda":Color(white:248/255),"rabbit":Color(red:255/255,green:222/255,blue:235/255),
        "bear":Color(red:196/255,green:132/255,blue:92/255),"frog":Color(red:136/255,green:214/255,blue:116/255),"chick":Color(red:255/255,green:216/255,blue:77/255),
        "pig":Color(red:255/255,green:174/255,blue:183/255),"koala":Color(red:166/255,green:186/255,blue:211/255)]
    var body:some View {
        if let fur = DeviceMark.furs[icon] {
            Canvas { ctx,area in
                let black = Color(red:49/255,green:39/255,blue:55/255), blush = Color(red:255/255,green:141/255,blue:145/255), cream = Color(red:255/255,green:244/255,blue:219/255)
                let k = area.width/32, c = CGPoint(x:area.width/2,y:area.height/2)
                func at(_ x:Double,_ y:Double)->CGPoint {CGPoint(x:c.x+x*k,y:c.y+y*k)}
                func oval(_ x:Double,_ y:Double,_ w:Double,_ h:Double,_ col:Color) {
                    ctx.fill(Path(ellipseIn:CGRect(x:c.x+(x-w)*k,y:c.y+(y-h)*k,width:2*w*k,height:2*h*k)),with:.color(col))
                }
                for s in [-1.0,1.0] {
                    switch icon {
                    case "cat":
                        var ear = Path(); ear.move(to:at(3*s,-7)); ear.addLine(to:at(12*s,-14)); ear.addLine(to:at(13*s,0)); ear.closeSubpath()
                        ctx.fill(ear,with:.color(fur)); oval(9.8*s,-8,1.6,2.3,blush)
                    case "rabbit": oval(5.7*s,-7,4,9,fur); oval(5.7*s,-8,1.9,5,blush)
                    case "chick": oval(2*s,-10,2,4,fur)
                    case "frog": oval(7*s,-6,6,6,fur)
                    default:
                        oval(9.5*s,-6,6,6,icon == "panda" ? black : fur)
                        if icon != "panda" {oval(9.5*s,-6,3.6,3.6,icon == "koala" ? cream : blush)}
                    }
                }
                oval(0,3,13.5,11.5,fur)
                if icon == "bear" || icon == "cat" {oval(0,7,6,4,cream)}
                for s in [-1.0,1.0] {
                    let (x,y) = icon == "frog" ? (7*s,-5.0) : (5.7*s,2.0)
                    if icon == "panda" {oval(x,y,4,4.7,black)}
                    if icon == "frog" {oval(x,y,4,4,.white)}
                    oval(x,y,1.8,2.3,black); oval(x-0.5,y-0.8,0.65,0.65,.white); oval(9*s,6,2.2,1.3,blush)
                }
                switch icon {
                case "pig": oval(0,7,5,3.5,blush); for x in [-2.0,2.0] {oval(x,7,0.8,1.3,black)}
                case "chick": oval(0,6,4,2.2,Color(red:248/255,green:131/255,blue:39/255))
                case "koala": oval(0,5,2.8,4,black)
                default:
                    if icon != "frog" {oval(0,5,1.8,1.2,black)}
                    var smile = Path(); smile.move(to:at(-2.4,7)); smile.addLine(to:at(0,8.5)); smile.addLine(to:at(2.4,7))
                    ctx.stroke(smile,with:.color(black),style:StrokeStyle(lineWidth:1.35*k,lineCap:.round,lineJoin:.round))
                }
            }.frame(width:size,height:size)
        } else {
            let symbol = ["macos","darwin","mac"].contains(platform.lowercased()) ? "laptopcomputer" : (["windows","win32"].contains(platform.lowercased()) ? "pc" : "desktopcomputer")
            Image(systemName:symbol).font(.system(size:size*0.5,weight:.semibold)).foregroundStyle(.white)
                .frame(width:size,height:size).background(Color.blue.gradient,in:RoundedRectangle(cornerRadius:size*0.27))
        }
    }
}

/// After scanning the computer's QR code: the six digits to compare with the computer's, and how long they stay valid.
private struct PairingView:View {
    let code:String
    let cancel:()->Void
    @State private var start = Date()
    @State private var now = Date()
    private var left:Int {max(0,90 - Int(now.timeIntervalSince(start)))}
    var body:some View {
        let first = String(code.prefix(3)), second = String(code.dropFirst(3))
        VStack(spacing:0) {
            Spacer(minLength:30)
            HStack(spacing:12) {
                Image(systemName:"iphone").font(.system(size:26))
                Image(systemName:"ellipsis").font(.system(size:18)).foregroundStyle(.white.opacity(0.7))
                Image(systemName:"desktopcomputer").font(.system(size:26))
            }.foregroundStyle(.white).padding(.horizontal,22).frame(height:76).background(Color.blue.gradient,in:RoundedRectangle(cornerRadius:22))
                .shadow(color:Color.blue.opacity(0.28),radius:14,y:6)
            Text("请在电脑上确认登录").font(.title2.bold()).padding(.top,22)
            Text("核对下面的数字与电脑上显示的是否一致，一致再在电脑上点「允许」").font(.subheadline).foregroundStyle(.secondary)
                .multilineTextAlignment(.center).padding(.top,8).padding(.horizontal,30)
            HStack(spacing:12) {
                ForEach([first,second],id:\.self) { part in
                    Text(part).font(.system(size:42,weight:.semibold,design:.monospaced))
                        .padding(.horizontal,18).padding(.vertical,14)
                        .background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:16))
                }
            }.padding(.top,30)
            ProgressView(value:Double(left),total:90).tint(left < 20 ? .orange : .blue).padding(.horizontal,70).padding(.top,26)
            Text(left > 0 ? "\(left) 秒后失效" : "已失效，请重新扫码").font(.footnote).foregroundStyle(left < 20 ? Color.orange : .secondary).padding(.top,8)
            Label("数字不一致，请马上取消：这不是你要连接的电脑",systemImage:"exclamationmark.shield").font(.footnote)
                .foregroundStyle(.orange).multilineTextAlignment(.center).padding(.top,22).padding(.horizontal,30)
            Spacer()
            Button(action:cancel) {
                Text("取消配对").font(.body.weight(.medium)).foregroundStyle(.red).frame(maxWidth:.infinity).frame(height:46)
                    .background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:12))
            }.buttonStyle(.plain).padding(.horizontal,28).padding(.bottom,30)
        }
        .onReceive(Timer.publish(every:1,on:.main,in:.common).autoconnect()){now = $0}
    }
}

struct AgentMark:View {
    /// The same drawing as a bitmap, for places that only take an image (menu items).
    @MainActor static func image(_ names:[String])->UIImage? {
        let r = ImageRenderer(content:AgentMark(names:names,size:20))
        r.scale = UIScreen.main.scale
        return r.uiImage
    }
    let names:[String]
    var size:CGFloat = 16
    private var brand:Int {
        let all = names.joined(separator:" ").lowercased()
        if all.contains("claude") || all.contains("anthropic") {return 1}
        if ["chatgpt","gpt","openai","codex"].contains(where:{all.contains($0)}) {return 2}
        return 0
    }
    var body:some View {
        Canvas { ctx,area in
            let c = CGPoint(x:area.width/2,y:area.height/2), r = min(area.width,area.height)/2, size = r*2
            let ink = Color.secondary
            switch brand {
            case 1:
                let orange = Color(red:217/255,green:119/255,blue:87/255)
                var path = Path()
                for k in 0..<10 {
                    let a = Double(k)*Double.pi*2/10, d = CGPoint(x:cos(a),y:sin(a))
                    let outer = k%2 == 0 ? r : r*0.72, inner = r*0.18
                    path.move(to:CGPoint(x:c.x+d.x*inner,y:c.y+d.y*inner))
                    path.addLine(to:CGPoint(x:c.x+d.x*outer,y:c.y+d.y*outer))
                }
                ctx.stroke(path,with:.color(orange),style:StrokeStyle(lineWidth:size*0.13,lineCap:.round))
            case 2:
                let half = r*0.9, w = r*0.36
                for k in 0..<3 {
                    let a = Double(k)*Double.pi/3
                    var t = CGAffineTransform(translationX:c.x,y:c.y).rotated(by:a)
                    t = t.translatedBy(x:0,y:0)
                    let capsule = Path(roundedRect:CGRect(x:-half,y:-w,width:half*2,height:w*2),cornerRadius:w).applying(t)
                    ctx.stroke(capsule,with:.color(ink),lineWidth:size*0.1)
                }
            default:
                ctx.stroke(Path(ellipseIn:CGRect(x:c.x-r*0.7,y:c.y-r*0.7,width:r*1.4,height:r*1.4)),with:.color(ink),lineWidth:size*0.11)
                ctx.fill(Path(ellipseIn:CGRect(x:c.x-r*0.22,y:c.y-r*0.22,width:r*0.44,height:r*0.44)),with:.color(ink))
            }
        }.frame(width:size,height:size)
    }
}

private struct ChoiceBar:View {
    @ObservedObject var model:Model
    let thread:String
    var body:some View {
        let st = model.state
        let meta = st.list("threads").first { $0.str("id") == thread } ?? [:]
        let agents = st.list("agents")
        let choices = meta["choices"] as? Row ?? [:]
        let busy = meta["busy"] as? Bool == true
        let agent = agents.first { $0.str("id") == meta.str("connection") }
        let kinds = [("model","模型"),("effort","推理强度"),("mode","模式")]
        HStack(spacing:6) {
            if agents.count > 0 {
                Menu {
                    ForEach(agents.indices,id:\.self) { i in
                        Button {
                            if agents[i].str("id") != meta.str("connection") {
                                model.run("switch_agent",["thread":thread,"connection":agents[i].str("id")])
                            }
                        } label: {
                            let mark = AgentMark.image([agents[i].str("name"),agents[i].str("agent")])
                            let on = agents[i].str("id") == meta.str("connection")
                            Label {Text(agents[i].str("name"))} icon: {
                                if let mark {Image(uiImage:mark).renderingMode(.original)}
                            }
                            if on {Image(systemName:"checkmark")}
                        }
                    }
                } label: {
                    chip((agent?.str("name")).flatMap{$0.isEmpty ? nil : $0} ?? (meta.str("agent").isEmpty ? "Agent" : meta.str("agent")),nil,arrow:true,mark:[agent?.str("name") ?? meta.str("agent"),agent?.str("agent") ?? meta.str("agent_kind")])
                }.disabled(busy)
            }
            if !meta.str("project").isEmpty { chip(meta.str("project"),"folder",arrow:false) }
            Spacer(minLength:4)
            ForEach(kinds,id:\.0) { kind,title in
                if let c = choices[kind] as? Row, let options = c["options"] as? [Row], !options.isEmpty {
                    Menu {
                        Picker(title,selection:Binding(get:{c.str("current")},set:{ value in
                            model.run("choose",["thread":thread,"kind":kind,"value":value])
                        })) {
                            ForEach(options.indices,id:\.self) { i in Text(options[i].str("name")).tag(options[i].str("value")) }
                        }
                    } label: {
                        chip(options.first { $0.str("value") == c.str("current") }?.str("name") ?? c.str("current"),nil,arrow:false)
                    }
                }
            }
        }.frame(maxWidth:.infinity,alignment:.leading)
    }
    private func chip(_ text:String,_ symbol:String?,arrow:Bool,mark:[String]? = nil)->some View {
        HStack(spacing:4) {
            if let mark { AgentMark(names:mark,size:16) }
            if let symbol { Image(systemName:symbol).font(.system(size:13)) }
            Text(text).lineLimit(1)
            if arrow { Image(systemName:"chevron.down").font(.system(size:10,weight:.semibold)) }
        }.font(.footnote).foregroundStyle(.secondary).padding(.horizontal,8).frame(height:30).contentShape(Rectangle())
    }
}

private struct Composer:View {
    @ObservedObject var model:Model
    let thread:String
    @Environment(\.scenePhase) private var phase
    @State private var cameraOpen = false
    @State private var selected:PhotosPickerItem?
    @State private var photo:UIImage?
    @State private var payload = ""
    @State private var token = ""
    @State private var file:URL?
    @State private var recorder:AVAudioRecorder?
    @State private var player:AVAudioPlayer?
    @State private var recognition:SFSpeechRecognitionTask?
    @State private var recognizer:SFSpeechRecognizer?
    @State private var dictating = false
    /// Hold to talk: the words are recognized on release and sent as text, not as a voice message.
    @State private var autoSend = false
    /// Hold to talk with a computer that can recognize speech: the recording was sent, this waits for its text.
    @State private var dictationToken = ""
    private var hostDictates:Bool {(model.state["hostVersion"] as? Int ?? 0) >= 11}
    @State private var preparing = false
    @State private var seconds = 0
    @State private var error = ""
    @State private var generation = UUID()
    @State private var sending = false
    @State private var waitingForActive = false
    @State private var albumOpen = false
    @State private var holding = false
    @State private var cancelling = false
    @FocusState private var editing:Bool
    /// The agent's guess at the next message, offered in the empty box once the thread is idle.
    private var suggestion:String {
        guard payload.isEmpty, !locked, model.draft.isEmpty else {return ""}
        let meta = model.state.list("threads").first {$0.str("id") == thread}
        return meta?["busy"] as? Bool == true ? "" : (meta?.str("suggestion") ?? "")
    }
    private var hasContent:Bool {
        !payload.isEmpty || !model.draft.trimmingCharacters(in:.whitespacesAndNewlines).isEmpty
    }
    /// The word being typed, if it is an @ (the computer's rule: at the start of a word, then letters, digits, - or _).
    private var mentionWord:String? {
        guard let word = model.draft.split(omittingEmptySubsequences:false,whereSeparator:{$0.isWhitespace}).last,
              word.hasPrefix("@"),
              word.dropFirst().allSatisfy({$0.isLetter || $0.isNumber || $0 == "-" || $0 == "_"}) else {return nil}
        return String(word)
    }
    /// The bots the word could be: the ones of the computer (not the one this conversation belongs to), by the start of their name.
    private var mentionChoices:[Row] {
        guard payload.isEmpty, !locked, let word = mentionWord else {return []}
        let query = word.dropFirst().lowercased()
        return model.state.list("mentionable").filter {query.isEmpty || $0.str("mention").lowercased().hasPrefix(query)}.prefix(5).map {$0}
    }
    private func insertMention(_ bot:Row) {
        guard let word = mentionWord else {return}
        model.draft = String(model.draft.dropLast(word.count)) + "@" + bot.str("mention") + " "
        editing = true
    }
    private func glyph(_ symbol:String)->some View {
        Image(systemName:symbol).font(.system(size:23,weight:.medium))
            .foregroundStyle(Color.primary).frame(width:44,height:44).contentShape(Rectangle())
    }
    private var inputBar:some View {
        HStack(alignment:.bottom,spacing:0) {
            if payload.isEmpty && !locked {
                Button {openCamera()} label:{glyph("camera")}.accessibilityLabel("拍照")
            }
            TextField(payload.isEmpty ? (!suggestion.isEmpty ? suggestion : (editing ? "发消息…" : "发消息或按住说话…")) : "添加说明…",text:$model.draft,axis:.vertical)
                .focused($editing).font(.body).lineLimit(1...6).padding(.vertical,11)
                .padding(.leading,payload.isEmpty && !locked ? 6 : 12)
                .frame(maxWidth:.infinity,alignment:.leading).disabled(sending)
                .overlay {
                    if !editing && model.draft.isEmpty && payload.isEmpty && (!locked || holding) {
                        HoldSurface(tap:{editing = true},begin:beginHold,move:{cancel in
                            if holding {cancelling = cancel}
                        },end:endHold)
                    }
                }
            if !suggestion.isEmpty {
                Button {model.draft = suggestion;editing = true} label:{
                    Text("填入").font(.footnote.weight(.medium)).padding(.horizontal,10).frame(height:28)
                        .background(Color(.secondarySystemBackground),in:Capsule())
                }.padding(.bottom,8).accessibilityLabel("填入建议的下一条消息")
            }
            if !locked && payload.isEmpty && !hasContent {
                Button {editing = false;start(false)} label:{glyph("waveform.circle")}
                    .accessibilityLabel("录制语音")
            }
            if !locked && payload.isEmpty {
                Menu {
                    Button {albumOpen = true} label:{Label("从相册选择",systemImage:"photo")}
                    Button {openCamera()} label:{Label("拍照",systemImage:"camera")}
                    Button {editing = false;start(true)} label:{Label("听写成文字",systemImage:"mic")}
                    Button {editing = false;start(false)} label:{Label("录制语音",systemImage:"waveform")}
                } label:{glyph("plus.circle")}.accessibilityLabel("更多发送方式")
            }
            if hasContent {
                Button {send()} label:{
                    Image(systemName:"arrow.up.circle.fill").font(.system(size:35)).frame(width:44,height:44)
                }.disabled(locked || model.busy).accessibilityLabel("发送")
            }
        }.padding(.horizontal,6).padding(.vertical,5)
            .background(Color(.systemBackground),in:RoundedRectangle(cornerRadius:22,style:.continuous))
            .overlay(RoundedRectangle(cornerRadius:22,style:.continuous).stroke(.primary.opacity(editing ? 0.18 : 0.10),lineWidth:0.8))
            .shadow(color:.black.opacity(0.055),radius:9,y:2)
    }
    var locked:Bool { preparing || recorder != nil || recognition != nil || sending || !dictationToken.isEmpty }
    var body:some View {
        VStack(spacing:5) {
            if !error.isEmpty { Text(error).font(.footnote).foregroundStyle(.orange) }
            if holding {
                HStack {
                    Image(systemName:"waveform")
                    Text(cancelling ? "松开取消" : "松开发送 · 上滑取消")
                    Spacer()
                    Text("\(seconds) 秒").monospacedDigit()
                }.font(.subheadline.weight(.medium)).padding(12)
                    .foregroundStyle(.white).background(cancelling ? Color.red : Color.blue,in:RoundedRectangle(cornerRadius:16))
            } else if locked || !payload.isEmpty {
                HStack {
                    if let recorder {
                        Image(systemName:"waveform").foregroundStyle(.red)
                        Text((dictating ? "听写中 " : "录音中 ") + String(seconds) + " 秒")
                        Spacer()
                        Button(dictating ? "完成听写" : "结束录音"){finish(recorder)}
                    } else if preparing || recognition != nil || sending || !dictationToken.isEmpty {
                        ProgressView()
                        Text(sending ? "正在发送" : ((recognition != nil || !dictationToken.isEmpty) ? "电脑正在识别" : "正在准备"))
                        Spacer()
                    } else if let photo {
                        Image(uiImage:photo).resizable().scaledToFit().frame(maxWidth:120,maxHeight:84).clipShape(RoundedRectangle(cornerRadius:10))
                        Spacer()
                    } else {
                        Button {play()} label:{Label("试听 · \(seconds) 秒",systemImage:"play.circle")}
                        Spacer()
                    }
                    if !sending { Button {clear()} label:{Image(systemName:"xmark.circle.fill").font(.title2).foregroundStyle(.secondary)}.accessibilityLabel("取消附件") }
                }.padding(10).background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:15))
            }
            if let run = model.state["run"] as? Row, model.state["approval"] as? Row == nil {
                AgentRunBar(run:run,stop:model.stopRun)
            }
            let choices = mentionChoices
            if !choices.isEmpty {
                VStack(spacing:0) {
                    ForEach(choices.indices,id:\.self) { n in
                        let bot = choices[n]
                        Button {insertMention(bot)} label:{
                            HStack(spacing:10) {
                                BotFace(index:bot["avatar"] as? Int ?? -1,name:bot.str("name"),size:30,round:true)
                                Text("@"+bot.str("mention")).font(.body.weight(.medium)).foregroundStyle(.primary).lineLimit(1)
                                Spacer()
                                if bot["working"] as? Bool == true {Text("工作中").font(.caption).foregroundStyle(.blue)}
                            }.padding(.horizontal,12).padding(.vertical,7).frame(maxWidth:.infinity,alignment:.leading).contentShape(Rectangle())
                        }
                        if n < choices.count-1 {Divider().padding(.leading,52)}
                    }
                }.background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:14)).padding(.bottom,4)
            }
            inputBar
        }.padding(.horizontal,10).padding(.top,6).padding(.bottom,7)
        .photosPicker(isPresented:$albumOpen,selection:$selected,matching:.images)
        .fullScreenCover(isPresented:$cameraOpen) {
            CapturePhoto { image in
                cameraOpen = false
                if let image { prepareCapture(image) }
            }.ignoresSafeArea()
        }
        .onChange(of:selected){ item in if let item {pick(item)} }
        .onChange(of:(model.state["dictation"] as? Row)?.str("id") ?? "") { id in
            guard !id.isEmpty, id == dictationToken, let reply = model.state["dictation"] as? Row else {return}
            let words = reply.str("text").trimmingCharacters(in:.whitespacesAndNewlines)
            let why = reply.str("error")
            clear()
            if !why.isEmpty {error = why}
            else if words.isEmpty {error = "没听清，请重试"}
            else if model.draft.isEmpty && model.state.str("thread") == thread {model.draft = words;model.run("send",["text":words])}
        }
        .onChange(of:model.state.str("note")) { note in
            if !dictationToken.isEmpty && !note.isEmpty {clear();error = note}
        }
        .onChange(of:model.mediaFinished){finished in
            if finished == token && sending {
                sending = false
                if model.state.str("mediaSent") == token {
                    if model.draft == model.state.str("sent") {model.draft = ""}
                    clear()
                }
            }
        }
        .onReceive(Timer.publish(every:0.5,on:.main,in:.common).autoconnect()){_ in
            if let recorder {
                seconds = max(1,Int(recorder.currentTime.rounded(.up)))
                if !recorder.isRecording || recorder.currentTime >= 119.9 {
                    if holding && (cancelling || seconds < 119) {clear()}
                    else {holding = false;finish(recorder)}
                }
            }
        }
        .onChange(of:phase){ value in
            if holding && value != .active {clear()}
            if value == .background && (recorder != nil || waitingForActive) {clear()}
            if value == .active && waitingForActive {begin()}
        }
        .onDisappear {if !cameraOpen {clear()}}
    }
    func send() {
        if payload.isEmpty {model.run("send",["text":model.draft]);return}
        player?.stop()
        token = UUID().uuidString
        sending = true
        model.run("media",["kind":photo == nil ? "voice":"photo","thread":thread,"text":model.draft,"data":payload,"token":token])
    }
    func clear() {
        holding = false;cancelling = false;autoSend = false;dictationToken = ""
        generation = UUID();waitingForActive = false
        recorder?.stop();recorder = nil
        player?.stop();player = nil
        recognition?.cancel();recognition = nil;recognizer = nil
        if let file {try? FileManager.default.removeItem(at:file)}
        file = nil; photo = nil; payload = ""; selected = nil; preparing = false; seconds = 0; error = ""
        try? AVAudioSession.sharedInstance().setActive(false,options:.notifyOthersOnDeactivation)
    }
    func openCamera() {
        error = ""
        guard UIImagePickerController.isSourceTypeAvailable(.camera) else {
            error = "当前设备无法拍照，请从相册选择"; return
        }
        let id = generation
        Task {
            let allowed = await AVCaptureDevice.requestAccess(for:.video)
            guard generation == id, model.state.str("thread") == thread, payload.isEmpty, !locked else {return}
            if allowed {cameraOpen = true}
            else {error = "请在系统设置中允许相机访问，或从相册选择"}
        }
    }
    func prepareCapture(_ image:UIImage) {
        preparing = true
        let id = generation
        Task {
            let result = await Task.detached(priority:.userInitiated) { () -> (UIImage,String)? in
                let size = image.size
                let longest = max(size.width,size.height)
                guard longest > 0 else {return nil}
                let scale = min(1,1600/longest)
                let rect = CGRect(x:0,y:0,width:max(1,floor(size.width*scale)),height:max(1,floor(size.height*scale)))
                let format = UIGraphicsImageRendererFormat()
                format.scale = 1
                format.opaque = true
                format.preferredRange = .standard
                let normalized = UIGraphicsImageRenderer(size:rect.size,format:format).image { _ in image.draw(in:rect) }
                guard let png = normalized.pngData(), png.count <= 10*1024*1024 else {return nil}
                return (normalized,png.base64EncodedString())
            }.value
            guard generation == id, model.state.str("thread") == thread else {return}
            preparing = false
            if let result {photo = result.0;payload = result.1}
            else {error = "照片处理失败，请重新拍摄"}
        }
    }
    func pick(_ item:PhotosPickerItem) {
        preparing = true;error = ""
        let id = generation
        Task {
            let data = try? await item.loadTransferable(type:Data.self)
            let result = await Task.detached { () -> (UIImage,String)? in
                guard let data, let source = CGImageSourceCreateWithData(data as CFData,nil) else {return nil}
                let options:[CFString:Any] = [kCGImageSourceCreateThumbnailFromImageAlways:true,kCGImageSourceCreateThumbnailWithTransform:true,kCGImageSourceThumbnailMaxPixelSize:1600]
                guard let cg = CGImageSourceCreateThumbnailAtIndex(source,0,options as CFDictionary) else {return nil}
                let image = UIImage(cgImage:cg)
                guard let png = image.pngData(),png.count <= 10*1024*1024 else {return nil}
                return (image,png.base64EncodedString())
            }.value
            guard id == generation else {return}
            preparing = false;selected = nil
            if let result {photo = result.0;payload = result.1}
            else {error = "图片读取失败或过大，请更换图片"}
        }
    }
    func beginHold() {
        guard !locked, !hasContent, phase == .active, model.state.str("thread") == thread else {return}
        let session = AVAudioSession.sharedInstance()
        guard session.recordPermission == .granted else {
            session.requestRecordPermission { allowed in
                DispatchQueue.main.async {error = allowed ? "已允许麦克风，请重新按住说话" : "请在系统设置中允许麦克风访问"}
            }
            return
        }
        guard hostDictates || SFSpeechRecognizer.authorizationStatus() == .authorized else {
            SFSpeechRecognizer.requestAuthorization { status in
                DispatchQueue.main.async {error = status == .authorized ? "已允许语音识别，请重新按住说话" : "请在系统设置中允许语音识别"}
            }
            return
        }
        holding = true;cancelling = false;dictating = false;error = ""
        begin()
        if recorder != nil {UIImpactFeedbackGenerator(style:.light).impactOccurred()}
    }
    func endHold(_ cancelled:Bool) {
        guard holding else {return}
        guard !cancelled, !cancelling, phase == .active, model.state.str("thread") == thread,
              model.draft.isEmpty, let r = recorder, r.isRecording else {clear();return}
        guard r.currentTime >= 0.5 else {clear();error = "说话时间太短，请重试";return}
        holding = false
        if hostDictates {
            // the computer's speech model is better than the phone's: send the recording to it
            finish(r)
            if !payload.isEmpty {askComputer()}
            return
        }
        // an older computer: the phone recognizes what was said, then sends that text
        dictating = true;autoSend = true
        finish(r)
    }
    func askComputer() {
        let id = UUID().uuidString
        let data = payload
        dictationToken = id
        payload = ""
        if let file {try? FileManager.default.removeItem(at:file)}
        file = nil
        model.run("dictate",["id":id,"data":data])
        DispatchQueue.main.asyncAfter(deadline:.now()+90) {
            if dictationToken == id {clear();error = "电脑识别超时，请重试"}
        }
    }
    func start(_ speech:Bool) {
        preparing = true;error = "";dictating = speech
        let id = generation
        AVAudioSession.sharedInstance().requestRecordPermission { allowed in
            DispatchQueue.main.async {
                guard id == generation else {return}
                guard allowed else {preparing = false;error = "请在系统设置中允许麦克风访问";return}
                if speech {
                    SFSpeechRecognizer.requestAuthorization { status in
                        DispatchQueue.main.async {
                            guard id == generation else {return}
                            if status == .authorized {begin()} else {preparing = false;error = "请在系统设置中允许语音识别"}
                        }
                    }
                } else {begin()}
            }
        }
    }
    func begin() {
        guard phase != .background else {clear();return}
        if phase != .active {waitingForActive = true;return}
        waitingForActive = false;preparing = false
        do {
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.playAndRecord,mode:.default,options:[.defaultToSpeaker])
            try session.setActive(true)
            let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString+".m4a")
            file = url
            let r = try AVAudioRecorder(url:url,settings:[AVFormatIDKey:kAudioFormatMPEG4AAC,AVSampleRateKey:44100,AVNumberOfChannelsKey:1,AVEncoderBitRateKey:64000])
            guard r.record(forDuration:120) else {throw CocoaError(.fileWriteUnknown)}
            recorder = r
        } catch { clear();self.error = "无法启动录音，请检查麦克风" }
    }
    func finish(_ r:AVAudioRecorder) {
        r.stop();recorder = nil
        try? AVAudioSession.sharedInstance().setActive(false,options:.notifyOthersOnDeactivation)
        guard let file, let data = try? Data(contentsOf:file),data.count > 1000 else {clear();error = "录音太短，请重试";return}
        seconds = max(1,seconds)
        if !dictating {payload = data.base64EncodedString();return}
        guard let engine = SFSpeechRecognizer(locale:Locale(identifier:"zh-CN")),engine.isAvailable else {clear();error = "系统听写暂不可用";return}
        recognizer = engine
        let req = SFSpeechURLRecognitionRequest(url:file)
        req.shouldReportPartialResults = false
        // dictation of normal speech, with punctuation, and the words this app is mostly used with
        req.taskHint = .dictation
        req.addsPunctuation = true
        req.contextualStrings = ["V9","Agent","Markdown","Claude","Codex","GitHub","iOS","Android","iPhone","Xcode","Rust","Swift","Kotlin","API","MCP","Whisper","P2P","QUIC","commit","token","客户端","智能体","会话","项目"]
        let id = generation
        recognition = engine.recognitionTask(with:req){ result, failure in
            DispatchQueue.main.async {
                guard id == generation else {return}
                if let result, result.isFinal {
                    let words = result.bestTranscription.formattedString.trimmingCharacters(in:.whitespacesAndNewlines)
                    let send = autoSend
                    if send {
                        clear()
                        if words.isEmpty {error = "没听清，请重试"}
                        else if model.draft.isEmpty && model.state.str("thread") == thread {model.draft = words;model.run("send",["text":words])}
                    } else {model.draft += result.bestTranscription.formattedString;clear()}
                }
                else if failure != nil {clear();error = "听写失败，请检查网络或重试"}
            }
        }
    }
    func play() {
        guard let file else {return}
        player = try? AVAudioPlayer(contentsOf:file)
        if player?.play() != true {error = "无法播放录音"}
    }
}

private struct CapturePhoto: UIViewControllerRepresentable {
    let finish:(UIImage?) -> Void
    final class Coordinator:NSObject,UIImagePickerControllerDelegate,UINavigationControllerDelegate {
        let finish:(UIImage?) -> Void
        init(_ finish:@escaping (UIImage?) -> Void) {self.finish = finish}
        func imagePickerControllerDidCancel(_ picker:UIImagePickerController) {finish(nil)}
        func imagePickerController(_ picker:UIImagePickerController,didFinishPickingMediaWithInfo info:[UIImagePickerController.InfoKey:Any]) {
            finish(info[.originalImage] as? UIImage)
        }
    }
    func makeCoordinator()->Coordinator {Coordinator(finish)}
    func makeUIViewController(context:Context)->UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.cameraCaptureMode = .photo
        picker.delegate = context.coordinator
        return picker
    }
    func updateUIViewController(_ controller:UIImagePickerController,context:Context) {}
}

private struct HoldSurface:UIViewRepresentable {
    let tap:()->Void
    let begin:()->Void
    let move:(Bool)->Void
    let end:(Bool)->Void
    final class Coordinator:NSObject {
        var owner:HoldSurface
        var origin:CGFloat = 0
        init(_ owner:HoldSurface){self.owner = owner}
        @objc func tapped(){owner.tap()}
        @objc func press(_ gesture:UILongPressGestureRecognizer) {
            let y = gesture.location(in:nil).y
            switch gesture.state {
            case .began: origin = y;owner.begin()
            case .changed: owner.move(y < origin - 55)
            case .ended: owner.end(y < origin - 55)
            case .cancelled,.failed: owner.end(true)
            default: break
            }
        }
    }
    func makeCoordinator()->Coordinator {Coordinator(self)}
    func makeUIView(context:Context)->UIView {
        let view = UIView()
        let hold = UILongPressGestureRecognizer(target:context.coordinator,action:#selector(Coordinator.press(_:)))
        hold.minimumPressDuration = 0.25
        let tap = UITapGestureRecognizer(target:context.coordinator,action:#selector(Coordinator.tapped))
        tap.require(toFail:hold)
        view.addGestureRecognizer(hold);view.addGestureRecognizer(tap)
        return view
    }
    func updateUIView(_ view:UIView,context:Context){context.coordinator.owner = self}
}

private struct WorkStep:View {
    let item:Row
    let live:Bool
    @State private var expanded = false
    private var running:Bool {live && ["pending","in_progress"].contains(item.str("status"))}
    private var failed:Bool {item.str("status") == "failed"}
    private var plan:Bool {item.str("role") == "Plan"}
    private var status:String {
        switch item.str("status") {
        case "completed": return "已完成"
        case "failed": return "失败"
        case "cancelled","canceled": return "已取消"
        case "pending": return live ? "等待中" : "已结束"
        default: return running ? "执行中" : "已结束"
        }
    }
    var body:some View {
        VStack(alignment:.leading,spacing:10) {
            Button {withAnimation(.easeOut(duration:0.18)){expanded.toggle()}} label:{
                HStack(spacing:9) {
                    if running { ProgressView().controlSize(.small) }
                    else { Image(systemName:failed ? "exclamationmark.circle" : (plan ? "checklist" : "terminal")).foregroundStyle(failed ? Color.red : Color.secondary) }
                    Text(item.str("text")).lineLimit(2).multilineTextAlignment(.leading)
                    Spacer(minLength:4)
                    Text(status).font(.caption).foregroundStyle(failed ? Color.red : Color.secondary)
                    Image(systemName:"chevron.right").font(.caption2).rotationEffect(.degrees(expanded ? 90 : 0))
                }.contentShape(Rectangle())
            }.buttonStyle(.plain)
            if expanded {
                Divider()
                if !item.str("command").isEmpty {
                    Text(item.str("command")).font(.system(.footnote,design:.monospaced)).textSelection(.enabled)
                }
                if !item.str("output").isEmpty {
                    Text(item.str("output")).font(.system(.footnote,design:plan ? .default : .monospaced)).lineSpacing(3).textSelection(.enabled)
                } else if running {Text("等待输出…").foregroundStyle(.secondary)}
            }
        }.font(.subheadline).padding(12).background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:14))
    }
}

private struct QuestionPanel:View {
    @ObservedObject var model:Model
    let thread:String
    let question:Row
    let count:Int
    @Environment(\.dismiss) private var dismiss
    @State private var selected:Int?
    @State private var text = ""
    private var options:[String] {question["options"] as? [String] ?? []}
    private var answer:String {
        if let selected, options.indices.contains(selected) {return options[selected]}
        return text.trimmingCharacters(in:.whitespacesAndNewlines)
    }
    var body:some View {
        NavigationStack {
            ScrollView {
                VStack(alignment:.leading,spacing:12) {
                    Text(question.str("title")).font(.headline).frame(maxWidth:.infinity,alignment:.leading)
                    ForEach(options.indices,id:\.self) { i in
                        let parts = options[i].components(separatedBy:"\n")
                        let label = parts.first ?? options[i]
                        let detail = parts.dropFirst().joined(separator:"\n")
                        Button {selected = i;text = ""} label:{
                            HStack(alignment:.top,spacing:12) {
                                Text("\(i+1)").font(.system(.subheadline,design:.monospaced)).foregroundStyle(selected == i ? .white : .primary)
                                    .frame(width:26,height:26).background(selected == i ? Color.blue : Color(.tertiarySystemBackground),in:RoundedRectangle(cornerRadius:8))
                                VStack(alignment:.leading,spacing:3) {
                                    Text(label.trimmingCharacters(in:.whitespaces)).font(.subheadline.weight(.semibold)).multilineTextAlignment(.leading)
                                    if !detail.isEmpty {Text(detail).font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.leading)}
                                }
                                Spacer(minLength:0)
                            }.padding(12).background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:12))
                            .overlay(RoundedRectangle(cornerRadius:12).stroke(selected == i ? Color.blue : .clear,lineWidth:1.5))
                        }.buttonStyle(.plain)
                    }
                    TextField("或输入自己的回答",text:$text,axis:.vertical).lineLimit(1...5).padding(12)
                        .background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:12))
                        .onChange(of:text){t in if !t.isEmpty {selected = nil}}
                    Button {send(answer)} label:{Text("提交回答").frame(maxWidth:.infinity).padding(.vertical,6)}
                        .buttonStyle(.borderedProminent).disabled(answer.isEmpty)
                    HStack {
                        Button("跳过"){send("")}
                        Spacer()
                        Button("忽略这个问题",role:.destructive){send(nil)}
                    }.font(.subheadline)
                }.padding()
            }.navigationTitle(count > 1 ? "智能体提问 · 共 \(count) 个" : "智能体提问").navigationBarTitleDisplayMode(.inline)
                .toolbar {Button("稍后处理"){dismiss()}}
        }
    }
    func send(_ reply:String?) {
        var fields = ["thread":thread,"title":question.str("title")]
        if let reply {fields["text"] = reply} else {fields["dismiss"] = "1"}
        model.run("answer_question",fields)
        dismiss()
    }
}

private struct ApprovalPanel:View {
    @ObservedObject var model:Model
    let request:Row
    let thread:String
    let host:String
    @Environment(\.dismiss) private var dismiss
    var body:some View {
        NavigationStack {
            ScrollView {
                VStack(alignment:.leading,spacing:16) {
                    let device=model.state.list("devices").first {$0.str("id")==host}
                    let agentName=model.state.list("threads").first {$0.str("id")==thread}?.str("agent") ?? ""
                    if model.state.str("mode")=="agent" {
                        Label(agentName.isEmpty ? "平台智能体" : agentName,systemImage:"sparkles").font(.subheadline).foregroundStyle(.secondary)
                    } else {
                        Label(device?.str("name") ?? "已连接电脑",systemImage:"desktopcomputer").font(.subheadline).foregroundStyle(.secondary)
                    }
                    Text(request.str("title")).textSelection(.enabled).frame(maxWidth:.infinity,alignment:.leading)
                        .padding().background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:14))
                    if request["waiting"] as? Bool == true {ProgressView("等待电脑确认")}
                    else {
                        ForEach(request.list("options").indices,id:\.self){ i in
                            let choice=request.list("options")[i]
                            Button {reply(choice.str("id"))} label:{
                                Text(choice.str("name")).frame(maxWidth:.infinity).padding(.vertical,6)
                            }.buttonStyle(.bordered).tint(choice.str("kind").hasPrefix("reject") ? .red : .blue)
                        }
                        Button("拒绝并取消本次操作",role:.destructive){reply(nil)}.frame(maxWidth:.infinity)
                    }
                }.padding()
            }.navigationTitle(model.state.str("mode")=="agent" ? "审批智能体操作" : "审批电脑操作").navigationBarTitleDisplayMode(.inline)
                .toolbar {Button("稍后处理"){dismiss()}}
        }
    }
    func reply(_ option:String?) {
        var fields=["thread":thread,"host":host,"req":request.str("req"),"title":request.str("title")]
        if let option {fields["option"]=option} else {fields["decline"]="yes"}
        model.run("answer",fields)
        dismiss()
    }
}

private struct AgentRunBar:View {
    let run:Row
    let stop:()->Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private func elapsed(_ date:Date)->String {
        let start=(run["start"] as? NSNumber)?.doubleValue ?? date.timeIntervalSince1970*1000
        let secs=max(0,Int(date.timeIntervalSince1970-start/1000))
        if secs < 60 {return "\(secs)s"}
        if secs < 3600 {return "\(secs/60)m \(secs%60)s"}
        return "\(secs/3600)h \(secs/60%60)m"
    }
    var body:some View {
        HStack(spacing:9) {
            TimelineView(.animation(minimumInterval:0.06,paused:reduceMotion)) { tick in
                Canvas { ctx,size in
                    let t=tick.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy:0.5)
                    for k in 0..<4 {
                        let wave=0.5+0.5*cos((t*2-Double(k)/4)*2*Double.pi)
                        let x=size.width/2 + (k==0 || k==3 ? -4.5 : 4.5)
                        let y=size.height/2 + (k<2 ? -4.5 : 4.5)
                        let dot=Path(ellipseIn:CGRect(x:x-2.4,y:y-2.4,width:4.8,height:4.8))
                        ctx.fill(dot,with:.color(Color(red:217/255,green:119/255,blue:87/255).opacity(reduceMotion ? 1 : 0.35+0.65*wave)))
                    }
                }
            }.frame(width:18,height:18).accessibilityHidden(true)
            Text(run.str("label")).foregroundStyle(.secondary).lineLimit(1)
            TimelineView(.periodic(from:.now,by:1)) { tick in
                Text(elapsed(tick.date)).monospacedDigit().fixedSize()
            }
            if let count=run["queued"] as? Int, count>0 {
                Text("\(count) 条排队中").foregroundStyle(.secondary).fixedSize()
            }
            Spacer(minLength:0)
            Button(action:stop) {
                TimelineView(.animation(minimumInterval:0.032,paused:reduceMotion)) { tick in
                    let t=tick.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy:1.6)
                    ZStack {
                        Circle().stroke(.primary.opacity(0.24),lineWidth:1.5)
                        Circle().trim(from:0,to:0.382)
                            .stroke(.primary,style:StrokeStyle(lineWidth:1.8,lineCap:.round))
                            .rotationEffect(.degrees(reduceMotion ? -90 : t*225))
                        RoundedRectangle(cornerRadius:3).fill(.primary).frame(width:12,height:12)
                    }.frame(width:23,height:23)
                }.frame(width:44,height:44).contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityLabel("停止当前任务")
        }.font(.subheadline).padding(.leading,8)
    }
}

private final class VoiceClips:NSObject,ObservableObject,AVAudioPlayerDelegate {
    @Published var playing = ""
    @Published var pending = ""
    @Published var captions:[String:String] = [:]
    private var player:AVAudioPlayer?
    private var timeout:DispatchWorkItem?
    func stop(){player?.stop();player=nil;playing=""}
    func reset(){timeout?.cancel();stop();pending="";captions.removeAll()}
    func request(_ key:String,_ mode:String,_ action:(String)->Void) {
        if playing==key && mode=="play" {stop();return}
        guard pending.isEmpty else {return}
        stop()
        pending=key
        let work=DispatchWorkItem { [weak self] in
            guard let self,self.pending==key else {return}
            self.pending="";self.captions[key]="处理超时，请重试"
        }
        timeout=work
        DispatchQueue.main.asyncAfter(deadline:.now()+90,execute:work)
        action(mode)
    }
    func receive(_ reply:Row,_ audio:Data?) {
        let key=reply.str("name")
        guard pending==key else {return}
        timeout?.cancel(); pending=""
        if !reply.str("error").isEmpty {captions[key]=reply.str("error");return}
        if reply["transcribe"] as? Bool == true {captions[key]=reply.str("value");return}
        do {
            try AVAudioSession.sharedInstance().setCategory(.playback)
            let p=try AVAudioPlayer(data:audio ?? Data())
            p.delegate=self
            guard p.play() else {throw CocoaError(.fileReadUnknown)}
            player=p;playing=key
        } catch {captions[key]="无法播放录音"}
    }
    func audioPlayerDidFinishPlaying(_ player:AVAudioPlayer,successfully flag:Bool){
        if self.player === player {stop()}
    }
}
private struct VoiceBubble:View {
    let item:Row
    @ObservedObject var clips:VoiceClips
    let request:(String)->Void
    var body:some View {
        let key=item.str("voice")
        let seconds=item["seconds"] as? Int ?? 1
        let active=clips.playing==key
        VStack(alignment:.trailing,spacing:6) {
            HStack(spacing:9) {
                TimelineView(.animation(minimumInterval:0.22,paused:!active)) { t in
                    let frame=active ? Int(t.date.timeIntervalSinceReferenceDate*4)%3+1 : 3
                    Image(systemName:"speaker.wave.\(frame).fill").frame(width:26)
                }
                Text("\(seconds)″").monospacedDigit()
                if clips.pending==key {ProgressView().controlSize(.small)}
            }.font(.body.weight(.medium)).frame(minWidth:CGFloat(62+min(seconds,26)*3),minHeight:44)
                .padding(.horizontal,12).background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:13))
                .contentShape(Rectangle())
                .gesture(LongPressGesture(minimumDuration:0.55).exclusively(before:TapGesture()).onEnded { gesture in
                    switch gesture {
                    case .first: clips.request(key,"text",request)
                    case .second: clips.request(key,"play",request)
                    }
                }).accessibilityLabel("语音，\(seconds)秒").accessibilityAddTraits(.isButton)
                .accessibilityAction {clips.request(key,"play",request)}
                .accessibilityAction(named:"转文字"){clips.request(key,"text",request)}
            if let caption=clips.captions[key] {
                Text(caption).textSelection(.enabled).padding(12).background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:12))
            }
            if !item.str("text").isEmpty {
                Text(item.str("text")).foregroundStyle(.white).padding(12).background(Color.blue,in:RoundedRectangle(cornerRadius:14))
            }
        }.frame(maxWidth:.infinity,alignment:.trailing)
    }
}


/// The app mark, same as the desktop icon: blue tile with a white </>.
struct CodeMark: View {
    var body: some View {
        GeometryReader { g in markBody(min(g.size.width,g.size.height)) }
    }
    func markBody(_ w:CGFloat) -> some View {
        let k = w/824
        let top = Color(red:0.173,green:0.769,blue:1), bottom = Color(red:0.086,green:0.392,blue:0.941)
        let path = Path { p in
            func pt(_ x:CGFloat,_ y:CGFloat)->CGPoint { CGPoint(x:(x-100)*k,y:(y-100)*k) }
            p.move(to:pt(378,366)); p.addLine(to:pt(232,512)); p.addLine(to:pt(378,658))
            p.move(to:pt(646,366)); p.addLine(to:pt(792,512)); p.addLine(to:pt(646,658))
            p.move(to:pt(574,330)); p.addLine(to:pt(450,694))
        }
        return ZStack {
            RoundedRectangle(cornerRadius:190*k).fill(LinearGradient(colors:[top,bottom],startPoint:.top,endPoint:.bottom))
            path.stroke(Color.white.opacity(0.95),style:StrokeStyle(lineWidth:76*k,lineCap:.round,lineJoin:.round))
        }.frame(width:w,height:w)
    }
}


// MARK: - Bots of the computer

/// The faces of the computer's bots: one sheet of 5 x 4 squares, cut when first wanted.
@MainActor enum BotFaces {
    private static var cut:[Int:UIImage] = [:]
    static func face(_ index:Int)->UIImage? {
        guard (0..<20).contains(index) else {return nil}
        if let image = cut[index] {return image}
        guard let sheet = UIImage(named:"BotAvatars")?.cgImage else {return nil}
        let w = sheet.width/5, h = sheet.height/4
        guard let part = sheet.cropping(to:CGRect(x:(index%5)*w,y:(index/5)*h,width:w,height:h)) else {return nil}
        let image = UIImage(cgImage:part)
        cut[index] = image
        return image
    }
}

/// A bot's face (a rounded square, or a circle); a bot that is gone shows the first letter of its name.
struct BotFace:View {
    let index:Int
    let name:String
    var size:CGFloat = 36
    var round = false
    var body:some View {
        Group {
            if let face = BotFaces.face(index) {
                Image(uiImage:face).resizable().scaledToFill()
            } else {
                Text(String(name.prefix(1))).font(.system(size:size*0.45,weight:.semibold)).foregroundStyle(.white)
                    .frame(maxWidth:.infinity,maxHeight:.infinity).background(Color.blue.gradient)
            }
        }.frame(width:size,height:size).clipShape(RoundedRectangle(cornerRadius:round ? size/2 : size*0.25))
    }
}

/// What a bot said, as the computer shows it: the face on the left, its name in bold, the words in a bubble.
private struct BotBubble:View {
    let item:Row
    var body:some View {
        let name = item.str("bot")
        HStack(alignment:.top,spacing:10) {
            BotFace(index:item["avatar"] as? Int ?? -1,name:name,size:36)
            VStack(alignment:.leading,spacing:4) {
                Text(name).font(.caption.bold()).foregroundStyle(.primary)
                VStack(alignment:.leading) {
                    if let blocks = item["blocks"] as? [Row], !blocks.isEmpty {
                        MarkdownView(blocks:blocks)
                        ForEach((item["files"] as? [Row] ?? []).indices,id:\.self) { n in
                            FileCard(file:(item["files"] as? [Row] ?? [])[n]).padding(.top,6)
                        }
                    } else {
                        Text(item.str("text")).lineSpacing(5)
                    }
                }.padding(12).background(Color(.secondarySystemBackground),in:RoundedRectangle(cornerRadius:14))
                .contextMenu { Button {UIPasteboard.general.string = item.str("text")} label:{Label("复制",systemImage:"doc.on.doc")} }
            }
        }.frame(maxWidth:.infinity,alignment:.leading)
    }
}

/// The bots of the conversation, centred over its top: a face on a small card with the name and what it does.
/// A bot that works has a ring turning round its face. Tapping one opens its own conversation.
private struct BotStrip:View {
    let bots:[Row]
    let open:(String)->Void
    var body:some View {
        HStack(alignment:.top,spacing:14) {
            ForEach(bots.indices,id:\.self) { n in
                BotChip(bot:bots[n]).onTapGesture {open(bots[n].str("thread"))}
            }
        }.frame(maxWidth:.infinity).allowsHitTesting(true)
    }
}

private struct BotChip:View {
    let bot:Row
    private var working:Bool {bot["working"] as? Bool == true}
    var body:some View {
        let name = bot.str("name")
        ZStack(alignment:.top) {
            VStack(spacing:1) {
                Text(name+" ›").font(.subheadline.bold()).lineLimit(1)
                Text(working ? "工作中…" : "空闲").font(.caption2).foregroundStyle(working ? Color.blue : Color.secondary)
            }.padding(.top,30).padding(.bottom,8).padding(.horizontal,14).frame(minWidth:88)
            .background(RoundedRectangle(cornerRadius:16).fill(Color(.systemBackground)).shadow(color:.black.opacity(0.14),radius:8,y:3)
                .overlay(RoundedRectangle(cornerRadius:16).stroke(Color.primary.opacity(0.07))))
            .padding(.top,22)
            TimelineView(.animation(minimumInterval:1.0/30.0,paused:!working)) { context in
                ZStack {
                    BotFace(index:bot["avatar"] as? Int ?? -1,name:name,size:44,round:true)
                        .padding(3).background(Circle().fill(Color(.systemBackground)))
                        .overlay(Circle().stroke(Color.primary.opacity(0.1)))
                        .shadow(color:.black.opacity(0.2),radius:5,y:3)
                    if working {
                        Circle().trim(from:0,to:0.66).stroke(Color.blue,style:StrokeStyle(lineWidth:2.5,lineCap:.round))
                            .frame(width:56,height:56)
                            .rotationEffect(.degrees(context.date.timeIntervalSinceReferenceDate*230))
                    }
                }
            }
        }.accessibilityElement(children:.combine).accessibilityLabel(name+(working ? "，工作中" : "，空闲"))
    }
}

/// The bot mark of the computer's left bar (an antenna with a ball, a rounded head with two eyes and an ear on each
/// side), the same drawing as the desktop's `Icon::Bot`; its filled dots are drawn as small closed circles.
struct BotGlyph:Shape {
    func path(in rect:CGRect)->Path {
        let k = min(rect.width,rect.height)/24
        func at(_ x:Double,_ y:Double)->CGPoint {CGPoint(x:rect.midX+(x-12)*k,y:rect.midY+(y-12)*k)}
        var p = Path()
        p.move(to:at(12,5)); p.addLine(to:at(12,8))
        p.move(to:at(3,12)); p.addLine(to:at(3,15))
        p.move(to:at(21,12)); p.addLine(to:at(21,15))
        p.addRoundedRect(in:CGRect(x:at(5,8).x,y:at(5,8).y,width:14*k,height:11*k),cornerSize:CGSize(width:3*k,height:3*k))
        for (x,y,r) in [(12.0,5.0,1.3),(9.0,13.0,1.25),(15.0,13.0,1.25)] {
            p.addEllipse(in:CGRect(x:at(x,y).x-r*k,y:at(x,y).y-r*k,width:2*r*k,height:2*r*k))
        }
        return p
    }
}
