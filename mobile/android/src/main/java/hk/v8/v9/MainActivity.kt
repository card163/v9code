package hk.v8.v9

import android.app.Activity
import android.media.MediaRecorder
import android.media.MediaPlayer
import android.speech.RecognizerIntent
import java.io.File
import java.io.ByteArrayOutputStream
import android.app.NotificationManager
import android.content.pm.PackageManager
import android.os.*
import android.view.*
import android.widget.*
import android.content.Intent
import android.graphics.Color
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.util.Base64
import android.graphics.drawable.GradientDrawable
import android.text.InputType
import org.json.JSONObject
import java.util.concurrent.Executors

private fun JSONObject.str(k: String) = if (isNull(k)) "" else optString(k)
private fun JSONObject.rows(k: String): List<JSONObject> {
    val a = optJSONArray(k) ?: return emptyList()
    return List(a.length()) { a.getJSONObject(it) }
}

class MainActivity : Activity() {
    private var optedIn: Boolean
        get() = getSharedPreferences("notifications",MODE_PRIVATE).getBoolean("optIn:"+state.str("server"),false)
        set(value) { getSharedPreferences("notifications",MODE_PRIVATE).edit().putBoolean("optIn:"+state.str("server"),value).apply() }
    private var requestedThisLogin = false
    private var lastPushStatus = ""
    private var showInbox = false
    private fun enablePush() {
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS),91)
            return
        }
        requestedThisLogin = true
        optedIn = true
        val providers = state.optJSONArray("pushProviders")
        val available = if(providers==null) setOf("fcm") else (0 until providers.length()).map { providers.getString(it) }.toSet()
        PushManager.enable(available)
        render()
    }
    override fun onRequestPermissionsResult(code:Int,permissions:Array<out String>,results:IntArray) {
        super.onRequestPermissionsResult(code,permissions,results)
        if(code==94) hint(if(results.firstOrNull()==PackageManager.PERMISSION_GRANTED)"已允许麦克风，请重新按住说话" else "请允许使用麦克风")
        if(code==93 && mediaThread.isNotEmpty() && mediaThread==state.str("thread")) {
            if(results.firstOrNull()==PackageManager.PERMISSION_GRANTED) capture() else hint("请允许相机访问，或选择相册图片")
        }
        if(code==92 && mediaThread==state.str("thread") && mediaThread.isNotEmpty()) {
            if(results.firstOrNull()==PackageManager.PERMISSION_GRANTED) recordVoice() else hint("请允许使用麦克风")
        }
        if (code==91 && results.firstOrNull()==PackageManager.PERMISSION_GRANTED) enablePush()
    }
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if(intent.getStringExtra("screen")=="messages") showInbox = true
    }

    companion object {
        init { System.loadLibrary("v9mobile") }
        private val pictures = Executors.newSingleThreadExecutor()
        private val worker = Executors.newSingleThreadExecutor()
    }
    private external fun call(request: String): String
    private val handler = Handler(Looper.getMainLooper())
    private var state = JSONObject()

    private var tab = 0
    private var project = ""
    private var pending = false
    @Volatile private var lastTick = ""
    private var toBottom:View? = null
    private var showChoices = false
    // the system colours the iOS app uses: blue, label, secondary label
    private val blue = Color.rgb(0, 122, 255)
    private val ink = Color.BLACK
    private val muted = Color.rgb(138, 138, 142)
    private lateinit var root: LinearLayout
    private lateinit var phone: EditText
    private lateinit var code: EditText
    private lateinit var draft: EditText
    private val names = listOf("会话","项目","消息","设置","机器人")
    private fun dp(n: Int) = (resources.displayMetrics.density * n).toInt()
    private fun column() = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    private fun label(t: String, size: Int = 16, color: Int = ink) = TextView(this).apply {
        text = t
        textSize = size.toFloat()
        setTextColor(color)
        setPadding(dp(14),dp(13),dp(14),dp(13))
    }
    private fun button(t: String, primary: Boolean = false, f: () -> Unit) =
        label(t,16,if (primary) Color.WHITE else blue).apply {
            gravity = Gravity.CENTER
            background = GradientDrawable().apply {
                setColor(if (primary) blue else Color.WHITE)
                cornerRadius = dp(14).toFloat()
            }
            setOnClickListener { f() }
        }
    private fun input(h: String, kind: Int) = EditText(this).apply {
        hint = h
        inputType = kind
        setSingleLine()
        setTextColor(ink)
        setPadding(dp(14),dp(16),dp(14),dp(16))
    }
    private fun LinearLayout.fill(v: View) = addView(v,LinearLayout.LayoutParams(0,-2,1f))
    private fun LinearLayout.row(block: LinearLayout.() -> Unit) = addView(LinearLayout(this@MainActivity).apply {
        gravity = Gravity.CENTER_VERTICAL
        block()
    })
    private fun runOp(op: String, vararg fields: Pair<String,String>) {
        if (pending) {
            if(op=="media") {
                handler.postDelayed({ if(!isDestroyed && sending && requestToken==fields.toMap()["token"]) runOp(op,*fields) },150)
                return
            }
            if (op in listOf("resume","push","logout","cancel_scan","watch","back","refresh","answer","cancel","voice","choose","switch_agent","new_thread","dictate","answer_question")) {
                handler.postDelayed({ if (!isDestroyed) runOp(op,*fields) },200)
            }
            return
        }
        pending = true
        val request = JSONObject().put("op",op)
        fields.forEach { request.put(it.first,it.second) }
        worker.execute {
            val result = call(request.toString())
            // a poll that brings nothing new must not rebuild the screen
            val unchanged = op=="tick" && result==lastTick
            lastTick = if(op=="tick") result else ""
            if(unchanged) { runOnUiThread { pending=false }; return@execute }
            val parsed=if(result.isEmpty())null else JSONObject(result)
            val reply=parsed?.remove("voiceReply") as? JSONObject
            val audio=if(reply!=null && !reply.optBoolean("transcribe"))runCatching {Base64.decode(reply.str("value"),Base64.DEFAULT)}.getOrNull() else null
            runOnUiThread {
                if (isDestroyed) return@runOnUiThread
                pending = false
                if (parsed!=null) {
                    if (op == "resume") resuming=false
                    if (op == "logout") { optedIn = false; SessionStore.clear(this) }
                    // the sign-in the core hands over when it is made or changes ("" when the platform refused it)
                    if (parsed.has("session")) {
                        val kept = parsed.optString("session")
                        if (kept.isEmpty()) SessionStore.clear(this) else SessionStore.save(this,kept)
                        parsed.remove("session")
                    }
                    if (op == "identity" && parsed.str("identity").isNotEmpty()) {
                        getSharedPreferences("device",MODE_PRIVATE).edit().putString("key",parsed.str("identity")).apply()
                    }
                    state=parsed
                    checkDictation(op)
                    if(op=="sms" && state.str("note")=="验证码已发送") {
                        // the countdown starts when the code is really on its way, not when the button is tapped
                        smsUntil=SystemClock.elapsedRealtime()+60000
                        tickSms()
                    }
                    if(reply!=null && reply.str("thread")==state.str("thread"))receiveVoice(reply,audio)
                    if(op=="voice" && state.str("note").isNotEmpty())pendingClip=""
                    if(op=="media") {
                        sending=false
                        if(requestToken.isNotEmpty() && state.str("mediaSent")==requestToken) {
                            if(state.str("sent")==draft.text.toString()) draft.setText("")
                            clearMedia()
                        }
                    }
                    if (op == "send" && state.str("sent") == draft.text.toString()) draft.setText("")
                    if (state.optBoolean("signed") && (op == "login" || op == "tick") && optedIn && state.str("push").isEmpty() && !requestedThisLogin) {
                        requestedThisLogin = true
                        enablePush()
                    }
                    if (op == "logout") {
                        requestedThisLogin = false
                        getSystemService(NotificationManager::class.java).cancelAll()
                        PushManager.disable()
                        tab = 0
                        project = ""
                        listOf(phone,code,draft).forEach { it.setText("") }
                    }
                    render()
                }
            }
        }
    }
    private val ticker = object: Runnable {
        override fun run() {
            val registration = if(!pending && state.optBoolean("signed") && optedIn && !showInbox) PushManager.take() else null
            if (!pending && state.optBoolean("signed") && showInbox) {
                menu?.dismiss()
                tab = 2
                showInbox = false
                if (state.str("thread").isNotEmpty()) runOp("back") else render()
            } else if (registration != null) {
                runOp("push","provider" to registration.provider,"token" to registration.token,"installation" to registration.installation)
            } else if(!pending && state.str("newThread").isNotEmpty()) {
                menu?.dismiss()
                runOp("watch","id" to state.str("newThread"))
            } else if(tab==3 && lastPushStatus!=PushManager.status) {
                render()
            } else if (state.optBoolean("signed") || state.str("pairCode").isNotEmpty()) runOp("tick")
            handler.postDelayed(this,800)
        }
    }
    override fun onResume() { super.onResume(); handler.post(ticker) }
    override fun onPause() {
        if(pressing) cancelHold()
        handler.removeCallbacks(ticker)
        // going to the background: what was said with a platform agent is written down now, not at the next change
        if(state.optBoolean("signed")) runOp("save")
        super.onPause()
    }
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        showInbox = intent.getStringExtra("screen")=="messages"
        root = column()
        root.setBackgroundColor(Color.rgb(245,247,251))
        root.setOnApplyWindowInsetsListener { v,i ->
            v.setPadding(dp(12),i.systemWindowInsetTop+dp(8),dp(12),i.systemWindowInsetBottom+dp(8))
            i
        }
        phone = input("手机号",InputType.TYPE_CLASS_PHONE)
        code = input("短信验证码",InputType.TYPE_CLASS_NUMBER)
        draft = input("发消息…",InputType.TYPE_CLASS_TEXT).apply {
            setSingleLine(false)
            setOnTouchListener { _,event -> handleHold(event) }
            maxLines = 6
            setPadding(dp(6),dp(11),dp(4),dp(11))
            setHintTextColor(Color.rgb(145,147,153))
            textSize=17f
            addTextChangedListener(object:android.text.TextWatcher {
                override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int) {}
                override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int) {}
                override fun afterTextChanged(s:android.text.Editable?) {updateSendButton();updateMentions()}
            })
            background = null
        }
        for(f in listOf(phone,code)) f.addTextChangedListener(object:android.text.TextWatcher {
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int) {}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int) {}
            override fun afterTextChanged(s:android.text.Editable?) {refreshLogin()}
        })
        setContentView(root)
        render()
        // the phone keeps its key between launches, so the computer sees the same device and does not ask again
        runOp("identity","saved" to getSharedPreferences("device",MODE_PRIVATE).getString("key","").orEmpty(),
            // the Android id stays the same across reinstalls (it changes with a factory reset)
            "seed" to (android.provider.Settings.Secure.getString(contentResolver,android.provider.Settings.Secure.ANDROID_ID).orEmpty()),
            // the app's private folder (the manifest turns backup off): the conversations with platform agents are kept there
            "dir" to filesDir.absolutePath)
        // signed in before the process was killed: sign in again without a code
        SessionStore.load(this).takeIf { it.isNotEmpty() }?.let { resuming=true;runOp("resume","saved" to it);render() }
        runOp("tick")
    }
    override fun onActivityResult(requestCode: Int,resultCode: Int,data: Intent?) {
        if(requestCode==203) {
            val file=captureFile?:return
            captureFile=null
            if(resultCode==RESULT_OK && file.length()>0 && mediaThread.isNotEmpty() && mediaThread==state.str("thread")) {
                loadPhoto(android.net.Uri.fromFile(file),file)
            } else {
                file.delete()
                if(resultCode==RESULT_OK) hint("照片未保存或会话已切换，请重拍")
            }
            return
        }
        if(requestCode==201 || requestCode==202) {
            if(resultCode!=RESULT_OK || mediaThread.isEmpty() || mediaThread!=state.str("thread")) return
            if(requestCode==201) data?.data?.let {loadPhoto(it)}
            else data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull()?.let {draft.append(it)}
            return
        }
        if(requestCode==204) {
            if(resultCode==RESULT_OK) data?.getStringExtra(ScanActivity.RESULT_TEXT)?.takeIf { it.isNotEmpty() }?.let { runOp("scan","ticket" to it) }
            return
        }
        super.onActivityResult(requestCode,resultCode,data)
    }
    private fun surface(color:Int, radius:Int, border:Boolean=false) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = dp(radius).toFloat()
        if(border) setStroke(dp(1),Color.rgb(231,232,236))
    }
    private val mist = Color.rgb(242,242,247)
    private val orange = Color.rgb(255,149,0)
    private val green = Color.rgb(52,199,89)
    private val red = Color.rgb(255,59,48)
    private val tertiary = Color.rgb(196,196,199)
    private fun medium(t:TextView)=t.apply { typeface=android.graphics.Typeface.create("sans-serif-medium",android.graphics.Typeface.NORMAL) }
    private var menu: PopupWindow? = null
    /** The second working mode: chatting with an agent the platform gives the user, with no computer. */
    private fun agentMode()=state.str("mode")=="agent"
    private fun navigate(index:Int) {
        menu?.dismiss()
        project = ""
        tab = index
        if(state.str("thread").isNotEmpty()) runOp("back") else render()
        // the bots live on the computer, whichever way of working this phone is in: chatting with a platform agent
        // gives way to controlling the computer (what was said there is kept)
        if(index==4 && agentMode()) runOp("mode","value" to "computer")
    }
    private fun openThread(id:String) {
        menu?.dismiss()
        if(state.str("thread") != id) {
            draft.setText("")
            runOp("watch","id" to id)
        }
    }
    private fun action(glyph:String, description:String, click:()->Unit) = button(glyph,false,click).apply {
        contentDescription = description
        setTextColor(ink)
        textSize = 21f
        setPadding(0,0,0,0)
        background = surface(Color.WHITE,24,true)
        layoutParams = LinearLayout.LayoutParams(dp(44),dp(44))
    }
    /** A symbol button as in the iOS bars: the drawable tinted [tint], 44 dp square. */
    private fun glyph(res:Int, description:String, tint:Int=Color.BLACK, click:()->Unit) = ImageButton(this).apply {
        setImageResource(res)
        setColorFilter(tint)
        background = null
        scaleType = ImageView.ScaleType.CENTER_INSIDE
        setPadding(dp(13),dp(13),dp(13),dp(13))
        contentDescription = description
        layoutParams = LinearLayout.LayoutParams(dp(44),dp(44))
        setOnClickListener { click() }
    }
    /** The pill that groups the bar buttons (iOS: thin material with a hairline). */
    private fun capsule(vararg views:View) = LinearLayout(this).apply {
        gravity = Gravity.CENTER_VERTICAL
        background = GradientDrawable().apply {
            setColor(Color.argb(235,247,247,249)); cornerRadius = dp(22).toFloat(); setStroke(dp(1),Color.argb(20,0,0,0))
        }
        views.forEach { addView(it) }
    }
    /** A round 44 dp button on the secondary background (the sidebar's compose and search buttons). */
    private fun roundGlyph(res:Int, description:String, click:(View)->Unit) = glyph(res,description) {}.apply {
        background = GradientDrawable().apply { shape = GradientDrawable.OVAL; setColor(mist) }
        layoutParams = LinearLayout.LayoutParams(dp(44),dp(44)).apply { marginStart = dp(8) }
        setOnClickListener { click(this) }
    }
    private fun hairline(inset:Int=0) = View(this).apply {
        setBackgroundColor(Color.argb(74,60,60,67))
        layoutParams = LinearLayout.LayoutParams(-1,maxOf(1,dp(1)/2)).apply { marginStart = dp(inset) }
    }
    /** Section header of a grouped list: small, secondary. */
    private fun sectionHeader(t:String) = label(t,13,muted).apply { setPadding(dp(16),dp(22),dp(16),dp(6)) }
    private fun sectionFooter(t:String) = label(t,12,muted).apply { setPadding(dp(16),dp(6),dp(16),0) }
    /** The empty page: a big blue symbol, a headline and a hint, as in the iOS lists. */
    private fun emptyState(res:Int, title:String, hintText:String?=null, action:Pair<String,()->Unit>?=null) = column().apply {
        gravity = Gravity.CENTER_HORIZONTAL
        setPadding(dp(16),dp(60),dp(16),dp(60))
        addView(ImageView(this@MainActivity).apply { setImageResource(res); setColorFilter(blue) },LinearLayout.LayoutParams(dp(42),dp(42)))
        addView(label(title,17,if(hintText==null) ink else ink).apply { gravity=Gravity.CENTER; if(hintText!=null) setTypeface(null,1); setPadding(dp(8),dp(14),dp(8),dp(4)) })
        if(hintText!=null) addView(label(hintText,13,muted).apply { gravity=Gravity.CENTER; setPadding(dp(8),0,dp(8),0) })
        if(action!=null) addView(button(action.first) { action.second() }.apply {
            textSize=15f; setPadding(dp(18),dp(8),dp(18),dp(8))
            background=surface(Color.argb(30,0,122,255),8)
            layoutParams=LinearLayout.LayoutParams(-2,-2).apply { topMargin=dp(14) }
        })
    }
    private fun tile(res:Int, tint:Int, size:Int=30, radius:Int=8) = FrameLayout(this).apply {
        background = surface(tint,radius)
        addView(ImageView(this@MainActivity).apply { setImageResource(res); setColorFilter(Color.WHITE) },
            FrameLayout.LayoutParams(dp(size*3/5),dp(size*3/5),Gravity.CENTER))
    }
    /** The cards over the message box that ask for an approval or an answer: symbol, two lines, an action on the right. */
    private fun banner(res:Int, tint:Int, title:String, sub:String, trailing:View, bg:Int, click:()->Unit) = LinearLayout(this).apply {
        gravity=Gravity.CENTER_VERTICAL
        background=surface(bg,14)
        setPadding(dp(12),dp(12),dp(12),dp(12))
        addView(ImageView(this@MainActivity).apply { setImageResource(res);setColorFilter(tint) },LinearLayout.LayoutParams(dp(22),dp(22)).apply { marginEnd=dp(10) })
        addView(column().apply {
            addView(label(title,15).apply {setTypeface(null,1);setPadding(0,0,0,0)})
            addView(label(sub,12,muted).apply {setPadding(0,dp(3),0,0);maxLines=2;ellipsize=android.text.TextUtils.TruncateAt.END})
        },LinearLayout.LayoutParams(0,-2,1f))
        addView(trailing)
        setOnClickListener { click() }
        layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(4);bottomMargin=dp(2) }
    }
    /** The bar over every page once signed in. */
    private fun header(chat:Boolean):View {
        val title = if(chat) state.rows("threads").find {it.str("id")==state.str("thread")}?.str("title").orEmpty().ifBlank {"V9 Code"}
            else if(tab==1 && project.isNotEmpty()) state.rows("projects").find { it.str("id")==project }?.str("name").orEmpty().ifBlank {names[tab]} else names[tab]
        return LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0,dp(6),0,dp(6))
            addView(capsule(*listOfNotNull(
                glyph(R.drawable.ic_menu,"菜单") {showDrawer()},
                if(chat || tab==0) glyph(R.drawable.ic_search,"搜索会话") {showDrawer(true)} else null).toTypedArray()))
            addView(column().apply {
                gravity = Gravity.CENTER_HORIZONTAL
                addView(label(title,17).apply {
                    gravity=Gravity.CENTER; setTypeface(null,1); maxLines=1
                    ellipsize=android.text.TextUtils.TruncateAt.END
                    setPadding(dp(6),0,dp(6),0)
                })
                val status=state.str("status")
                if((chat || tab<2 || tab==4) && status.isNotEmpty()) addView(label(if(status.length>12) "正在连接" else status,11,muted).apply {
                    gravity=Gravity.CENTER; maxLines=1; setPadding(dp(6),dp(2),dp(6),0)
                })
            },LinearLayout.LayoutParams(0,-2,1f))
            addView(capsule(*listOfNotNull(
                if(chat) glyph(R.drawable.ic_sliders,"Agent 与模型") {showChoices=!showChoices;render()} else null,
                if(chat) glyph(R.drawable.ic_chats,"全部会话") {navigate(0)} else null,
                if(!chat && tab==1 && project.isNotEmpty() && state.rows("agents").isNotEmpty()) glyph(R.drawable.ic_compose,"在此项目中新建会话") {runOp("new_thread","project_id" to project)} else null,
                if(!chat) glyph(R.drawable.ic_refresh,"刷新") {runOp("refresh")} else null,
                if(!chat && tab==0 && agentMode()) glyph(R.drawable.ic_compose,"新建对话") {runOp("new_thread")} else null,
                if(!chat && tab==0 && !agentMode()) glyph(R.drawable.ic_desktop,"连接电脑") {navigate(3)} else null).toTypedArray()))
        }
    }
    /** A kept sign-in is being taken up again: the sign-in page would only flash. */
    private var resuming=false
    private var loginButton:View?=null
    /** The sign-in button is dimmed until the number and the code are complete (iOS: 35 % opacity). */
    private fun refreshLogin() { loginButton?.alpha=if(phone.text.length==11 && code.text.length==6) 1f else 0.35f }
    private fun showDrawer(searching:Boolean=false) {
        if(menu?.isShowing == true) return
        hideKeyboard()  // an open keyboard would shrink the menu and leave a blank block over the list
        val pane = column().apply {
            setBackgroundColor(Color.WHITE)
            setPadding(0,root.paddingTop,0,root.paddingBottom)
        }
        val popup = PopupWindow(pane,minOf(dp(360),root.width*4/5),-1,true)
        menu = popup
        popup.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Color.WHITE))
        popup.isOutsideTouchable = true
        popup.elevation = dp(12).toFloat()
        popup.setOnDismissListener { menu=null }
        var searchOn=searching
        val search = input("搜索会话或项目",InputType.TYPE_CLASS_TEXT).apply { background=surface(mist,14);setPadding(dp(12),dp(12),dp(12),dp(12)) }
        val list = column().apply { setPadding(dp(10),dp(10),dp(10),dp(10)) }
        var searchButton:ImageButton?=null
        fun results(q:String) {
            list.removeAllViews()
            if(!searchOn) for(i in listOf(0,4,1,2)) {
                if(agentMode() && i==1) continue
                val symbol=intArrayOf(R.drawable.ic_bubble,R.drawable.ic_folder,R.drawable.ic_bell,0,R.drawable.ic_bot)[i]
                list.addView(LinearLayout(this).apply {
                    gravity=Gravity.CENTER_VERTICAL
                    setPadding(dp(12),0,dp(12),0)
                    if(tab==i && state.str("thread").isEmpty()) background=surface(mist,14)
                    addView(ImageView(this@MainActivity).apply { setImageResource(symbol);setColorFilter(ink) },LinearLayout.LayoutParams(dp(24),dp(24)).apply { marginStart=dp(1);marginEnd=dp(14) })
                    addView(label(names[i],17).apply { setTypeface(null,1);setPadding(0,0,0,0) })
                    setOnClickListener {navigate(i)}
                },LinearLayout.LayoutParams(-1,dp(48)).apply { bottomMargin=dp(3) })
            }
            list.addView(label(if(searchOn) "搜索结果" else "最近会话",13,muted).apply { setPadding(dp(14),dp(18),dp(14),dp(6)) })
            val threads = state.rows("threads").filter { (it.str("title")+" "+it.str("project")).contains(q,true) }
            if(threads.isEmpty()) list.addView(label(if(q.isEmpty()) "暂无会话" else "没有匹配的会话",16,muted).apply { setPadding(dp(16),dp(16),dp(16),dp(16)) })
            for(t in threads) list.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER_VERTICAL
                setPadding(dp(12),0,dp(12),0)
                if(t.str("botName").isNotEmpty()) addView(BotFace(t.optInt("botAvatar",-1),t.str("botName"),dp(30),true),LinearLayout.LayoutParams(dp(30),dp(30)).apply { marginEnd=dp(12) })
                else addView(FrameLayout(this@MainActivity).apply {
                    background=surface(mist,15)
                    addView(AgentMark(listOf(t.str("agent"),t.str("agent_kind")),dp(20)),FrameLayout.LayoutParams(dp(20),dp(20),Gravity.CENTER))
                },LinearLayout.LayoutParams(dp(30),dp(30)).apply { marginEnd=dp(12) })
                if(t.optInt("pending_approvals")>0) addView(label("待审批 · "+t.optInt("pending_approvals"),12,Color.rgb(255,149,0)).apply {
                    setTypeface(null,1);setPadding(0,0,dp(12),0);maxLines=1
                })
                addView(label(t.str("title").ifBlank {"新会话"},17).apply {
                    maxLines=1
                    ellipsize=android.text.TextUtils.TruncateAt.END
                    setPadding(0,0,0,0)
                },LinearLayout.LayoutParams(0,-2,1f))
                if(state.str("thread")==t.str("id")) background=surface(mist,12)
                setOnClickListener {openThread(t.str("id"))}
                setOnLongClickListener { confirmDelete(t);true }
            },LinearLayout.LayoutParams(-1,dp(46)).apply { bottomMargin=dp(3) })
        }
        fun showSearch(on:Boolean) {
            searchOn=on
            search.visibility=if(on) View.VISIBLE else View.GONE
            searchButton?.setImageResource(if(on) R.drawable.ic_close else R.drawable.ic_search)
            searchButton?.contentDescription=if(on) "取消搜索" else "搜索会话"
            search.setText("")
            results("")
            if(on) { search.requestFocus(); search.post { (getSystemService(INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).showSoftInput(search,0) } }
        }
        pane.row {
            setPadding(dp(18),dp(10),dp(18),dp(10))
            fill(label("V9 Code",22).apply { setTypeface(null,1);setPadding(0,0,0,0) })
            if(state.rows("agents").isNotEmpty()) addView(roundGlyph(R.drawable.ic_compose,"新建会话") { v ->
                if(agentMode()) {
                    val agents=state.rows("agents")
                    pickMenu(v,agents.map { Triple("新建对话 · "+it.str("name"),null as List<String>?,false) }) { i -> runOp("new_thread","agent" to agents[i].str("id")) }
                } else {
                    val projects=state.rows("projects")
                    val entries=listOf(Triple("新建会话",null as List<String>?,false))+projects.map { Triple("新建会话 · "+it.str("name"),null as List<String>?,false) }
                    pickMenu(v,entries) { i ->
                        if(i==0) runOp("new_thread") else runOp("new_thread","project_id" to projects[i-1].str("id"))
                    }
                }
            })
            searchButton=roundGlyph(R.drawable.ic_search,"搜索会话") { showSearch(!searchOn) } as ImageButton
            addView(searchButton)
        }
        pane.addView(search,LinearLayout.LayoutParams(-1,-2).apply { marginStart=dp(16);marginEnd=dp(16) })
        search.visibility=if(searchOn) View.VISIBLE else View.GONE
        pane.addView(ScrollView(this).apply {addView(list)},LinearLayout.LayoutParams(-1,0,1f))
        search.addTextChangedListener(object:android.text.TextWatcher {
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int) {}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int) {results(s.toString())}
            override fun afterTextChanged(s:android.text.Editable?) {}
        })
        searchButton?.setImageResource(if(searchOn) R.drawable.ic_close else R.drawable.ic_search)
        results("")
        pane.addView(hairline())
        pane.row {
            setPadding(dp(14),dp(10),dp(14),dp(10))
            addView(Avatar(dp(40)).apply { layoutParams=LinearLayout.LayoutParams(dp(40),dp(40)).apply { marginEnd=dp(10) };setOnClickListener {navigate(3)} })
            fill(label(state.str("user"),17).apply {maxLines=1;setPadding(0,0,0,0);setOnClickListener {navigate(3)}})
            addView(glyph(R.drawable.ic_bell,"消息") {navigate(2)})
            addView(glyph(R.drawable.ic_gear,"设置") {navigate(3)})
        }
        popup.softInputMode=WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
        popup.showAtLocation(root,Gravity.START or Gravity.TOP,0,0)
        if(searchOn) showSearch(true)
        val decor = pane.rootView
        (decor.layoutParams as? WindowManager.LayoutParams)?.let {
            it.flags = it.flags or WindowManager.LayoutParams.FLAG_DIM_BEHIND
            it.dimAmount = 0.22f
            windowManager.updateViewLayout(decor,it)
        }
    }
    private var startX=0f
    private var startY=0f
    override fun dispatchTouchEvent(event:MotionEvent):Boolean {
        if(event.actionMasked==MotionEvent.ACTION_DOWN){ startX=event.x; startY=event.y }
        if(event.actionMasked==MotionEvent.ACTION_UP && startX<dp(32) && event.x-startX>dp(60)
            && kotlin.math.abs(event.y-startY)<dp(50) && state.optBoolean("signed")) {
            showDrawer()
        }
        return super.dispatchTouchEvent(event)
    }
    override fun onBackPressed() {
        when {
            state.str("thread").isNotEmpty() -> runOp("back")
            tab == 1 && project.isNotEmpty() -> { project = ""; render() }
            else -> super.onBackPressed()
        }
    }
    private var mediaThread=""
    private var attachment:String?=null
    private var audioFile:File?=null
    private var player:MediaPlayer?=null
    private var recorder:MediaRecorder?=null
    private var recordingDialog:android.app.AlertDialog?=null
    private var photoPreview:Bitmap?=null
    private var sending=false
    private var preparing=false
    private var requestToken=""
    private var generation=0
    private fun hint(message:String)=Toast.makeText(this,message,Toast.LENGTH_SHORT).show()
    private fun clearMedia(){
        resetHold()
        generation++
        player?.release();player=null
        recorder?.release();recorder=null
        stopHearing()
        dictationToken=""
        recordingDialog?.dismiss();recordingDialog=null
        captureFile?.delete();captureFile=null
        audioFile?.delete();audioFile=null
        attachment=null;photoPreview=null;mediaThread="";requestToken="";sending=false;preparing=false
    }
    override fun onStop(){
        stopClip()
        if(recorder!=null) clearMedia()
        player?.release();player=null
        super.onStop()
    }
    override fun onDestroy(){clearMedia();super.onDestroy()}
    private var captureFile:File?=null
    private fun capture(){
        try {
            val dir=File(cacheDir,"capture").apply {mkdirs()}
            val file=File.createTempFile("camera-",".jpg",dir)
            captureFile=file
            val uri=androidx.core.content.FileProvider.getUriForFile(this,"$packageName.capture",file)
            startActivityForResult(Intent(android.provider.MediaStore.ACTION_IMAGE_CAPTURE).apply {
                putExtra(android.provider.MediaStore.EXTRA_OUTPUT,uri)
                clipData=android.content.ClipData.newRawUri("photo",uri)
                addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION)
            },203)
        } catch(e:Exception) {
            captureFile?.delete();captureFile=null
            hint("无法启动相机，请从相册选择")
        }
    }
    private var sendButton:ImageButton?=null
    private var sideAction:ImageButton?=null
    private fun composerIcon(icon:Int,description:String,click:()->Unit)=ImageButton(this).apply {
        setImageResource(icon)
        contentDescription=description
        background=null
        layoutParams=LinearLayout.LayoutParams(dp(44),dp(44))
        setOnClickListener {click()}
    }
    private fun hasContent()=attachment!=null || draft.text.isNotBlank()
    private fun updateSendButton(){
        val send=hasContent()
        sideAction?.apply {
            setImageResource(if(send)R.drawable.composer_plus else R.drawable.composer_voice)
            contentDescription=if(send)"更多发送方式" else "录制语音"
        }
        sendButton?.apply {
            setImageResource(if(send)R.drawable.composer_send else R.drawable.composer_plus)
            setColorFilter(if(send) Color.WHITE else ink)
            background=if(send)android.graphics.drawable.InsetDrawable(surface(blue,20),dp(4)) else null
            contentDescription=if(send)"发送" else "更多发送方式"
            isEnabled=!sending && !preparing
            alpha=if(isEnabled)1f else 0.4f
        }
    }
    private inner class RunningDots:View(this@MainActivity) {
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
            color=Color.rgb(217,119,87)
        }
        override fun onDraw(canvas:Canvas) {
            val animate=android.animation.ValueAnimator.areAnimatorsEnabled()
            val t=SystemClock.uptimeMillis()%500/500.0
            val unit=resources.displayMetrics.density
            for(k in 0..3) {
                val wave=0.5+0.5*kotlin.math.cos((t-k*0.25)*2*Math.PI)
                paint.alpha=if(animate)((0.35+0.65*wave)*255).toInt() else 255
                val x=width/2f+unit*(if(k==0 || k==3)-4.5f else 4.5f)
                val y=height/2f+unit*(if(k<2)-4.5f else 4.5f)
                canvas.drawCircle(x,y,2.4f*unit,paint)
            }
            if(animate && isShown)postInvalidateDelayed(60)
        }
    }
    private fun stopRun() {
        val run=state.optJSONObject("run")?:return
        runOp("cancel","thread" to state.str("thread"),"host" to state.str("host"),"start" to run.str("start"))
    }
    private inner class StopRunButton:View(this@MainActivity) {
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
        init {
            contentDescription="停止当前任务"
            layoutParams=LinearLayout.LayoutParams(dp(48),dp(48))
            setOnClickListener {stopRun()}
        }
        override fun onDraw(canvas:Canvas){
            val motion=android.animation.ValueAnimator.areAnimatorsEnabled()
            val angle=if(motion)SystemClock.uptimeMillis()%1600*0.225f else -90f
            canvas.translate(width/2f,height/2f)
            canvas.scale(resources.displayMetrics.density,resources.displayMetrics.density)
            paint.color=ink
            paint.style=android.graphics.Paint.Style.STROKE
            paint.strokeCap=android.graphics.Paint.Cap.ROUND
            paint.alpha=61
            paint.strokeWidth=1.5f
            canvas.drawCircle(0f,0f,11.5f,paint)
            paint.alpha=255
            paint.strokeWidth=1.8f
            canvas.drawArc(-11.5f,-11.5f,11.5f,11.5f,angle,137.5f,false,paint)
            paint.style=android.graphics.Paint.Style.FILL
            canvas.drawRoundRect(-6f,-6f,6f,6f,3f,3f,paint)
            if(motion && isShown)postInvalidateDelayed(32)
        }
    }
    private fun agentRunBar(run:JSONObject) {
        val start=run.optLong("start",System.currentTimeMillis())
        val count=run.optInt("queued")
        root.row {
            setPadding(dp(6),0,0,0)
            addView(RunningDots(),LinearLayout.LayoutParams(dp(18),dp(18)))
            val title=label(run.str("label"),15,muted).apply {
                maxLines=1
                ellipsize=android.text.TextUtils.TruncateAt.END
                setPadding(dp(9),0,dp(9),0)
            }
            addView(title,LinearLayout.LayoutParams(0,-2,1f))
            addView(Chronometer(this@MainActivity).apply {
                setTextColor(ink)
                textSize=15f
                fontFeatureSettings="tnum"
                base=SystemClock.elapsedRealtime()-(System.currentTimeMillis()-start).coerceAtLeast(0)
                setOnChronometerTickListener {
                    val secs=((SystemClock.elapsedRealtime()-it.base)/1000).coerceAtLeast(0)
                    it.text=when {
                        secs<60 -> "${secs}s"
                        secs<3600 -> "${secs/60}m ${secs%60}s"
                        else -> "${secs/3600}h ${secs/60%60}m"
                    }
                }
                addOnAttachStateChangeListener(object:View.OnAttachStateChangeListener {
                    override fun onViewAttachedToWindow(v:View){start()}
                    override fun onViewDetachedFromWindow(v:View){stop()}
                })
            })
            if(count>0)addView(label("$count 条排队中",14,muted).apply {setPadding(dp(10),0,0,0)})
            addView(StopRunButton())
        }
    }
    private var smsUntil=0L
    private var pairShown=""
    private var pairStart=0L
    private var smsButton:TextView?=null
    private fun smsText():String {
        val left=((smsUntil-SystemClock.elapsedRealtime()+999)/1000).toInt()
        return if(left>0) "${left} 秒后重发" else "获取验证码"
    }
    private fun tickSms() {
        smsButton?.text=smsText()
        if(smsUntil>SystemClock.elapsedRealtime()) handler.postDelayed({ if(!isDestroyed) tickSms() },1000)
    }
    /** The app mark, same as the desktop icon: blue gradient tile with a white </>. */
    private fun codeMark():View = object : View(this) {
        override fun onDraw(c:Canvas) {
            val w = minOf(width,height).toFloat(); val k = w/824f
            val bg = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
                shader = android.graphics.LinearGradient(0f,0f,0f,w,Color.rgb(0x2C,0xC4,0xFF),Color.rgb(0x16,0x64,0xF0),android.graphics.Shader.TileMode.CLAMP)
            }
            c.drawRoundRect(0f,0f,w,w,190*k,190*k,bg)
            val st = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
                style = android.graphics.Paint.Style.STROKE; color = Color.argb(242,255,255,255)
                strokeWidth = 76*k; strokeCap = android.graphics.Paint.Cap.ROUND; strokeJoin = android.graphics.Paint.Join.ROUND
            }
            fun x(v:Float)=(v-100)*k
            val p = android.graphics.Path().apply {
                moveTo(x(378f),x(366f)); lineTo(x(232f),x(512f)); lineTo(x(378f),x(658f))
                moveTo(x(646f),x(366f)); lineTo(x(792f),x(512f)); lineTo(x(646f),x(658f))
                moveTo(x(574f),x(330f)); lineTo(x(450f),x(694f))
            }
            c.drawPath(p,st)
        }
    }.apply { elevation = dp(6).toFloat() }

    private fun hideKeyboard() {
        val focused=currentFocus ?: return
        if(focused !is EditText) return
        focused.clearFocus()
        (getSystemService(INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).hideSoftInputFromWindow(root.windowToken,0)
    }
    private fun brandOf(names:List<String>):Int {
        val all=names.joinToString(" ").lowercase()
        return when {
            all.contains("claude") || all.contains("anthropic") -> 1
            listOf("chatgpt","gpt","openai","codex").any { all.contains(it) } -> 2
            else -> 0
        }
    }
    /** The faces of the computer's bots: one sheet of 5 x 4 squares, each cut when first wanted. */
    private val botSheet by lazy { BitmapFactory.decodeResource(resources,R.drawable.bot_avatars) }
    private val botCuts = HashMap<Int,Bitmap>()
    private fun botCut(index:Int):Bitmap? {
        if(index !in 0..19) return null
        return botCuts.getOrPut(index) {
            val sheet=botSheet?:return null
            val w=sheet.width/5;val h=sheet.height/4
            Bitmap.createBitmap(sheet,(index%5)*w,(index/5)*h,w,h)
        }
    }
    /** A bot's face as a rounded square or a circle; a bot that is gone shows the first letter of its name. With [ring]
     *  on, a ring turns round it (the bot is working). */
    private inner class BotFace(val index:Int,val who:String,val px:Int,val round:Boolean,val ring:Boolean=false,val rim:Boolean=false):View(this@MainActivity) {
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
        // iOS: the face (px) on a white disc 3 dp wider all round; the ring turns 6 dp out from the face (56 dp for a 44 dp face)
        private val room=dp(if(rim) (if(ring) 6 else 3) else 0)
        override fun onMeasure(w:Int,h:Int)=setMeasuredDimension(px+2*room,px+2*room)
        override fun onDraw(canvas:Canvas) {
            val c=(px+2*room)/2f
            val face=android.graphics.RectF(room.toFloat(),room.toFloat(),(room+px).toFloat(),(room+px).toFloat())
            if(rim) {
                paint.style=android.graphics.Paint.Style.FILL
                paint.color=Color.WHITE
                paint.setShadowLayer(dp(4).toFloat(),0f,dp(2).toFloat(),Color.argb(60,0,0,0))
                setLayerType(LAYER_TYPE_SOFTWARE,null)
                canvas.drawCircle(c,c,px/2f+dp(3),paint)
                paint.clearShadowLayer()
                paint.style=android.graphics.Paint.Style.STROKE
                paint.strokeWidth=dp(1).toFloat()
                paint.color=Color.argb(26,0,0,0)
                canvas.drawCircle(c,c,px/2f+dp(3),paint)
            }
            val radius=if(round) face.width()/2 else face.width()*0.25f
            val clip=android.graphics.Path().apply { addRoundRect(face,radius,radius,android.graphics.Path.Direction.CW) }
            canvas.save()
            canvas.clipPath(clip)
            val bitmap=botCut(index)
            if(bitmap!=null) {
                canvas.drawBitmap(bitmap,null,face,paint)
            } else {
                paint.style=android.graphics.Paint.Style.FILL
                paint.color=blue
                canvas.drawRect(face,paint)
                paint.color=Color.WHITE
                paint.textSize=face.width()*0.45f
                paint.textAlign=android.graphics.Paint.Align.CENTER
                canvas.drawText(who.take(1),face.centerX(),face.centerY()+paint.textSize*0.35f,paint)
            }
            canvas.restore()
            if(ring) {
                paint.style=android.graphics.Paint.Style.STROKE
                paint.strokeWidth=dp(2).toFloat()+dp(1)/2f
                paint.strokeCap=android.graphics.Paint.Cap.ROUND
                paint.color=blue
                val r=px/2f+dp(6)
                canvas.drawArc(c-r,c-r,c+r,c+r,SystemClock.uptimeMillis()%1565*0.23f,237.6f,false,paint)
                if(isAttachedToWindow) postInvalidateOnAnimation()
            }
        }
    }
    /** What a bot said, as the computer shows it: the face, its name in bold, the words in a bubble. */
    private fun botBubble(item:JSONObject):View {
        val name=item.str("bot")
        val bubble=column().apply {
            background=surface(mist,14)
            setPadding(dp(12),dp(12),dp(12),dp(12))
        }
        val blocks=item.optJSONArray("blocks")
        if(blocks!=null && blocks.length()>0) {
            bubble.addView(markdown(blocks).apply {
                item.optJSONArray("files")?.let { files ->
                    for(k in 0 until files.length()) addView(fileCard(files.getJSONObject(k)),LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(8) })
                }
            })
        } else {
            bubble.addView(label(item.str("text"),17,ink).apply { setPadding(0,0,0,0);setLineSpacing(dp(4).toFloat(),1f) })
        }
        bubble.setOnLongClickListener {
            (getSystemService(CLIPBOARD_SERVICE) as android.content.ClipboardManager).setPrimaryClip(android.content.ClipData.newPlainText("V9",item.str("text")))
            hint("已复制");true
        }
        return LinearLayout(this).apply {
            orientation=LinearLayout.HORIZONTAL
            layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(7);bottomMargin=dp(7) }
            addView(BotFace(item.optInt("avatar",-1),name,dp(36),false),LinearLayout.LayoutParams(dp(36),dp(36)).apply { marginEnd=dp(10) })
            addView(column().apply {
                addView(label(name,12,ink).apply { setTypeface(null,1);setPadding(0,0,0,dp(4)) })
                addView(bubble)
            },LinearLayout.LayoutParams(0,-2,1f))
        }
    }
    /** The bots of the conversation, centred over its top: a face on a small card with the name and what it does. */
    private fun botStrip(bots:List<JSONObject>):View = LinearLayout(this).apply {
        orientation=LinearLayout.HORIZONTAL
        gravity=Gravity.CENTER_HORIZONTAL or Gravity.TOP
        setPadding(0,dp(4),0,0)
        for(bot in bots) {
            val working=bot.optBoolean("working")
            val name=bot.str("name")
            addView(FrameLayout(this@MainActivity).apply {
                val card=column().apply {
                    background=GradientDrawable().apply { setColor(Color.WHITE);cornerRadius=dp(16).toFloat();setStroke(dp(1),Color.argb(18,0,0,0)) }
                    elevation=dp(5).toFloat()
                    gravity=Gravity.CENTER_HORIZONTAL
                    setPadding(dp(14),dp(30),dp(14),dp(8))
                    minimumWidth=dp(88)
                    addView(label(name+" ›",15,ink).apply { setTypeface(null,1);setPadding(0,0,0,0);maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END })
                    addView(label(if(working) "工作中…" else "空闲",11,if(working) blue else muted).apply { setPadding(0,dp(1),0,0) })
                }
                addView(card,FrameLayout.LayoutParams(-2,-2).apply { topMargin=dp(22+(if(working) 3 else 0)) })
                val face=BotFace(bot.optInt("avatar",-1),name,dp(44),true,working,true)
                addView(face,FrameLayout.LayoutParams(-2,-2,Gravity.CENTER_HORIZONTAL or Gravity.TOP))
                contentDescription=name+(if(working) "，工作中" else "，空闲")
                setOnClickListener { bot.str("thread").takeIf { it.isNotEmpty() }?.let { openThread(it) } }
            },LinearLayout.LayoutParams(-2,-2).apply { marginStart=dp(7);marginEnd=dp(7) })
        }
    }
    /** The agent's mark, the same simplified drawing as the desktop and iPhone clients. */
    private inner class AgentMark(val names:List<String>,val px:Int):View(this@MainActivity) {
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
            style=android.graphics.Paint.Style.STROKE
            strokeCap=android.graphics.Paint.Cap.ROUND
        }
        override fun onMeasure(w:Int,h:Int)=setMeasuredDimension(px,px)
        override fun onDraw(canvas:Canvas) {
            val size=width.toFloat(); val cx=size/2; val cy=size/2; val r=size/2*0.92f
            when(brandOf(names)) {
                1 -> {
                    paint.color=Color.rgb(217,119,87); paint.strokeWidth=size*0.13f
                    for(k in 0 until 10) {
                        val a=k*Math.PI*2/10; val outer=if(k%2==0) r else r*0.72f; val inner=r*0.18f
                        val dx=Math.cos(a).toFloat(); val dy=Math.sin(a).toFloat()
                        canvas.drawLine(cx+dx*inner,cy+dy*inner,cx+dx*outer,cy+dy*outer,paint)
                    }
                }
                2 -> {
                    paint.color=muted; paint.strokeWidth=size*0.1f
                    val half=r*0.9f; val w=r*0.36f
                    for(k in 0 until 3) {
                        canvas.save(); canvas.translate(cx,cy); canvas.rotate(k*60f)
                        canvas.drawRoundRect(android.graphics.RectF(-half,-w,half,w),w,w,paint)
                        canvas.restore()
                    }
                }
                else -> {
                    paint.color=muted; paint.strokeWidth=size*0.11f
                    canvas.drawCircle(cx,cy,r*0.7f,paint)
                    paint.style=android.graphics.Paint.Style.FILL
                    canvas.drawCircle(cx,cy,r*0.22f,paint)
                    paint.style=android.graphics.Paint.Style.STROKE
                }
            }
        }
    }
    /** A computer's picture: the animal picked for it on the computer, or a screen. The same drawing as the desktop and iPhone apps. */
    private inner class DeviceMark(val icon:String,val platform:String,val px:Int):View(this@MainActivity) {
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
        private val furs=mapOf("cat" to Color.rgb(255,175,76),"panda" to Color.rgb(248,248,248),"rabbit" to Color.rgb(255,222,235),"bear" to Color.rgb(196,132,92),
            "frog" to Color.rgb(136,214,116),"chick" to Color.rgb(255,216,77),"pig" to Color.rgb(255,174,183),"koala" to Color.rgb(166,186,211))
        override fun onMeasure(w:Int,h:Int)=setMeasuredDimension(px,px)
        override fun onDraw(canvas:Canvas) {
            val fur=furs[icon]
            val size=width.toFloat(); val k=size/32f; val cx=size/2; val cy=size/2
            if(fur==null) {
                paint.style=android.graphics.Paint.Style.FILL; paint.color=blue
                canvas.drawRoundRect(android.graphics.RectF(0f,0f,size,size),size*0.27f,size*0.27f,paint)
                paint.style=android.graphics.Paint.Style.STROKE; paint.color=Color.WHITE; paint.strokeWidth=size*0.07f; paint.strokeCap=android.graphics.Paint.Cap.ROUND
                canvas.drawRoundRect(android.graphics.RectF(size*0.24f,size*0.28f,size*0.76f,size*0.62f),size*0.05f,size*0.05f,paint)
                canvas.drawLine(size*0.5f,size*0.62f,size*0.5f,size*0.72f,paint)
                canvas.drawLine(size*0.36f,size*0.73f,size*0.64f,size*0.73f,paint)
                return
            }
            val black=Color.rgb(49,39,55); val blush=Color.rgb(255,141,145); val cream=Color.rgb(255,244,219)
            paint.style=android.graphics.Paint.Style.FILL
            fun oval(x:Float,y:Float,w:Float,h:Float,c:Int) { paint.color=c; canvas.drawOval(android.graphics.RectF(cx+(x-w)*k,cy+(y-h)*k,cx+(x+w)*k,cy+(y+h)*k),paint) }
            for(s in floatArrayOf(-1f,1f)) when(icon) {
                "cat" -> {
                    paint.color=fur
                    val ear=android.graphics.Path().apply { moveTo(cx+3*s*k,cy-7*k);lineTo(cx+12*s*k,cy-14*k);lineTo(cx+13*s*k,cy);close() }
                    canvas.drawPath(ear,paint); oval(9.8f*s,-8f,1.6f,2.3f,blush)
                }
                "rabbit" -> { oval(5.7f*s,-7f,4f,9f,fur); oval(5.7f*s,-8f,1.9f,5f,blush) }
                "chick" -> oval(2f*s,-10f,2f,4f,fur)
                "frog" -> oval(7f*s,-6f,6f,6f,fur)
                else -> {
                    oval(9.5f*s,-6f,6f,6f,if(icon=="panda") black else fur)
                    if(icon!="panda") oval(9.5f*s,-6f,3.6f,3.6f,if(icon=="koala") cream else blush)
                }
            }
            oval(0f,3f,13.5f,11.5f,fur)
            if(icon=="bear" || icon=="cat") oval(0f,7f,6f,4f,cream)
            for(s in floatArrayOf(-1f,1f)) {
                val x=if(icon=="frog") 7f*s else 5.7f*s; val y=if(icon=="frog") -5f else 2f
                if(icon=="panda") oval(x,y,4f,4.7f,black)
                if(icon=="frog") oval(x,y,4f,4f,Color.WHITE)
                oval(x,y,1.8f,2.3f,black); oval(x-0.5f,y-0.8f,0.65f,0.65f,Color.WHITE); oval(9f*s,6f,2.2f,1.3f,blush)
            }
            when(icon) {
                "pig" -> { oval(0f,7f,5f,3.5f,blush); for(x in floatArrayOf(-2f,2f)) oval(x,7f,0.8f,1.3f,black) }
                "chick" -> oval(0f,6f,4f,2.2f,Color.rgb(248,131,39))
                "koala" -> oval(0f,5f,2.8f,4f,black)
                else -> {
                    if(icon!="frog") oval(0f,5f,1.8f,1.2f,black)
                    paint.style=android.graphics.Paint.Style.STROKE; paint.color=black; paint.strokeWidth=1.35f*k
                    paint.strokeCap=android.graphics.Paint.Cap.ROUND; paint.strokeJoin=android.graphics.Paint.Join.ROUND
                    val smile=android.graphics.Path().apply { moveTo(cx-2.4f*k,cy+7*k);lineTo(cx,cy+8.5f*k);lineTo(cx+2.4f*k,cy+7*k) }
                    canvas.drawPath(smile,paint)
                }
            }
        }
    }
    private val avatars = object:android.util.LruCache<String,Bitmap>(8) {}
    /** The account picture, or the default avatar (the first letter on blue) while there is none, it loads, or it fails. */
    private inner class Avatar(private val px:Int):View(this@MainActivity) {
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
        private var picture:Bitmap? = null
        private var wanted=""
        init {
            load()
        }
        private fun load() {
            val url=state.str("avatar")
            wanted=url
            if(url.isEmpty()) return
            avatars.get(url)?.let { picture=it;return }
            // kept on disk, so it shows at once on the next launch and without a network
            val saved=File(cacheDir,"avatar-"+Integer.toHexString(url.hashCode()))
            if(saved.isFile) BitmapFactory.decodeFile(saved.path)?.let { picture=it;avatars.put(url,it) }
            Executors.newSingleThreadExecutor().execute {
                val bitmap=runCatching {
                    val c=java.net.URL(url).openConnection() as java.net.HttpURLConnection
                    c.connectTimeout=8000; c.readTimeout=8000
                    if(c.responseCode!=200) null else c.inputStream.use { BitmapFactory.decodeStream(it) }
                }.getOrNull()
                if(bitmap!=null) {
                    runCatching { saved.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG,100,it) } }
                    runOnUiThread { avatars.put(url,bitmap); if(wanted==url){picture=bitmap;invalidate()} }
                }
            }
        }
        override fun onMeasure(w:Int,h:Int)=setMeasuredDimension(px,px)
        override fun onDraw(canvas:Canvas) {
            val r=width/2f
            val p=picture
            if(p!=null) {
                val shader=android.graphics.BitmapShader(p,android.graphics.Shader.TileMode.CLAMP,android.graphics.Shader.TileMode.CLAMP)
                val side=minOf(p.width,p.height).toFloat()
                val m=android.graphics.Matrix().apply { setScale(width/side,width/side); preTranslate(-(p.width-side)/2,-(p.height-side)/2) }
                shader.setLocalMatrix(m)
                paint.shader=shader
                canvas.drawCircle(r,r,r,paint)
                paint.shader=null
            } else {
                paint.color=blue
                canvas.drawCircle(r,r,r,paint)
                paint.color=Color.WHITE
                paint.textSize=width*0.45f
                paint.textAlign=android.graphics.Paint.Align.CENTER
                canvas.drawText(state.str("user").take(1),r,r-(paint.descent()+paint.ascent())/2,paint)
            }
        }
    }
    /** One conversation: the agent's mark (with a dot while it works), the title, what it is doing or where it belongs, and what needs the user. */
    private fun sessionRow(t:JSONObject,showProject:Boolean):View {
        val busy=t.optBoolean("busy")
        val approvals=t.optInt("pending_approvals")
        val questions=t.optJSONArray("questions")?.length() ?: 0
        val place=listOf(if(showProject) t.str("project") else "",t.str("botName").ifEmpty { t.str("agent") }).filter { it.isNotEmpty() }.joinToString(" · ")
        return LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            setPadding(dp(4),dp(9),dp(4),dp(9))
            minimumHeight=dp(60)
            addView(FrameLayout(this@MainActivity).apply {
                clipChildren=false
                if(t.str("botName").isNotEmpty()) addView(BotFace(t.optInt("botAvatar",-1),t.str("botName"),dp(42),true),FrameLayout.LayoutParams(dp(42),dp(42)))
                else {
                    addView(FrameLayout(this@MainActivity).apply {
                        background=surface(mist,21)
                        addView(AgentMark(listOf(t.str("agent"),t.str("agent_kind")),dp(22)),FrameLayout.LayoutParams(dp(22),dp(22),Gravity.CENTER))
                    },FrameLayout.LayoutParams(dp(42),dp(42)))
                }
                if(busy) addView(View(this@MainActivity).apply {
                    background=GradientDrawable().apply { shape=GradientDrawable.OVAL;setColor(blue);setStroke(dp(2)+dp(1)/2,Color.WHITE) }
                },FrameLayout.LayoutParams(dp(18),dp(18),Gravity.BOTTOM or Gravity.END).apply { marginEnd=-dp(2);bottomMargin=-dp(2) })
            },LinearLayout.LayoutParams(dp(42),dp(42)).apply { marginEnd=dp(12) })
            addView(column().apply {
                addView(medium(label(t.str("title").ifBlank { "新会话" },17)).apply {setPadding(0,0,0,0);maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END})
                val sub=if(busy) t.str("operation").ifBlank { "正在运行…" } else place
                if(sub.isNotEmpty()) addView(label(sub,12,if(busy) blue else muted).apply {setPadding(0,dp(4),0,0);maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END})
            },LinearLayout.LayoutParams(0,-2,1f).apply { marginEnd=dp(8) })
            val badge=when { approvals>0 -> "待审批 $approvals" to orange; questions>0 -> "待回答" to blue; else -> null }
            if(badge!=null) addView(label(badge.first,12,Color.WHITE).apply {
                setTypeface(null,1);background=surface(badge.second,12);setPadding(dp(8),dp(3),dp(8),dp(3))
            }) else addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_chevron_right);setColorFilter(tertiary) },LinearLayout.LayoutParams(dp(14),dp(14)).apply { marginEnd=dp(2) })
            setOnClickListener { openThread(t.str("id")) }
            setOnLongClickListener { confirmDelete(t);true }
        }
    }
    /** Asks before a conversation is deleted for good (on the computer too, when it is one of the computer's). */
    private fun confirmDelete(t:JSONObject) {
        menu?.dismiss()
        val name=t.str("title").ifBlank { "新会话" }
        android.app.AlertDialog.Builder(this).setTitle("删除这个会话？")
            .setMessage("「"+name+"」将被永久删除，无法恢复。"+(if(agentMode()) "" else "电脑上的这个会话也会一起删除。"))
            .setPositiveButton("删除") { _,_ -> runOp("delete_thread","id" to t.str("id")) }
            .setNegativeButton("取消",null).show()
    }
    private fun markView(names:List<String>,size:Int)=AgentMark(names,dp(size)).apply {
        layoutParams=LinearLayout.LayoutParams(dp(size),dp(size)).apply { marginEnd=dp(8) }
    }
    private fun pickMenu(anchor:View,entries:List<Triple<String,List<String>?,Boolean>>,onPick:(Int)->Unit) {
        val pane=column().apply { background=surface(Color.WHITE,14);setPadding(dp(4),dp(4),dp(4),dp(4));minimumWidth=dp(200) }
        val popup=PopupWindow(pane,-2,-2,true)
        entries.forEachIndexed { i,(text,marks,on) ->
            pane.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER_VERTICAL
                setPadding(dp(12),0,dp(16),0)
                if(marks!=null) addView(markView(marks,18))
                addView(label(text,17,ink).apply { setPadding(0,dp(12),dp(20),dp(12)) },LinearLayout.LayoutParams(0,-2,1f))
                if(on) addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_check);setColorFilter(ink) },LinearLayout.LayoutParams(dp(16),dp(16)))
                setOnClickListener { popup.dismiss(); onPick(i) }
            })
        }
        popup.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Color.TRANSPARENT))
        popup.elevation=dp(8).toFloat()
        pane.measure(0,0)
        popup.showAsDropDown(anchor,0,0)
    }
    private fun chip(text:String,marks:List<String>?,arrow:Boolean,symbol:Int=0,click:(View)->Unit)=LinearLayout(this).apply {
        gravity=Gravity.CENTER_VERTICAL
        setPadding(dp(8),0,dp(8),0)
        minimumHeight=dp(30)
        if(marks!=null) addView(markView(marks,16).apply { (layoutParams as LinearLayout.LayoutParams).marginEnd=dp(4) })
        if(symbol!=0) addView(ImageView(this@MainActivity).apply { setImageResource(symbol);setColorFilter(muted) },LinearLayout.LayoutParams(dp(15),dp(15)).apply { marginEnd=dp(4) })
        addView(label(text,13,muted).apply {
            setPadding(0,0,0,0); maxLines=1; maxWidth=dp(150)
            ellipsize=android.text.TextUtils.TruncateAt.END
        })
        if(arrow) addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_chevron_down);setColorFilter(muted) },LinearLayout.LayoutParams(dp(10),dp(10)).apply { marginStart=dp(4) })
        layoutParams=LinearLayout.LayoutParams(-2,-2).apply { marginEnd=dp(6) }
        setOnClickListener { click(this) }
    }
    /** Under the message box: agent and project on the left; model, effort and mode on the right. */
    private fun choiceBar() {
        val thread=state.str("thread")
        val meta=state.rows("threads").find { it.str("id")==thread } ?: return
        val agents=state.rows("agents")
        val choices=meta.optJSONObject("choices")
        val busy=meta.optBoolean("busy")
        root.row {
            setPadding(0,0,0,dp(6))
            setBackgroundColor(Color.argb(240,249,249,249))
            if(agents.isNotEmpty()) {
                val cur=agents.find { it.str("id")==meta.str("connection") }
                val name=cur?.str("name")?.ifBlank { null } ?: meta.str("agent").ifBlank { "Agent" }
                val marks=listOf(cur?.str("name") ?: meta.str("agent"),cur?.str("agent") ?: meta.str("agent_kind"))
                addView(chip(name,marks,true) { anchor ->
                    if(!busy) pickMenu(anchor,agents.map { Triple(it.str("name"),listOf(it.str("name"),it.str("agent")),it.str("id")==meta.str("connection")) }) { i ->
                        if(agents[i].str("id")!=meta.str("connection")) runOp("switch_agent","thread" to thread,"connection" to agents[i].str("id"))
                    }
                }.apply { alpha=if(busy) 0.4f else 1f })
            }
            if(meta.str("project").isNotEmpty()) addView(chip(meta.str("project"),null,false,R.drawable.ic_folder) {})
            addView(View(this@MainActivity),LinearLayout.LayoutParams(0,1,1f))
            for((kind,title) in listOf("model" to "模型","effort" to "推理强度","mode" to "模式")) {
                val c=choices?.optJSONObject(kind) ?: continue
                val options=c.rows("options")
                if(options.isEmpty()) continue
                val cur=c.str("current")
                addView(chip(options.find { it.str("value")==cur }?.str("name") ?: cur,null,false) { anchor ->
                    pickMenu(anchor,options.map { Triple(it.str("name"),null,it.str("value")==cur) }) { i ->
                        runOp("choose","thread" to thread,"kind" to kind,"value" to options[i].str("value"))
                    }
                })
            }
        }
    }
    /** The agent's guess at the next message, offered in the empty box once the thread is idle. */
    private fun suggestion():String {
        val meta=state.rows("threads").find { it.str("id")==state.str("thread") } ?: return ""
        return if(meta.optBoolean("busy")) "" else meta.str("suggestion")
    }
    private fun idleHint()=suggestion().ifEmpty { "发消息或按住说话…" }
    /** The list of bots over the box while an @ is being typed; filled by [updateMentions]. */
    private var mentionBox:LinearLayout?=null
    /** The word being typed, if it is an @ (the computer's rule: at the start of a word, then letters, digits, - or _). */
    private fun mentionWord():String? {
        val word=draft.text.toString().split(Regex("\\s"),limit=0).lastOrNull().orEmpty()
        if(!word.startsWith("@") || !word.drop(1).all { it.isLetterOrDigit() || it=='-' || it=='_' }) return null
        return word
    }
    /** Shows the bots the word could be: those of the computer (not the one this conversation belongs to), by the start of their name. */
    private fun updateMentions() {
        val box=mentionBox ?: return
        box.removeAllViews()
        val word=mentionWord()
        if(word==null || attachment!=null || state.str("thread").isEmpty()) { box.visibility=View.GONE;return }
        val query=word.drop(1).lowercase()
        val choices=state.rows("mentionable").filter { query.isEmpty() || it.str("mention").lowercase().startsWith(query) }.take(5)
        box.visibility=if(choices.isEmpty()) View.GONE else View.VISIBLE
        for((n,bot) in choices.withIndex()) {
          if(n>0) box.addView(hairline(52))
          box.addView(LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            setPadding(dp(12),dp(7),dp(12),dp(7))
            addView(BotFace(bot.optInt("avatar",-1),bot.str("name"),dp(30),true),LinearLayout.LayoutParams(dp(30),dp(30)).apply { marginEnd=dp(10) })
            addView(medium(label("@"+bot.str("mention"),17,ink)).apply {setPadding(0,0,0,0);maxLines=1},LinearLayout.LayoutParams(0,-2,1f))
            if(bot.optBoolean("working")) addView(label("工作中",12,blue).apply {setPadding(0,0,0,0)})
            setOnClickListener {
                val text=draft.text.toString()
                val cut=text.length-word.length
                draft.setText(text.substring(0,cut)+"@"+bot.str("mention")+" ")
                draft.setSelection(draft.text.length)
                draft.requestFocus()
            }
          })
        }
    }
    private fun composer() {
        val ready=attachment==null && !preparing && !sending
        // the bots to pick from while an @ is being typed
        mentionBox=column().apply {
            background=surface(mist,14)
            visibility=View.GONE
            layoutParams=LinearLayout.LayoutParams(-1,-2).apply { bottomMargin=dp(4) }
        }.also { root.addView(it) }
        updateMentions()
        if(!state.has("approval") || state.isNull("approval")) state.optJSONObject("run")?.let { agentRunBar(it) }
        root.row {
            background=GradientDrawable().apply { setColor(Color.WHITE);cornerRadius=dp(22).toFloat();setStroke(dp(1),Color.argb(26,0,0,0)) }
            elevation=dp(3).toFloat()
            gravity=Gravity.BOTTOM
            setPadding(dp(5),dp(5),dp(5),dp(5))
            if(ready)addView(composerIcon(R.drawable.composer_camera,"拍照"){mediaAction(0)})
            draft.hint=if(attachment==null) idleHint() else "添加说明…"
            draft.isEnabled=!sending
            fill(draft)
            if(attachment==null && suggestion().isNotEmpty() && draft.text.isEmpty()) addView(label("填入",13,ink).apply {
                background=surface(mist,14)
                setPadding(dp(10),dp(5),dp(10),dp(5))
                contentDescription="填入建议的下一条消息"
                setOnClickListener { draft.setText(suggestion());draft.setSelection(draft.text.length);draft.requestFocus() }
            },LinearLayout.LayoutParams(-2,-2).apply { bottomMargin=dp(10);marginEnd=dp(4) })
            if(ready){
                sideAction=composerIcon(R.drawable.composer_voice,"录制语音"){if(hasContent()) chooseMedia() else mediaAction(2)}
                addView(sideAction)
            }
            sendButton=composerIcon(R.drawable.composer_plus,"更多发送方式"){
                if(hasContent()) sendDraft() else chooseMedia()
            }
            addView(sendButton)
            updateSendButton()
        }
    }
    private fun sendDraft(){
                if(!sending && !preparing) {
                    val payload=attachment
                    if(payload!=null) {
                        player?.release();player=null
                        sending=true
                        requestToken=java.util.UUID.randomUUID().toString()
                        runOp("media","kind" to if(audioFile!=null)"voice" else "photo","thread" to mediaThread,
                            "text" to draft.text.toString(),"data" to payload,"token" to requestToken)
                        render()
                    } else if(draft.text.isNotBlank()) runOp("send","text" to draft.text.toString())
                }
    }
    private fun chooseMedia(){
        val thread=state.str("thread")
        android.app.AlertDialog.Builder(this).setItems(arrayOf("拍照","选择图片","录制语音","听写成文字")) { _,i ->
            if(thread!=state.str("thread") || thread.isEmpty()) return@setItems
            mediaAction(i)
        }.show()
    }
    private fun mediaAction(i:Int) {
            if(pressing || sending || preparing || attachment!=null || state.str("thread").isEmpty())return
            mediaThread=state.str("thread")
            when(i) {
                0 -> if(checkSelfPermission(android.Manifest.permission.CAMERA)!=PackageManager.PERMISSION_GRANTED)
                    requestPermissions(arrayOf(android.Manifest.permission.CAMERA),93) else capture()
                1 -> runCatching { startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                    type="image/*";addCategory(Intent.CATEGORY_OPENABLE)
                },201) }.onFailure {hint("无法打开图片选择器")}
                2 -> if(checkSelfPermission(android.Manifest.permission.RECORD_AUDIO)!=PackageManager.PERMISSION_GRANTED)
                    requestPermissions(arrayOf(android.Manifest.permission.RECORD_AUDIO),92) else recordVoice()
                else -> dictate()
            }
    }
    private fun dictate(){
        mediaThread=state.str("thread")
        runCatching {startActivityForResult(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
            putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL,RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            putExtra(RecognizerIntent.EXTRA_LANGUAGE,"zh-CN")
            putExtra(RecognizerIntent.EXTRA_PROMPT,"说话后可编辑文字")
        },202)}.onFailure {hint("未找到系统语音识别服务")}
    }
    private fun loadPhoto(uri:android.net.Uri,temporary:File?=null) {
        val id=++generation
        preparing=true;render()
        pictures.execute {
            val result=runCatching {
                val bitmap=if(Build.VERSION.SDK_INT>=28) {
                    android.graphics.ImageDecoder.decodeBitmap(android.graphics.ImageDecoder.createSource(contentResolver,uri)){decoder,info,_ ->
                        val w=info.size.width;val h=info.size.height
                        val scale=minOf(1.0,1600.0/maxOf(w,h))
                        decoder.setTargetSize(maxOf(1,(w*scale).toInt()),maxOf(1,(h*scale).toInt()))
                        decoder.allocator=android.graphics.ImageDecoder.ALLOCATOR_SOFTWARE
                    }
                } else {
                    val opts=BitmapFactory.Options().apply {inJustDecodeBounds=true}
                    contentResolver.openInputStream(uri)!!.use {BitmapFactory.decodeStream(it,null,opts)}
                    opts.inJustDecodeBounds=false
                    while(maxOf(opts.outWidth,opts.outHeight)/opts.inSampleSize>1600) opts.inSampleSize*=2
                    contentResolver.openInputStream(uri)!!.use {BitmapFactory.decodeStream(it,null,opts)}!!
                }
                val bytes=ByteArrayOutputStream()
                check(bitmap.compress(Bitmap.CompressFormat.PNG,100,bytes) && bytes.size()<=10*1024*1024)
                bitmap to Base64.encodeToString(bytes.toByteArray(),Base64.NO_WRAP)
            }.getOrNull()
            temporary?.delete()
            runOnUiThread {
                if(isDestroyed || generation!=id) return@runOnUiThread
                preparing=false
                if(result==null)hint("无法读取图片或图片过大")
                else {photoPreview=result.first;attachment=result.second}
                render()
            }
        }
    }
    private var pressing=false
    private var deferredRender=false
    private var sliding=false
    private var downY=0f
    private var startedAt=0L
    private var dictationToken=""
    private fun hostDictates()=state.optInt("hostVersion")>=11
    /** Hold to talk: the recording goes to the computer, which answers with the text; that text is sent. */
    private fun finishDictation() {
        val r=recorder?:return
        recordingDialog?.dismiss();recordingDialog=null
        val data=try {
            r.stop();r.release();recorder=null
            val file=audioFile!!
            check(file.length() in 1000L..3000000L)
            Base64.encodeToString(file.readBytes(),Base64.NO_WRAP)
        } catch(e:Exception) {null}
        audioFile?.delete();audioFile=null
        if(data==null || mediaThread!=state.str("thread") || draft.text.isNotEmpty()) {
            clearMedia();hint(if(data==null)"录音失败或时间太短" else "会话已切换，未发送");return
        }
        val id=java.util.UUID.randomUUID().toString()
        dictationToken=id
        draft.hint="电脑正在识别…"
        runOp("dictate","id" to id,"data" to data)
        handler.postDelayed({ if(dictationToken==id){dictationToken="";draft.hint=idleHint();hint("电脑识别超时，请重试")} },90000)
    }
    /** Called with every new state: the answer of the computer, or why the request failed. */
    private fun checkDictation(op:String) {
        if(dictationToken.isEmpty()) return
        val reply=state.optJSONObject("dictation")
        if(reply!=null && reply.str("id")==dictationToken) {
            dictationToken="";draft.hint=idleHint()
            val words=reply.str("text").trim()
            when {
                reply.str("error").isNotEmpty() -> hint(reply.str("error"))
                words.isEmpty() -> hint("没听清，请重试")
                mediaThread==state.str("thread") && draft.text.isEmpty() -> runOp("send","text" to words)
            }
        } else if(op=="dictate" && state.str("note").isNotEmpty()) {
            dictationToken="";draft.hint=idleHint();hint(state.str("note"))
        }
    }
    private var hearing:android.speech.SpeechRecognizer?=null
    private var heard=""
    private var releasing=false
    private fun stopHearing() {
        hearing?.let { it.setRecognitionListener(null);it.cancel();it.destroy() }
        hearing=null;releasing=false
    }
    private fun startHoldDictation():Boolean {
        if(!android.speech.SpeechRecognizer.isRecognitionAvailable(this)) return false
        val r=android.speech.SpeechRecognizer.createSpeechRecognizer(this)
        hearing=r;heard="";releasing=false
        fun first(b:Bundle?)=b?.getStringArrayList(android.speech.SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
        fun done(text:String) {
            if(hearing!==r) return
            val send=releasing
            stopHearing()
            if(!send) return
            val words=text.trim()
            if(words.isEmpty()) {hint("没听清，请重试");render()}
            else if(mediaThread==state.str("thread") && draft.text.isEmpty()) runOp("send","text" to words)
            else render()
        }
        r.setRecognitionListener(object:android.speech.RecognitionListener {
            override fun onResults(b:Bundle?) = done(first(b).ifEmpty { heard })
            override fun onPartialResults(b:Bundle?) { first(b).takeIf { it.isNotEmpty() }?.let { heard=it } }
            override fun onError(error:Int) = done(heard)
            override fun onReadyForSpeech(p:Bundle?) {}
            override fun onBeginningOfSpeech() {}
            override fun onRmsChanged(v:Float) {}
            override fun onBufferReceived(b:ByteArray?) {}
            override fun onEndOfSpeech() {}
            override fun onEvent(t:Int,b:Bundle?) {}
        })
        r.startListening(Intent(android.speech.RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(android.speech.RecognizerIntent.EXTRA_LANGUAGE_MODEL,android.speech.RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(android.speech.RecognizerIntent.EXTRA_LANGUAGE,"zh-CN")
            .putExtra(android.speech.RecognizerIntent.EXTRA_PARTIAL_RESULTS,true)
            .putExtra(android.speech.RecognizerIntent.EXTRA_MAX_RESULTS,1)
            .putExtra(android.speech.RecognizerIntent.EXTRA_PREFER_OFFLINE,false))
        startedAt=SystemClock.elapsedRealtime()
        showHold()
        handler.post(object:Runnable {
            override fun run() {
                if(hearing!==r || releasing) return
                if(SystemClock.elapsedRealtime()-startedAt>=120000) {resetHold();releasing=true;r.stopListening();return}
                showHold()
                handler.postDelayed(this,500)
            }
        })
        return true
    }
    private val startHold=Runnable {
        if(!pressing || mediaThread!=state.str("thread") || draft.text.isNotEmpty()) {
            cancelHold()
        } else if(checkSelfPermission(android.Manifest.permission.RECORD_AUDIO)!=PackageManager.PERMISSION_GRANTED) {
            cancelHold()
            requestPermissions(arrayOf(android.Manifest.permission.RECORD_AUDIO),94)
        } else {
            // hold to talk: the words are recognized while held and sent as text, not as a voice message
            if(hostDictates()) {
                // the computer's speech model is better than the phone's: record, and send the recording to it
                recordVoice(true)
                if(recorder!=null) draft.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            } else if(startHoldDictation()) draft.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            else {
                recordVoice(true)
                if(recorder!=null) draft.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            }
        }
    }
    private fun resetHold(){
        handler.removeCallbacks(startHold)
        if(pressing){
            draft.parent?.requestDisallowInterceptTouchEvent(false)
            draft.hint=idleHint()
            draft.setHintTextColor(Color.rgb(145,147,153))
        }
        pressing=false;sliding=false
    }
    private fun cancelHold(){
        if(pressing)clearMedia()
        if(deferredRender)render()
    }
    private fun showHold(){
        val seconds=(SystemClock.elapsedRealtime()-startedAt)/1000
        draft.hint=if(sliding)"松开取消" else if(hearing!=null)"正在听… "+(heard.ifEmpty{"松开发送文字"})+" · 上滑取消" else "松开发送 · 上滑取消  "+seconds+"s"
        draft.setHintTextColor(if(sliding) Color.RED else blue)
    }
    private fun handleHold(e:MotionEvent):Boolean {
        if(!pressing && e.actionMasked!=MotionEvent.ACTION_DOWN)return false
        when(e.actionMasked){
            MotionEvent.ACTION_DOWN -> {
                if(draft.text.isNotEmpty() || attachment!=null || sending || preparing || recorder!=null || hearing!=null || dictationToken.isNotEmpty() || state.str("thread").isEmpty())return false
                pressing=true;sliding=false;downY=e.rawY
                mediaThread=state.str("thread")
                draft.parent?.requestDisallowInterceptTouchEvent(true)
                handler.postDelayed(startHold,250)
            }
            MotionEvent.ACTION_MOVE -> if(pressing){
                sliding=downY-e.rawY>dp(55)
                if(recorder!=null || hearing!=null)showHold()
            }
            MotionEvent.ACTION_UP -> if(pressing){
                val cancel=sliding || downY-e.rawY>dp(55) || mediaThread!=state.str("thread") || draft.text.isNotEmpty()
                if(cancel){cancelHold();return true}
                if(hearing!=null) {
                    if(SystemClock.elapsedRealtime()-startedAt<500){cancelHold();hint("说话时间太短，请重试")}
                    else {resetHold();releasing=true;hearing?.stopListening()}
                } else if(recorder==null){
                    resetHold()
                    if(deferredRender)render()
                    draft.requestFocus()
                    draft.post {getSystemService(android.view.inputmethod.InputMethodManager::class.java).showSoftInput(draft,0)}
                } else if(SystemClock.elapsedRealtime()-startedAt<500){
                    cancelHold();hint("说话时间太短，请重试")
                } else {
                    resetHold()
                    if(hostDictates()) finishDictation() else finishVoice(true)
                }
            }
            MotionEvent.ACTION_CANCEL,MotionEvent.ACTION_POINTER_DOWN -> if(pressing)cancelHold()
            else -> return false
        }
        return true
    }
    private fun recordVoice(hold:Boolean=false){

        try {
            val file=File.createTempFile("voice-",".m4a",cacheDir)
            audioFile=file
            val r=if(Build.VERSION.SDK_INT>=31)MediaRecorder(this) else MediaRecorder()
            recorder=r
            r.setAudioSource(MediaRecorder.AudioSource.MIC)
            r.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4)
            r.setAudioEncoder(MediaRecorder.AudioEncoder.AAC)
            r.setAudioSamplingRate(44100);r.setAudioEncodingBitRate(64000)
            r.setOutputFile(file.absolutePath);r.prepare();r.start()
            val started=SystemClock.elapsedRealtime()
            startedAt=started
            if(hold)showHold()
            else recordingDialog=android.app.AlertDialog.Builder(this).setTitle("语音录制").setMessage("录音中…")
                .setPositiveButton("结束录音"){_,_->finishVoice()}
                .setNegativeButton("取消"){_,_->clearMedia()}
                .setOnCancelListener {clearMedia()}.show()
            handler.post(object:Runnable {
                override fun run(){
                    if(recorder!==r)return
                    val elapsed=(SystemClock.elapsedRealtime()-started)/1000
                    if(elapsed>=120){
                        if(hold && sliding)cancelHold() else {resetHold();finishVoice()}
                        return
                    }
                    if(hold)showHold()
                    recordingDialog?.setMessage("录音中 · $elapsed / 120 秒")
                    handler.postDelayed(this,500)
                }
            })
        }catch(e:Exception){clearMedia();hint("无法启动录音")}
    }
    private fun finishVoice(autoSend:Boolean=false){
        val r=recorder?:return
        recordingDialog?.dismiss();recordingDialog=null
        try {
            r.stop();r.release();recorder=null
            val file=audioFile!!
            check(file.length() in 1000L..10485760L)
            attachment=Base64.encodeToString(file.readBytes(),Base64.NO_WRAP)
        }catch(e:Exception){clearMedia();hint("录音失败或时间太短")}
        if(autoSend && attachment!=null && mediaThread==state.str("thread") && draft.text.isEmpty()) sendDraft()
        else render()
    }
    private fun playVoice(){
        player?.release()
        player=MediaPlayer.create(this,android.net.Uri.fromFile(audioFile!!))
        player?.start()?:hint("无法播放录音")
    }
    private val thumbnails = object:android.util.LruCache<String,Bitmap>(16*1024*1024) {
        override fun sizeOf(key:String,value:Bitmap) = value.byteCount
    }
    private val remotePictures = Executors.newCachedThreadPool()
    private var fetchingFile=false
    /** A file of the computer an agent's reply names: tap to fetch it and open it in an app that can show it. */
    private fun fileCard(f:JSONObject):View {
        val path=f.str("path")
        return LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            background=surface(Color.WHITE,12,true)
            setPadding(dp(10),dp(8),dp(10),dp(8))
            addView(TextView(this@MainActivity).apply {
                text="▤";textSize=18f;setTextColor(blue);gravity=Gravity.CENTER
                background=surface(Color.rgb(228,236,255),10)
            },LinearLayout.LayoutParams(dp(40),dp(40)).apply { marginEnd=dp(12) })
            addView(column().apply {
                addView(label(f.str("name"),15,ink).apply {setTypeface(null,1);setPadding(0,0,0,0);maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END})
                addView(label("点击从电脑取回并查看",12,muted).apply {setPadding(0,dp(2),0,0)})
            },LinearLayout.LayoutParams(0,-2,1f))
            addView(label("↓",18,muted).apply {setPadding(dp(6),0,dp(4),0)})
            setOnClickListener { openRemoteFile(path) }
        }
    }
    private fun openRemoteFile(path:String) {
        if(fetchingFile) return
        fetchingFile=true
        val name=path.substringAfterLast('/')
        hint("正在从电脑取「$name」…")
        remotePictures.execute {
            var encoded=""
            var tries=0
            while(tries++<150) {
                encoded=call(JSONObject().put("op","image").put("id","file:"+path).toString())
                if(encoded.isNotEmpty()) break
                Thread.sleep(400)
            }
            val result=runCatching {
                check(encoded.isNotEmpty() && encoded!="!")
                val dir=File(cacheDir,"capture").apply {mkdirs()}
                val file=File(dir,java.util.UUID.randomUUID().toString().take(8)+"-"+name)
                file.writeBytes(Base64.decode(encoded,Base64.DEFAULT))
                file
            }
            runOnUiThread {
                fetchingFile=false
                if(isDestroyed) return@runOnUiThread
                val file=result.getOrNull()
                if(file==null) {
                    hint(if(encoded.isEmpty()) "电脑没有响应，请确认电脑端在线" else "文件不存在、超过 20 MB，或出于安全不允许在手机上查看")
                    return@runOnUiThread
                }
                val uri=androidx.core.content.FileProvider.getUriForFile(this,"$packageName.capture",file)
                val mime=android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "*/*"
                val view=Intent(Intent.ACTION_VIEW).setDataAndType(uri,mime).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                try { startActivity(Intent.createChooser(view,name)) }
                catch(e:Exception) {
                    try {
                        startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType(mime).putExtra(Intent.EXTRA_STREAM,uri).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),name))
                    } catch(e2:Exception) {hint("没有可以打开此类文件的应用")}
                }
            }
        }
    }
    private fun decodePicture(key:String, limit:Int):Bitmap? = runCatching {
        // a picture of the computer or the web comes after a request: ask again until it is there
        val remote = key.startsWith("file:") || key.startsWith("url:")
        var encoded = call(JSONObject().put("op","image").put("id",key).toString())
        var tries = 0
        while(remote && encoded.isEmpty() && tries++<60) {
            Thread.sleep(400)
            encoded = call(JSONObject().put("op","image").put("id",key).toString())
        }
        val bytes = Base64.decode(encoded,Base64.DEFAULT)
        val options = BitmapFactory.Options().apply {inJustDecodeBounds=true}
        BitmapFactory.decodeByteArray(bytes,0,bytes.size,options)
        if(options.outWidth<=0 || options.outHeight<=0) return null
        options.inJustDecodeBounds=false
        while(maxOf(options.outWidth,options.outHeight)/options.inSampleSize>limit) options.inSampleSize*=2
        BitmapFactory.decodeByteArray(bytes,0,bytes.size,options)
    }.getOrNull()

    private fun showPicture(key:String, thumb:Bitmap) {
        val dialog = android.app.Dialog(this,android.R.style.Theme_Black_NoTitleBar_Fullscreen)
        val frame = FrameLayout(this)
        val image = ImageView(this).apply { setImageBitmap(thumb); scaleType=ImageView.ScaleType.FIT_CENTER }
        val pinch = ScaleGestureDetector(this,object:ScaleGestureDetector.SimpleOnScaleGestureListener(){
            override fun onScale(detector:ScaleGestureDetector):Boolean {
                image.scaleX=(image.scaleX*detector.scaleFactor).coerceIn(1f,8f)
                image.scaleY=image.scaleX
                if(image.scaleX==1f){image.translationX=0f;image.translationY=0f}
                return true
            }
        })
        var x=0f; var y=0f
        frame.setOnTouchListener { _,e ->
            pinch.onTouchEvent(e)
            if(e.actionMasked==MotionEvent.ACTION_MOVE && e.pointerCount==1 && image.scaleX>1f) {
                val dx=image.width*(image.scaleX-1f)/2
                val dy=image.height*(image.scaleY-1f)/2
                image.translationX=(image.translationX+e.x-x).coerceIn(-dx,dx)
                image.translationY=(image.translationY+e.y-y).coerceIn(-dy,dy)
            }
            x=e.x; y=e.y
            true
        }
        frame.addView(image,FrameLayout.LayoutParams(-1,-1))
        frame.addView(action("×","关闭图片"){dialog.dismiss()},FrameLayout.LayoutParams(dp(44),dp(44),Gravity.TOP or Gravity.END).apply {topMargin=dp(40);marginEnd=dp(14)})
        dialog.setContentView(frame)
        dialog.show()
        dialog.window?.setLayout(-1,-1)
        pictures.execute {
            val detail=decodePicture(key,3072)
            image.post {if(dialog.isShowing && detail!=null)image.setImageBitmap(detail)}
        }
    }

    private inner class Picture(private val key:String,private val leading:Boolean=false):ImageView(this@MainActivity) {
        private var loading=false
        init {
            layoutParams=LinearLayout.LayoutParams(if(leading) dp(300) else dp(236),if(leading) dp(240) else dp(190)).apply {gravity=if(leading) Gravity.START else Gravity.END;topMargin=dp(12)}
            background=surface(mist,16)
            clipToOutline=true
            contentDescription="查看大图"
            scaleType=ScaleType.FIT_CENTER
        }
        private fun display(bitmap:Bitmap?) {
            if(bitmap==null) {
                setImageResource(android.R.drawable.ic_menu_report_image)
                contentDescription="图片无法加载"
                return
            }
            setImageBitmap(bitmap)
            setOnClickListener {showPicture(key,bitmap)}
        }
        override fun onDraw(canvas:Canvas) {
            if(!loading) {
                loading=true
                val cached=thumbnails.get(key)
                if(cached!=null) display(cached) else (if(key.startsWith("file:")||key.startsWith("url:")) remotePictures else pictures).execute {
                    val bitmap=decodePicture(key,900)
                    runOnUiThread {
                        if(isAttachedToWindow){
                            if(bitmap!=null) thumbnails.put(key,bitmap)
                            display(bitmap)
                        }
                    }
                }
            }
            super.onDraw(canvas)
        }
    }
    private fun approvalPrefix(t:JSONObject)=if(t.optInt("pending_approvals")>0)"[待审批] " else ""
    private var questionDialog:android.app.Dialog?=null
    private var questionKey=""
    private fun pendingQuestions():List<JSONObject> =
        state.rows("threads").find { it.str("id")==state.str("thread") }?.rows("questions") ?: emptyList()
    /** A sheet that rises from the bottom (iOS: a medium/large detent): a title, "稍后处理" on the right, the content under them. */
    private fun bottomSheet(title:String, content:View):android.app.Dialog {
        val dialog=android.app.Dialog(this)
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE)
        val sheet=column().apply {
            background=GradientDrawable().apply { setColor(Color.WHITE);cornerRadii=floatArrayOf(dp(20).toFloat(),dp(20).toFloat(),dp(20).toFloat(),dp(20).toFloat(),0f,0f,0f,0f) }
            addView(View(this@MainActivity).apply { background=surface(Color.rgb(209,209,214),3) },LinearLayout.LayoutParams(dp(36),dp(5)).apply { gravity=Gravity.CENTER_HORIZONTAL;topMargin=dp(8) })
            addView(FrameLayout(this@MainActivity).apply {
                addView(label(title,17).apply {gravity=Gravity.CENTER;setTypeface(null,1);setPadding(dp(80),dp(14),dp(80),dp(14));maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END},FrameLayout.LayoutParams(-1,-2))
                addView(label("稍后处理",16,blue).apply {setPadding(dp(16),dp(14),dp(16),dp(14));setOnClickListener {dialog.dismiss()}},FrameLayout.LayoutParams(-2,-2,Gravity.END))
            })
            addView(ScrollView(this@MainActivity).apply { addView(content) },LinearLayout.LayoutParams(-1,-2))
        }
        dialog.setContentView(sheet)
        dialog.window?.apply {
            setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Color.TRANSPARENT))
            setGravity(Gravity.BOTTOM)
            setLayout(WindowManager.LayoutParams.MATCH_PARENT,WindowManager.LayoutParams.WRAP_CONTENT)
            setDimAmount(0.3f)
            setWindowAnimations(android.R.style.Animation_InputMethod)
            setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
        // never taller than 85 % of the screen: the content scrolls
        val limit=resources.displayMetrics.heightPixels*85/100
        sheet.getChildAt(2).let { scroll ->
            scroll.viewTreeObserver.addOnGlobalLayoutListener {
                val room=limit-(sheet.height-scroll.height)
                if(scroll.height>room && room>0) scroll.layoutParams=(scroll.layoutParams as LinearLayout.LayoutParams).apply { height=room }
            }
        }
        return dialog
    }
    /** A filled blue button (iOS borderedProminent) or a tinted one (bordered). */
    private fun sheetButton(text:String, tint:Int, filled:Boolean, click:()->Unit) = label(text,17,if(filled) Color.WHITE else tint).apply {
        gravity=Gravity.CENTER
        setPadding(dp(14),dp(12),dp(14),dp(12))
        background=surface(if(filled) tint else Color.argb(36,Color.red(tint),Color.green(tint),Color.blue(tint)),10)
        setOnClickListener { click() }
        layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(12) }
    }
    /** The agent's question: its options, a box for an own answer, and submit, skip or ignore. */
    private fun showQuestion(q:JSONObject,count:Int) {
        questionKey=state.str("thread")+"|"+q.str("title")
        val thread=state.str("thread")
        val options=q.optJSONArray("options")?.let { a -> (0 until a.length()).map { a.getString(it) } } ?: emptyList()
        var selected=-1
        val content=column().apply { setPadding(dp(16),dp(4),dp(16),dp(20)) }
        val own=input("或输入自己的回答",InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE).apply {
            setSingleLine(false);maxLines=5;background=surface(mist,12);setPadding(dp(12),dp(12),dp(12),dp(12))
        }
        val cards=mutableListOf<View>()
        val badges=mutableListOf<TextView>()
        var submit:TextView?=null
        fun answer()=if(selected>=0) options[selected] else own.text.toString().trim()
        fun paint() {
            cards.forEachIndexed { i,c -> c.background=GradientDrawable().apply { setColor(mist);cornerRadius=dp(12).toFloat();if(i==selected) setStroke(dp(1)+dp(1)/2,blue) } }
            badges.forEachIndexed { i,b -> b.setTextColor(if(i==selected) Color.WHITE else ink);b.background=surface(if(i==selected) blue else Color.WHITE,8) }
            submit?.alpha=if(answer().isEmpty()) 0.4f else 1f
        }
        content.addView(label(q.str("title"),17).apply { setTypeface(null,1);setPadding(0,dp(6),0,dp(6)) })
        options.forEachIndexed { i,o ->
            val parts=o.split("\n",limit=2)
            val card=LinearLayout(this).apply {
                setPadding(dp(12),dp(12),dp(12),dp(12))
                val badge=TextView(this@MainActivity).apply { text=(i+1).toString();textSize=15f;gravity=Gravity.CENTER;typeface=android.graphics.Typeface.MONOSPACE }
                badges+=badge
                addView(badge,LinearLayout.LayoutParams(dp(26),dp(26)).apply { marginEnd=dp(12) })
                addView(column().apply {
                    addView(label(parts[0].trim(),15).apply {setTypeface(null,1);setPadding(0,0,0,0)})
                    if(parts.size>1 && parts[1].isNotBlank()) addView(label(parts[1].trim(),13,muted).apply {setPadding(0,dp(3),0,0)})
                },LinearLayout.LayoutParams(0,-2,1f))
                setOnClickListener { selected=i;own.setText("");paint() }
            }
            cards+=card
            content.addView(card,LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(12) })
        }
        own.addTextChangedListener(object:android.text.TextWatcher {
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int) {}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int) { if(!s.isNullOrEmpty() && selected>=0) selected=-1;paint() }
            override fun afterTextChanged(s:android.text.Editable?) {}
        })
        content.addView(own,LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(12) })
        fun reply(text:String?) {
            questionDialog?.dismiss()
            if(text==null) runOp("answer_question","thread" to thread,"title" to q.str("title"),"dismiss" to "1")
            else runOp("answer_question","thread" to thread,"title" to q.str("title"),"text" to text)
        }
        submit=sheetButton("提交回答",blue,true) { val t=answer(); if(t.isEmpty()) hint("请选择或输入回答") else reply(t) }
        content.addView(submit)
        paint()
        content.addView(LinearLayout(this).apply {
            addView(label("跳过",15,blue).apply {setPadding(0,dp(14),dp(14),dp(4));setOnClickListener {reply("")}},LinearLayout.LayoutParams(0,-2,1f))
            addView(label("忽略这个问题",15,red).apply {gravity=Gravity.END;setPadding(dp(14),dp(14),0,dp(4));setOnClickListener {reply(null)}},LinearLayout.LayoutParams(0,-2,1f))
        })
        questionDialog=bottomSheet(if(count>1) "智能体提问 · 共 $count 个" else "智能体提问",content).also { it.show() }
    }
    private var approvalDialog:android.app.Dialog?=null
    private var approvalKey=""
    private fun approvalIdentity()=listOf(state.str("host"),state.str("thread"),state.optJSONObject("approval")?.str("req")).joinToString("|")
    private fun showApproval(p:JSONObject){
        val thread=state.str("thread")
        val host=state.str("host")
        approvalKey=approvalIdentity()
        val content=column().apply { setPadding(dp(16),dp(4),dp(16),dp(20)) }
        val device=if(agentMode()) state.rows("threads").find {it.str("id")==thread}?.str("agent")?.ifBlank { null } ?: "平台智能体"
            else state.rows("devices").find {it.str("id")==host}?.str("name") ?: "已连接电脑"
        content.addView(LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            addView(ImageView(this@MainActivity).apply { setImageResource(if(agentMode()) R.drawable.ic_bubble else R.drawable.ic_desktop);setColorFilter(muted) },LinearLayout.LayoutParams(dp(18),dp(18)).apply { marginEnd=dp(6) })
            addView(label(device,15,muted).apply {setPadding(0,0,0,0)})
        })
        content.addView(label(p.str("title"),17).apply {
            setTextIsSelectable(true);background=surface(mist,14);setPadding(dp(16),dp(16),dp(16),dp(16))
            layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(16) }
        })
        fun reply(option:String?){
            approvalDialog?.dismiss()
            runOp("answer","thread" to thread,"host" to host,"title" to p.str("title"),"req" to p.str("req"),
                "option" to (option?:""),"decline" to if(option==null)"yes" else "no")
        }
        if(p.optBoolean("waiting")) content.addView(LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            setPadding(0,dp(16),0,0)
            addView(ProgressBar(this@MainActivity,null,android.R.attr.progressBarStyleSmall))
            addView(label("等待电脑确认",15,muted).apply {setPadding(dp(10),0,0,0)})
        }) else {
            for(o in p.rows("options")) content.addView(sheetButton(o.str("name"),if(o.str("kind").startsWith("reject")) red else blue,false) { reply(o.str("id")) })
            content.addView(label("拒绝并取消本次操作",17,red).apply {
                gravity=Gravity.CENTER;setPadding(0,dp(18),0,dp(6));setOnClickListener {reply(null)}
            })
        }
        approvalDialog=bottomSheet(if(agentMode()) "审批智能体操作" else "审批电脑操作",content).also { it.show() }
    }
    private val expandedSteps=mutableSetOf<String>()
    private fun stepCard(item:JSONObject,index:Int):View {
        val key="$index/"+item.str("id")
        val plan=item.str("role")=="Plan"
        val live=state.str("activity").isNotEmpty()
        val status=when(item.str("status")){
            "completed" -> "已完成"
            "failed" -> "失败"
            "cancelled","canceled" -> "已取消"
            "pending" -> if(live)"等待中" else "已结束"
            "in_progress" -> if(live)"执行中" else "已结束"
            else -> "已结束"
        }
        return column().apply {
            background=surface(mist,14)
            layoutParams=LinearLayout.LayoutParams(-1,-2).apply {topMargin=dp(8)}
            val details=label(listOf(item.str("command"),item.str("output")).filter{it.isNotBlank()}.joinToString("\n\n").ifEmpty {"暂无输出"},14).apply {
                if(!plan)typeface=android.graphics.Typeface.MONOSPACE
                setTextIsSelectable(true)
                visibility=if(key in expandedSteps)View.VISIBLE else View.GONE
            }
            row {
                fill(label(item.str("text"),15).apply {maxLines=2;ellipsize=android.text.TextUtils.TruncateAt.END})
                addView(label(status,12,if(status=="失败")Color.RED else muted))
                val arrow=label(if(key in expandedSteps)"⌄" else "›",18,muted)
                addView(arrow)
                setOnClickListener {
                    val open=expandedSteps.add(key)
                    if(!open)expandedSteps.remove(key)
                    arrow.text=if(open)"⌄" else "›"
                    details.visibility=if(open)View.VISIBLE else View.GONE
                }
            }
            addView(details)
        }
    }
    private var pendingClip=""
    private var playingClip=""
    private var clipPlayer:MediaPlayer?=null
    private val transcripts=mutableMapOf<String,String>()
    private fun stopClip(){
        clipPlayer?.release()
        clipPlayer=null;playingClip=""
        conversation?.invalidateViews()
    }
    private fun requestClip(key:String,text:Boolean) {
        if(!text && playingClip==key){stopClip();return}
        if(pendingClip.isNotEmpty()){hint("正在处理语音");return}
        stopClip();pendingClip=key
        handler.postDelayed({if(!isDestroyed && pendingClip==key){pendingClip="";hint("处理超时，请重试");conversation?.invalidateViews()}},90000)
        runOp("voice","thread" to state.str("thread"),"name" to key,"mode" to if(text)"text" else "play")
    }
    private fun receiveVoice(reply:JSONObject,bytes:ByteArray?){
        val name=reply.str("name")
        if(name!=pendingClip)return
        pendingClip=""
        if(reply.str("error").isNotEmpty()){hint(reply.str("error"));return}
        if(reply.optBoolean("transcribe")){transcripts[name]=reply.str("value");return}
        if(bytes==null || !hasWindowFocus())return
        try {
            val p=MediaPlayer()
            clipPlayer=p
            p.setDataSource(object:android.media.MediaDataSource(){
                override fun getSize()=bytes.size.toLong()
                override fun close(){}
                override fun readAt(pos:Long,buffer:ByteArray,offset:Int,size:Int):Int {
                    if(pos<0 || pos>=bytes.size)return -1
                    val count=minOf(size,bytes.size-pos.toInt())
                    bytes.copyInto(buffer,offset,pos.toInt(),pos.toInt()+count)
                    return count
                }
            })
            p.setOnCompletionListener {stopClip()}
            p.setOnErrorListener {_,_,_->stopClip();hint("无法播放语音");true}
            p.setOnPreparedListener { if(clipPlayer===it){playingClip=name;it.start();conversation?.invalidateViews()} }
            p.prepareAsync()
        }catch(e:Exception){stopClip();hint("语音播放失败")}
    }
    private inner class Wave(val key:String):View(this@MainActivity){
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {color=ink;strokeWidth=dp(2).toFloat();strokeCap=android.graphics.Paint.Cap.ROUND}
        override fun onDraw(canvas:Canvas){
            val active=key==playingClip
            val n=if(active)(SystemClock.uptimeMillis()/230%3).toInt()+1 else 3
            canvas.translate(dp(4).toFloat(),height/2f)
            paint.style=android.graphics.Paint.Style.FILL
            canvas.drawCircle(0f,0f,dp(2).toFloat(),paint)
            paint.style=android.graphics.Paint.Style.STROKE
            for(i in 1..n){
                val r=dp(2+i*4).toFloat()
                canvas.drawArc(-r,-r,r,r,-44f,88f,false,paint)
            }
            if(active)postInvalidateDelayed(130)
        }
    }
    private fun addVoice(body:LinearLayout,item:JSONObject){
        val key=item.str("voice")
        val seconds=item.optInt("seconds")
        body.addView(LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            background=surface(mist,13)
            setPadding(dp(15),0,dp(12),0)
            layoutParams=LinearLayout.LayoutParams(dp(94+minOf(26,seconds)*3),dp(46)).apply {gravity=Gravity.END;topMargin=dp(12)}
            addView(Wave(key),LinearLayout.LayoutParams(dp(24),dp(26)))
            addView(label(if(key==pendingClip)"…" else "$seconds″",17).apply {setPadding(dp(7),0,0,0)})
            contentDescription="语音 $seconds 秒，点击播放，长按转文字"
            setOnClickListener {requestClip(key,false)}
            setOnLongClickListener {requestClip(key,true);true}
        })
        transcripts[key]?.let {body.addView(label(it).apply {
            background=surface(mist,12);setTextIsSelectable(true)
            layoutParams=LinearLayout.LayoutParams(-2,-2).apply {gravity=Gravity.END;topMargin=dp(6)}
        })}
    }
    private var lastChat = ""
    private var conversation:ListView?=null
    private var scrolling=false
    /** Bold, italic, `code` and [links](url) inside one line of text, as the iPhone app styles them. */
    private fun inline(text:String):CharSequence {
        val out=android.text.SpannableStringBuilder()
        var i=0
        fun span(from:Int,what:Any)=out.setSpan(what,from,out.length,android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        while(i<text.length) {
            val rest=text.substring(i)
            when {
                rest.startsWith("**") && text.indexOf("**",i+2)>i+2 -> {
                    val end=text.indexOf("**",i+2); val from=out.length
                    out.append(inline(text.substring(i+2,end))); span(from,android.text.style.StyleSpan(android.graphics.Typeface.BOLD)); i=end+2
                }
                rest.startsWith("`") && text.indexOf('`',i+1)>i+1 -> {
                    val end=text.indexOf('`',i+1); val from=out.length
                    out.append(text.substring(i+1,end))
                    span(from,android.text.style.TypefaceSpan("monospace")); span(from,android.text.style.BackgroundColorSpan(Color.rgb(228,231,238))); i=end+1
                }
                (rest.startsWith("*") || rest.startsWith("_")) && text.indexOf(text[i],i+1)>i+1 && !text[i+1].isWhitespace() -> {
                    val end=text.indexOf(text[i],i+1); val from=out.length
                    out.append(inline(text.substring(i+1,end))); span(from,android.text.style.StyleSpan(android.graphics.Typeface.ITALIC)); i=end+1
                }
                rest.startsWith("[") && Regex("""^\[([^\]]+)]\(([^)\s]+)\)""").find(rest)!=null -> {
                    val m=Regex("""^\[([^\]]+)]\(([^)\s]+)\)""").find(rest)!!; val from=out.length
                    out.append(m.groupValues[1]); span(from,android.text.style.URLSpan(m.groupValues[2])); i+=m.value.length
                }
                else -> { out.append(text[i]); i++ }
            }
        }
        android.text.util.Linkify.addLinks(out,android.text.util.Linkify.WEB_URLS)
        return out
    }
    /** An agent reply from the blocks `mobile/core` splits it into (same blocks as the iPhone app). */
    private fun markdown(blocks:org.json.JSONArray):LinearLayout {
        val box=column()
        fun text(t:CharSequence,size:Int=17,color:Int=ink)=TextView(this).apply {
            this.text=t; textSize=size.toFloat(); setTextColor(color); setLineSpacing(dp(4).toFloat(),1f)
            movementMethod=android.text.method.LinkMovementMethod.getInstance(); setLinkTextColor(blue)
        }
        fun add(v:View,top:Int=8)=box.addView(v,LinearLayout.LayoutParams(-1,-2).apply { topMargin=if(box.childCount==0) 0 else dp(top) })
        for(n in 0 until blocks.length()) {
            val b=blocks.getJSONObject(n)
            when(b.str("k")) {
                "h" -> add(text(inline(b.str("t")),when(b.optInt("l",3)){1->22;2->20;3->17;else->15}).apply {setTypeface(null,1)},12)
                "li" -> add(LinearLayout(this).apply {
                    setPadding(dp(b.optInt("d")*16),0,0,0)
                    addView(text(b.str("m"),17,muted).apply { minWidth=dp(20) })
                    addView(text(inline(b.str("t"))),LinearLayout.LayoutParams(0,-2,1f))
                },4)
                "code" -> add(HorizontalScrollView(this).apply {
                    background=surface(Color.WHITE,10)
                    isHorizontalScrollBarEnabled=false
                    addView(text(b.str("t"),13).apply { typeface=android.graphics.Typeface.MONOSPACE;setPadding(dp(10),dp(10),dp(10),dp(10)) })
                })
                "quote" -> add(LinearLayout(this).apply {
                    addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(102,138,138,142)) },LinearLayout.LayoutParams(dp(3),-1))
                    addView(text(inline(b.str("t")),17,muted).apply { setPadding(dp(8),0,0,0) },LinearLayout.LayoutParams(0,-2,1f))
                })
                "table" -> {
                    val rows=b.optJSONArray("rows")?:org.json.JSONArray()
                    add(HorizontalScrollView(this).apply {
                        background=surface(Color.WHITE,10)
                        isHorizontalScrollBarEnabled=false
                        addView(TableLayout(this@MainActivity).apply {
                            setPadding(dp(10),dp(8),dp(10),dp(8))
                            for(r in 0 until rows.length()) {
                                val cells=rows.getJSONArray(r)
                                addView(TableRow(this@MainActivity).apply {
                                    for(c in 0 until cells.length()) addView(text(inline(cells.getString(c)),13).apply {
                                        setPadding(0,dp(3),dp(14),dp(3)); if(r==0) setTypeface(null,1)
                                    })
                                })
                            }
                        })
                    })
                }
                "img" -> add(Picture(b.str("key"),true),6)
                "hr" -> add(View(this).apply { setBackgroundColor(Color.argb(60,102,112,133)) }.also { it.minimumHeight=1 },10)
                else -> add(text(inline(b.str("t"))))
            }
        }
        return box
    }
    private inner class Conversation(val items:org.json.JSONArray):BaseAdapter(){
        override fun getCount()=items.length()
        override fun getItem(position:Int)=items.getJSONObject(position)
        override fun getItemId(position:Int)=position.toLong()
        override fun isEnabled(position:Int)=false
        override fun getView(index:Int,convertView:View?,parent:ViewGroup):View {
            val item=getItem(index)
            val body=(convertView as? LinearLayout)?:column()
            body.removeAllViews()
            if(item.str("voice").isNotEmpty()){
                addVoice(body,item)
                if(item.str("text").isEmpty())return body
            }
                when(item.str("role")){
                    "Tool","Plan" -> return body.apply {minimumHeight=0}  // shown live in the run bar, not in the list
                    "Elapsed" -> {
                        body.addView(LinearLayout(this@MainActivity).apply {
                            gravity=Gravity.CENTER_VERTICAL
                            setPadding(0,dp(7),0,dp(7))
                            addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_clock);setColorFilter(muted) },LinearLayout.LayoutParams(dp(14),dp(14)).apply { marginEnd=dp(5) })
                            addView(label(item.str("text"),12,muted).apply {setPadding(0,0,0,0)})
                        })
                        return body
                    }
                }
                val images = item.optJSONArray("images")
                if(images!=null) {
                    for(i in 0 until images.length()) body.addView(Picture(images.getString(i)))
                    return body
                }
                if(item.optBoolean("note")) {
                    // a plain note of the computer ("handed to a bot")
                    body.addView(label(item.str("text"),12,muted).apply {setPadding(0,dp(7),0,dp(7))})
                    return body
                }
                if(item.str("bot").isNotEmpty()) {
                    body.addView(botBubble(item))
                    return body
                }
                val mine = item.str("role") == "User"
                val blocks = item.optJSONArray("blocks")
                if(!mine && blocks!=null && blocks.length()>0) {
                    body.addView(markdown(blocks).apply {
                        item.optJSONArray("files")?.let { files ->
                            for(k in 0 until files.length()) addView(fileCard(files.getJSONObject(k)),LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(8) })
                        }
                        background = surface(mist,19)
                        setPadding(dp(15),dp(15),dp(15),dp(15))
                        layoutParams = LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(7);bottomMargin=dp(7) }
                        setOnLongClickListener {
                            (getSystemService(CLIPBOARD_SERVICE) as android.content.ClipboardManager).setPrimaryClip(android.content.ClipData.newPlainText("V9",item.str("text")))
                            hint("已复制");true
                        }
                    })
                } else
                body.addView(label(item.str("text"),17,if(mine) Color.WHITE else ink).apply {
                    background = surface(if(mine) Color.rgb(5,87,250) else mist,19)
                    setPadding(dp(15),dp(15),dp(15),dp(15))
                    setLineSpacing(dp(4).toFloat(),1f)
                    layoutParams = LinearLayout.LayoutParams(-2,-2).apply {
                        gravity=if(mine) Gravity.END else Gravity.START
                        topMargin=dp(7)
                        bottomMargin=dp(7)
                        if(mine) marginStart=dp(46)
                    }
                    setOnLongClickListener {
                        (getSystemService(CLIPBOARD_SERVICE) as android.content.ClipboardManager).setPrimaryClip(android.content.ClipData.newPlainText("V9",item.str("text")))
                        hint("已复制");true
                    }
                })
                item.optJSONObject("permission")?.let { p ->
                    if(p.str("answer").isNotEmpty()) body.addView(label("已处理 · "+p.str("answer"),13,muted))
                }
            
            return body
        }
    }
    private fun render() {
        if(approvalKey!=approvalIdentity()) {approvalDialog?.dismiss();approvalDialog=null}
        pendingQuestions().firstOrNull().let { q ->
            if(q==null) { questionDialog?.dismiss();questionDialog=null;questionKey="" }
            else if(questionKey!=state.str("thread")+"|"+q.str("title")) { questionDialog?.dismiss();showQuestion(q,pendingQuestions().size) }
        }
        if(pressing && lastChat==state.str("thread")) { deferredRender=true;return }
        deferredRender=false
        val old=conversation
        val changed=lastChat!=state.str("thread")
        if(scrolling && !changed && old!=null) {deferredRender=true;return}
        val first=old?.firstVisiblePosition?:0
        val offset=old?.getChildAt(0)?.top?:0
        val follow=changed || old==null || !old.canScrollVertically(1)
        conversation=null
        scrolling=false
        if(changed){expandedSteps.clear();thumbnails.evictAll();clearMedia();stopClip();pendingClip="";transcripts.clear()}
        lastChat = state.str("thread")
        lastPushStatus=PushManager.status
        val focused = draft.hasFocus()
        listOf(phone,code,draft).forEach { (it.parent as? ViewGroup)?.removeView(it) }
        sendButton=null;sideAction=null
        root.removeAllViews()
        val body = column()
        val scroll = ScrollView(this).apply {
            addView(body)
            // a tap outside the fields puts the keyboard away
            setOnTouchListener { _,e -> if(e.actionMasked==MotionEvent.ACTION_UP) hideKeyboard(); false }
        }

        if(agentMode() && tab==1) tab=0
        val chat = state.str("thread").isNotEmpty()
        val logged = state.optBoolean("signed")
        root.setBackgroundColor(if(logged && !chat && tab==3) mist else Color.WHITE)
        if (logged) root.addView(header(chat),LinearLayout.LayoutParams(-1,-2))
        if(logged && !chat && tab==3) {
            body.setPadding(dp(4),dp(10),dp(4),dp(10))
        }
        if (logged && state.str("thread").isNotEmpty() && showChoices) choiceBar()
        if (state.str("note").isNotEmpty() && logged) root.addView(label(state.str("note"),14,Color.rgb(177,86,5)))
        if(!chat)root.addView(scroll,LinearLayout.LayoutParams(-1,0,1f))
        if (state.str("pairCode").isNotEmpty()) {
            root.setBackgroundColor(Color.WHITE)
            body.setPadding(dp(24),dp(40),dp(24),dp(24))
            val code=state.str("pairCode")
            if(pairShown!=code) {pairShown=code;pairStart=SystemClock.elapsedRealtime()}
            fun center(t:String,size:Int,color:Int=ink,bold:Boolean=false)=label(t,size,color).apply {
                gravity=Gravity.CENTER;if(bold) setTypeface(null,1)
            }
            body.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER
                setPadding(dp(22),0,dp(22),0)
                background=GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,intArrayOf(Color.rgb(51,150,255),blue)).apply { cornerRadius=dp(22).toFloat() }
                elevation=dp(6).toFloat()
                for((i,res) in listOf(R.drawable.ic_phone,R.drawable.ic_ellipsis,R.drawable.ic_desktop).withIndex()) addView(ImageView(this@MainActivity).apply {
                    setImageResource(res);setColorFilter(if(i==1) Color.argb(180,255,255,255) else Color.WHITE)
                },LinearLayout.LayoutParams(dp(if(i==1) 22 else 30),dp(if(i==1) 22 else 30)).apply { if(i!=2) marginEnd=dp(12) })
            },LinearLayout.LayoutParams(-2,dp(76)).apply { gravity=Gravity.CENTER_HORIZONTAL })
            body.addView(center("请在电脑上确认登录",22,ink,true).apply {setPadding(0,dp(22),0,0)})
            body.addView(center("核对下面的数字与电脑上显示的是否一致，一致再在电脑上点「允许」",15,muted).apply {setPadding(dp(14),dp(8),dp(14),dp(30))})
            body.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER
                for(part in listOf(code.take(3),code.drop(3))) addView(TextView(this@MainActivity).apply {
                    text=part;textSize=42f;typeface=android.graphics.Typeface.MONOSPACE;setTypeface(typeface,1)
                    setTextColor(ink);gravity=Gravity.CENTER;setPadding(dp(18),dp(12),dp(18),dp(12))
                    background=surface(mist,16)
                },LinearLayout.LayoutParams(-2,-2).apply { marginStart=dp(6);marginEnd=dp(6) })
            })
            val bar=ProgressBar(this,null,android.R.attr.progressBarStyleHorizontal).apply { max=90 }
            val timeText=center("",13,muted)
            fun refresh() {
                val left=(90-(SystemClock.elapsedRealtime()-pairStart)/1000).toInt().coerceAtLeast(0)
                bar.progress=left
                timeText.text=if(left>0) "$left 秒后失效" else "已失效，请重新扫码"
                timeText.setTextColor(if(left<20) orange else muted)
                if(left>0 && state.str("pairCode")==code) handler.postDelayed({ if(!isDestroyed) refresh() },1000)
            }
            refresh()
            body.addView(bar,LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(24);marginStart=dp(50);marginEnd=dp(50) })
            body.addView(timeText)
            body.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER
                setPadding(dp(14),dp(22),dp(14),dp(30))
                addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_shield_alert);setColorFilter(orange) },LinearLayout.LayoutParams(dp(18),dp(18)).apply { marginEnd=dp(6) })
                addView(label("数字不一致，请马上取消：这不是你要连接的电脑",13,orange).apply {gravity=Gravity.CENTER;setPadding(0,0,0,0)},LinearLayout.LayoutParams(0,-2,1f))
            })
            body.addView(button("取消配对"){runOp("cancel_scan")}.apply {
                setTextColor(red);textSize=17f;setPadding(0,0,0,0)
                background=surface(mist,12)
                layoutParams=LinearLayout.LayoutParams(-1,dp(46))
            })
            return
        }
        if (!logged && resuming) {
            root.setBackgroundColor(Color.WHITE)
            body.setPadding(0,dp(160),0,0)
            body.addView(codeMark(),LinearLayout.LayoutParams(dp(76),dp(76)).apply { gravity=Gravity.CENTER_HORIZONTAL })
            body.addView(label("正在恢复登录…",15,muted).apply {gravity=Gravity.CENTER;setPadding(0,dp(20),0,0)})
            return
        }
        if (!logged) {
            // a faint blue wash at the top that fades out by the middle of the page, as on iOS
            root.background=GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,intArrayOf(Color.rgb(235,244,255),Color.WHITE,Color.WHITE)).apply { setGradientCenter(0f,0.5f) }
            body.setPadding(dp(16),dp(24),dp(16),dp(32))
            // the message of the last try, as a small banner over the page rather than a band above it
            if(state.str("note").isNotEmpty()) body.addView(label(state.str("note"),13,Color.rgb(177,86,5)).apply {
                gravity=Gravity.CENTER;setTypeface(null,1)
                background=surface(Color.rgb(255,243,224),12)
                layoutParams=LinearLayout.LayoutParams(-1,-2).apply { bottomMargin=dp(16) }
            })
            body.addView(View(this),LinearLayout.LayoutParams(-1,dp(if(state.str("note").isNotEmpty()) 8 else 28)))
            fun center(v:View)=v.apply { (this as? TextView)?.gravity=Gravity.CENTER }
            body.addView(codeMark(),LinearLayout.LayoutParams(dp(76),dp(76)).apply { gravity=Gravity.CENTER_HORIZONTAL })
            body.addView(center(label("V9 Code",32).apply {setTypeface(null,1);setPadding(0,dp(18),0,0)}))
            body.addView(center(label("在手机上控制电脑里的智能体",15,muted).apply {setPadding(0,dp(6),0,dp(34))}))
            // the two fields in one rounded card
            for(f in listOf(phone,code)) (f.parent as? ViewGroup)?.removeView(f)
            phone.hint="手机号";phone.background=null;phone.setPadding(dp(8),dp(16),dp(8),dp(16));phone.minimumHeight=dp(54);phone.textSize=17f
            phone.filters=arrayOf(android.text.InputFilter.LengthFilter(11))
            code.hint="短信验证码";code.background=null;code.setPadding(dp(16),dp(16),dp(8),dp(16));code.minimumHeight=dp(54);code.textSize=17f
            code.filters=arrayOf(android.text.InputFilter.LengthFilter(6))
            smsButton=label(smsText(),15,blue).apply {
                setTypeface(null,1);setPadding(dp(12),dp(8),dp(16),dp(8))
                setOnClickListener {
                    if(phone.text.length!=11) hint("请输入 11 位手机号")
                    else if(smsUntil>SystemClock.elapsedRealtime()) {}
                    else {
                        runOp("sms","phone" to phone.text.toString())
                    }
                }
            }
            body.addView(column().apply {
                background=surface(mist,16)
                addView(LinearLayout(this@MainActivity).apply {
                    gravity=Gravity.CENTER_VERTICAL
                    addView(label("+86",16,muted).apply {setTypeface(null,1);setPadding(dp(16),0,dp(8),0)})
                    addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(60,102,112,133)) },LinearLayout.LayoutParams(1,dp(22)))
                    addView(phone,LinearLayout.LayoutParams(0,-2,1f))
                })
                addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(40,102,112,133)) },LinearLayout.LayoutParams(-1,1).apply { marginStart=dp(16) })
                addView(LinearLayout(this@MainActivity).apply {
                    gravity=Gravity.CENTER_VERTICAL
                    addView(code,LinearLayout.LayoutParams(0,-2,1f))
                    addView(smsButton)
                })
            })
            body.addView(button("登录",true){
                if(phone.text.length!=11 || code.text.length!=6) hint("请输入 11 位手机号和 6 位验证码")
                else runOp("login","phone" to phone.text.toString(),"code" to code.text.toString())
            }.apply {
                textSize=17f;setTypeface(null,1);setPadding(0,0,0,0)
                background=surface(blue,12)
                layoutParams=LinearLayout.LayoutParams(-1,dp(46)).apply { topMargin=dp(16) }
                loginButton=this
                refreshLogin()
            })
            body.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER_VERTICAL
                addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(60,102,112,133)) },LinearLayout.LayoutParams(0,1,1f))
                addView(label("或",13,muted))
                addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(60,102,112,133)) },LinearLayout.LayoutParams(0,1,1f))
            },LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(16);bottomMargin=dp(6) })
            body.addView(button("扫码登录"){
                startActivityForResult(Intent(this,ScanActivity::class.java),204)
            }.apply {
                textSize=17f;setTypeface(null,1);setPadding(0,0,0,0)
                background=surface(mist,12)
                layoutParams=LinearLayout.LayoutParams(-1,dp(46))
            })
            body.addView(center(label("在电脑上点击用户头像上方的手机图标，会显示登录二维码",12,muted).apply {setPadding(dp(8),dp(12),dp(8),0)}))
            return
        }
        if (chat) {
            val list=ListView(this).apply {
                divider=null
                isStackFromBottom=false
                adapter=Conversation(state.optJSONArray("items")?:org.json.JSONArray())
                setOnTouchListener { _,e -> if(e.actionMasked==MotionEvent.ACTION_UP) hideKeyboard(); false }
                setOnScrollListener(object:AbsListView.OnScrollListener {
                    override fun onScroll(v:AbsListView?,first:Int,count:Int,total:Int){toBottom?.visibility=if(v!=null && v.canScrollVertically(1))View.VISIBLE else View.GONE}
                    override fun onScrollStateChanged(v:AbsListView?,status:Int){
                        scrolling=status!=AbsListView.OnScrollListener.SCROLL_STATE_IDLE
                        if(!scrolling && deferredRender)handler.post {if(!isDestroyed && deferredRender)render()}
                    }
                })
            }
            conversation=list
            val jump=ImageButton(this).apply {
                setImageResource(R.drawable.ic_arrow_down)
                setColorFilter(ink)
                setPadding(dp(10),dp(10),dp(10),dp(10))
                scaleType=ImageView.ScaleType.CENTER_INSIDE
                contentDescription="回到最新消息"
                background=GradientDrawable().apply { shape=GradientDrawable.OVAL;setColor(Color.argb(240,247,247,249));setStroke(dp(1),Color.argb(26,0,0,0)) }
                elevation=dp(4).toFloat()
                visibility=View.GONE
                setOnClickListener {list.smoothScrollToPosition(list.count-1);list.postDelayed({list.setSelection(list.count-1)},350)}
            }
            toBottom=jump
            list.post {jump.visibility=if(list.canScrollVertically(1))View.VISIBLE else View.GONE}
            val bots=state.rows("participants")
            val loading=state.optBoolean("loading") && (state.optJSONArray("items")?.length()?:0)==0
            if(bots.isNotEmpty()) {
                // room for the bots before the first message; they float over the top
                list.clipToPadding=false
                list.setPadding(0,dp(92),0,0)
            }
            val frame=FrameLayout(this).apply {
                addView(list,FrameLayout.LayoutParams(-1,-1))
                if(bots.isNotEmpty()) addView(botStrip(bots),FrameLayout.LayoutParams(-1,-2,Gravity.TOP))
                // the conversation was asked for and has not come yet
                if(loading) addView(label("正在加载对话…",15,muted),FrameLayout.LayoutParams(-2,-2,Gravity.CENTER))
                addView(jump,FrameLayout.LayoutParams(dp(40),dp(40),Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL).apply {bottomMargin=dp(10)})
            }
            root.addView(frame,1+(if(showChoices)1 else 0)+(if(state.str("note").isNotEmpty())1 else 0),LinearLayout.LayoutParams(-1,0,1f))
            if(list.count>0){
                if(follow)list.setSelectionFromTop(list.count-1,0)
                else list.setSelectionFromTop(first.coerceAtMost(list.count-1),offset)
            }
            val approval=state.optJSONObject("approval")
            if(approval!=null){
                val waiting=approval.optBoolean("waiting")
                root.addView(banner(R.drawable.ic_shield_half,orange,
                    if(waiting)"正在等待电脑确认" else if(agentMode())"智能体请求执行操作" else "电脑操作待审批",approval.str("title"),
                    if(waiting) ProgressBar(this,null,android.R.attr.progressBarStyleSmall) else label("查看",15,blue).apply {setPadding(dp(8),0,0,0)},
                    Color.argb(26,255,149,0)) { if(!waiting) showApproval(approval) })
            }
            pendingQuestions().firstOrNull()?.let { q ->
                val n=pendingQuestions().size
                root.addView(banner(R.drawable.ic_question_circle,blue,
                    if(n>1)"智能体有 $n 个问题待回答" else "智能体在等你回答",q.str("title"),
                    label("回答",15,blue).apply {setPadding(dp(8),0,0,0)},Color.argb(20,0,122,255)) {
                    questionDialog?.dismiss();showQuestion(q,pendingQuestions().size)
                })
            }
            if(preparing || attachment!=null || sending) root.row {
                background=surface(mist,15)
                setPadding(dp(10),dp(10),dp(10),dp(10))
                if(photoPreview!=null) addView(ImageView(this@MainActivity).apply {
                    setImageBitmap(photoPreview)
                    scaleType=ImageView.ScaleType.FIT_CENTER
                    adjustViewBounds=true
                    maxWidth=dp(120);maxHeight=dp(84)
                    clipToOutline=true
                    outlineProvider=object:android.view.ViewOutlineProvider(){ override fun getOutline(v:View,o:android.graphics.Outline){o.setRoundRect(0,0,v.width,v.height,dp(10).toFloat())} }
                })
                if(sending || preparing) fill(label(if(sending)"正在发送" else "正在准备",15,ink).apply {setPadding(dp(10),0,0,0)})
                else if(audioFile!=null) fill(label("试听",15,blue).apply {setPadding(0,dp(6),0,dp(6));setOnClickListener {playVoice()}})
                else fill(View(this@MainActivity))
                if(!sending) addView(glyph(R.drawable.ic_close,"取消附件",muted){clearMedia();render()}.apply { setPadding(dp(10),dp(10),dp(10),dp(10)) })
                layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(4) }
            }
            composer()
            if (focused) draft.requestFocus()
            if(changed) for(delay in longArrayOf(120,400)) list.postDelayed({
                // rows of different heights settle after the first layout: stay on the newest message
                if(list===conversation && !scrolling && list.count>0) list.setSelection(list.count-1)
            },delay)
            if(follow) list.post {
                if(list===conversation && !scrolling && list.lastVisiblePosition==list.count-1) {
                    val bottom=list.getChildAt(list.childCount-1)?.bottom?:0
                    if(bottom>list.height) list.scrollListBy(bottom-list.height)
                }
            }
            return
        }
        when(tab) {
            0,1 -> {
                if (tab == 1 && project.isEmpty()) {
                    val projects = state.rows("projects")
                    if(projects.isEmpty()) body.addView(emptyState(R.drawable.ic_folder_plus,"暂无项目","在电脑上添加项目后，会显示在这里"))
                    val all=state.rows("threads")
                    val palette=intArrayOf(blue,Color.rgb(88,86,214),Color.rgb(48,176,199),orange,Color.rgb(175,82,222),Color.rgb(255,45,85))
                    val sorted=projects.sortedBy { if(it.optBoolean("pinned")) 0 else 1 }
                    for((n,p) in sorted.withIndex()) {
                        val mine=all.filter { it.str("project_id")==p.str("id") }
                        val busy=mine.count { it.optBoolean("busy") }
                        // the same colour for the same name as on iOS
                        val tint=palette[p.str("name").codePoints().toArray().fold(0) { h,c -> (h*31+c)%9973 }%6]
                        body.addView(LinearLayout(this).apply {
                            gravity=Gravity.CENTER_VERTICAL
                            setPadding(dp(4),dp(9),dp(4),dp(9))
                            minimumHeight=dp(60)
                            addView(tile(R.drawable.ic_folder,tint,42,12),LinearLayout.LayoutParams(dp(42),dp(42)).apply { marginEnd=dp(14) })
                            addView(column().apply {
                                addView(LinearLayout(this@MainActivity).apply {
                                    gravity=Gravity.CENTER_VERTICAL
                                    addView(label(p.str("name"),17).apply {setTypeface(null,1);setPadding(0,0,0,0);maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END})
                                    if(p.optBoolean("pinned")) addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_pin);setColorFilter(orange) },LinearLayout.LayoutParams(dp(12),dp(12)).apply { marginStart=dp(6) })
                                })
                                addView(label(if(mine.isEmpty()) "还没有会话" else "${mine.size} 个会话"+(if(busy>0) " · $busy 个进行中" else ""),12,if(busy>0) blue else muted).apply {setPadding(0,dp(4),0,0)})
                            },LinearLayout.LayoutParams(0,-2,1f))
                            addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_chevron_right);setColorFilter(tertiary) },LinearLayout.LayoutParams(dp(14),dp(14)).apply { marginEnd=dp(2) })
                            setOnClickListener {project=p.str("id");render()}
                        })
                        if(n<sorted.size-1) body.addView(hairline(20))
                    }
                } else {
                    if(tab == 1) body.addView(LinearLayout(this).apply {
                        gravity=Gravity.CENTER_VERTICAL
                        setPadding(dp(4),dp(10),dp(4),dp(10))
                        addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_chevron_left);setColorFilter(blue) },LinearLayout.LayoutParams(dp(14),dp(14)).apply { marginEnd=dp(6) })
                        addView(label("全部项目",15,blue).apply {setPadding(0,0,0,0)})
                        setOnClickListener {project="";render()}
                    })
                    val threads = state.rows("threads").filter { tab==0 || it.str("project_id")==project }
                    if(threads.isEmpty()) {
                        if(agentMode()) {
                            val any=state.rows("platformAgents").isNotEmpty()
                            body.addView(emptyState(R.drawable.ic_chats,if(any) "还没有对话" else "管理员还没有给你分配平台智能体",null,if(any) "新建对话" to {runOp("new_thread")} else null))
                        } else if(state.optBoolean("connected")) body.addView(emptyState(R.drawable.ic_chats,"暂无会话"))
                        else body.addView(emptyState(R.drawable.ic_chats,state.str("status"),null,"查看电脑" to {navigate(3)}))
                    }
                    fun waiting(t:JSONObject)=t.optInt("pending_approvals")>0 || (t.optJSONArray("questions")?.length()?:0)>0
                    val needs=threads.filter { waiting(it) }
                    val running=threads.filter { it.optBoolean("busy") && !waiting(it) }
                    val rest=threads.filter { !waiting(it) && !it.optBoolean("busy") }
                    for((g,pair) in listOf("需要你处理" to needs,"进行中" to running,(if(needs.isEmpty()&&running.isEmpty()) "" else "最近会话") to rest).withIndex()) {
                        val (heading,group)=pair
                        if(group.isEmpty()) continue
                        if(heading.isNotEmpty()) body.addView(label(heading,13,muted).apply {setTypeface(null,1);setPadding(dp(4),dp(if(g==0) 8 else 16),dp(4),dp(6))})
                        for((n,t) in group.withIndex()) {
                            body.addView(sessionRow(t,tab==0))
                            if(n<group.size-1) body.addView(hairline(58))
                        }
                    }
                }
            }
            4 -> {
                // The computer's bots: tap one to talk with it. What is said goes to the computer over the same encrypted
                // channel as everything else (straight to it when the two can reach each other, else through the platform
                // as ciphertext only), and the computer's bot answers.
                val bots = state.rows("bots")
                val connected = state.optBoolean("connected") && !agentMode()
                if(bots.isEmpty()) {
                    if(connected) body.addView(emptyState(R.drawable.ic_bot,"电脑上还没有机器人","在电脑的客户端里添加机器人后，会显示在这里"))
                    else body.addView(emptyState(R.drawable.ic_bot,if(agentMode()) "正在切换到电脑" else state.str("status"),null,if(agentMode()) null else "查看电脑" to {navigate(3)}))
                }
                for((n,b) in bots.withIndex()) {
                    val working=b.optBoolean("working")
                    body.addView(LinearLayout(this).apply {
                        gravity=Gravity.CENTER_VERTICAL
                        setPadding(dp(4),dp(10),dp(4),dp(10))
                        minimumHeight=dp(66)
                        addView(BotFace(b.optInt("avatar",-1),b.str("name"),dp(46),true),LinearLayout.LayoutParams(dp(46),dp(46)).apply { marginEnd=dp(14) })
                        addView(column().apply {
                            addView(label(b.str("name"),17).apply {setTypeface(null,1);setPadding(0,0,0,0);maxLines=1})
                            addView(label(if(working) "工作中…" else if(b.str("thread").isNotEmpty()) "空闲" else "还没有对话",12,if(working) blue else muted).apply {setPadding(0,dp(4),0,0)})
                        },LinearLayout.LayoutParams(0,-2,1f))
                        addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_chevron_right);setColorFilter(tertiary) },LinearLayout.LayoutParams(dp(14),dp(14)).apply { marginEnd=dp(2) })
                        setOnClickListener { runOp("open_bot","id" to b.str("id")) }
                    })
                    if(n<bots.size-1) body.addView(hairline(20))
                }
                if(bots.isNotEmpty()) body.addView(sectionFooter("对话内容端到端加密，只在这台手机和电脑之间传送。能直连时不经过平台，不能直连时平台只转发密文。"))
            }
            2 -> {
                val messages = state.optJSONArray("messages")
                val count = messages?.length() ?: 0
                if(count == 0) body.addView(label("暂无新消息",17).apply {setPadding(dp(4),dp(12),dp(4),dp(12))})
                for(i in 0 until count) {
                    body.addView(LinearLayout(this).apply {
                        gravity=Gravity.CENTER_VERTICAL
                        setPadding(dp(4),dp(12),dp(4),dp(12))
                        addView(ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_bell);setColorFilter(ink) },LinearLayout.LayoutParams(dp(22),dp(22)).apply { marginEnd=dp(10) })
                        addView(label(messages!!.getString(i),17).apply {setPadding(0,0,0,0)},LinearLayout.LayoutParams(0,-2,1f))
                    })
                    if(i<count-1) body.addView(hairline(20))
                }
            }
            3 -> {
                fun heading(t:String)=body.addView(sectionHeader(t))
                fun footer(t:String)=body.addView(sectionFooter(t))
                /** One white rounded group; the rows get a hairline between them. */
                fun card(block:LinearLayout.()->Unit) {
                    val rows=column().apply(block)
                    val views=(0 until rows.childCount).map { rows.getChildAt(it) }
                    rows.removeAllViews()
                    views.forEachIndexed { i,v -> if(i>0) rows.addView(hairline(16)); rows.addView(v) }
                    rows.background=surface(Color.WHITE,10)
                    body.addView(rows)
                }
                fun row(res:Int,tint:Int,title:String,sub:String,trailing:View?,click:(()->Unit)?,lead:View?=null):View=LinearLayout(this).apply {
                    gravity=Gravity.CENTER_VERTICAL
                    setPadding(dp(16),dp(11),dp(16),dp(11))
                    minimumHeight=dp(52)
                    addView(lead ?: tile(res,tint),LinearLayout.LayoutParams(dp(if(lead!=null) 36 else 30),dp(if(lead!=null) 32 else 30)).apply { marginEnd=dp(12) })
                    addView(column().apply {
                        addView(label(title,17).apply {setPadding(0,0,0,0)})
                        if(sub.isNotEmpty()) addView(label(sub,12,muted).apply {setPadding(0,dp(2),0,0);maxLines=if(sub.length>30) 3 else 2})
                    },LinearLayout.LayoutParams(0,-2,1f))
                    if(trailing!=null) addView(trailing)
                    if(click!=null) setOnClickListener {click()}
                }
                // the account
                card {
                    addView(LinearLayout(this@MainActivity).apply {
                        gravity=Gravity.CENTER_VERTICAL
                        setPadding(dp(16),dp(8),dp(16),dp(8))
                        addView(Avatar(dp(58)),LinearLayout.LayoutParams(dp(58),dp(58)).apply { marginEnd=dp(14) })
                        addView(label(state.str("user"),20).apply {setTypeface(null,1);setPadding(0,0,0,0);maxLines=1})
                    })
                }
                // the working mode: a segmented control
                heading("工作模式")
                card {
                    val now=if(agentMode()) "agent" else "computer"
                    addView(LinearLayout(this@MainActivity).apply {
                        setPadding(dp(2),dp(2),dp(2),dp(2))
                        background=surface(Color.argb(31,118,118,128),9)
                        for((value,title) in listOf("computer" to "控制电脑","agent" to "平台智能体")) addView(label(title,14,ink).apply {
                            gravity=Gravity.CENTER;setPadding(0,dp(6),0,dp(6))
                            if(now==value) { setTypeface(null,1);background=surface(Color.WHITE,7).apply { } ;elevation=dp(1).toFloat() }
                            setOnClickListener { if(now!=value){project="";runOp("mode","value" to value)} }
                        },LinearLayout.LayoutParams(0,-2,1f))
                    }.also { it.layoutParams=LinearLayout.LayoutParams(-1,-2).apply { setMargins(dp(16),dp(8),dp(16),dp(8)) } })
                }
                footer(if(agentMode()) "直接和平台提供的智能体对话，不需要电脑在线。" else "连接你的电脑，在手机上操作电脑里的智能体。")
                if(agentMode()) {
                    heading("平台智能体")
                    val agents=state.rows("platformAgents")
                    card {
                        if(agents.isEmpty()) addView(label("管理员还没有给你分配平台智能体。",13,muted).apply {setPadding(dp(16),dp(12),dp(16),dp(12))})
                        for(a in agents) addView(row(0,blue,a.str("name"),"新建对话",
                            ImageView(this@MainActivity).apply { setImageResource(R.drawable.composer_plus);setColorFilter(blue) }.also { it.layoutParams=LinearLayout.LayoutParams(dp(24),dp(24)) },
                            {tab=0;runOp("new_thread","agent" to a.str("id"))},
                            markView(listOf(a.str("name"),a.str("agent")),22)))
                    }
                    footer("对话数据经平台转发给智能体，不显示服务器地址。暂不支持图片和语音，请输入文字。")
                } else {
                // the connection and the computers
                heading("我的电脑")
                val mode=state.str("status")
                val direct=mode.endsWith("直连")
                val linked=direct || mode=="平台中继"
                val tint=if(direct) green else orange
                card {
                    addView(row(if(direct) R.drawable.ic_bolt else R.drawable.ic_signal,if(linked) tint else Color.GRAY,"连接状态",
                        if(linked) (if(direct) "数据在手机和电脑之间直接传输" else "数据经平台加密转发") else mode.ifBlank { "未连接" },
                        if(linked) label(mode,12,tint).apply {setTypeface(null,1);background=surface(Color.argb(31,Color.red(tint),Color.green(tint),Color.blue(tint)),12);setPadding(dp(9),dp(4),dp(9),dp(4))} else null,null))
                    val devices=state.rows("devices")
                    if(devices.isEmpty()) addView(label("没有可连接的电脑。请在电脑上登录同一账号并开启远程控制。",13,muted).apply {setPadding(dp(16),dp(12),dp(16),dp(12))})
                    for(d in devices) {
                        val online=d.optBoolean("online") && d.optBoolean("allow_remote")
                        val current=state.str("host")==d.str("id")
                        addView(row(0,blue,d.str("name"),
                            if(online) (if(current) "已连接" else "在线") else if(d.optBoolean("online")) "未开启远程控制" else "离线",
                            if(current) ImageView(this@MainActivity).apply { setImageResource(R.drawable.ic_check_circle);setColorFilter(green) }.also { it.layoutParams=LinearLayout.LayoutParams(dp(22),dp(22)) }
                            else if(online) label("连接",15,blue).apply {setPadding(0,0,0,0)} else null,
                            if(online) {{ project="";runOp("connect","id" to d.str("id")) }} else null,
                            DeviceMark(d.str("device_icon"),d.str("platform"),dp(32)).apply { alpha=if(online) 1f else 0.45f }))
                    }
                }
                footer("可连接已登录同一账号、在线且允许远程控制的电脑。")
                }
                // notifications
                heading("通知")
                card {
                    val on=state.str("push").isNotEmpty()
                    val toggle=android.widget.Switch(this@MainActivity).apply {
                        isChecked=on
                        // the app tint (blue), not the system green
                        trackTintList=android.content.res.ColorStateList(arrayOf(intArrayOf(android.R.attr.state_checked),intArrayOf()),intArrayOf(blue,Color.rgb(209,209,214)))
                        thumbTintList=android.content.res.ColorStateList.valueOf(Color.WHITE)
                        setOnCheckedChangeListener { v,checked ->
                            if(!v.isPressed) return@setOnCheckedChangeListener
                            if(checked) enablePush() else {
                                optedIn=false
                                PushManager.disable()
                                getSystemService(NotificationManager::class.java).cancelAll()
                                runOp("push","provider" to state.str("pushChannel"),"token" to "")
                            }
                        }
                    }
                    addView(row(R.drawable.ic_bell,red,"后台通知",
                        PushManager.status.ifBlank { if(on) "已开启 · 团队 @、待办、审批会推送到此设备" else "未开启" },toggle,null))
                }
                // about
                heading("关于")
                card {
                    addView(LinearLayout(this@MainActivity).apply {
                        gravity=Gravity.CENTER_VERTICAL
                        setPadding(dp(16),dp(12),dp(16),dp(12))
                        minimumHeight=dp(48)
                        addView(label("版本",17).apply {setPadding(0,0,0,0)},LinearLayout.LayoutParams(0,-2,1f))
                        addView(label(runCatching { packageManager.getPackageInfo(packageName,0).let { "${it.versionName} (${it.longVersionCode})" } }.getOrDefault("1.0"),17,muted).apply {setPadding(0,0,0,0)})
                    })
                }
                body.addView(Space(this),LinearLayout.LayoutParams(-1,dp(22)))
                body.addView(column().apply {
                    background=surface(Color.WHITE,10)
                    addView(label("退出登录",17,red).apply {gravity=Gravity.CENTER;setPadding(0,dp(13),0,dp(13));setOnClickListener {runOp("logout")}})
                })
                body.addView(Space(this),LinearLayout.LayoutParams(-1,dp(24)))
            }
        }

    }
}
