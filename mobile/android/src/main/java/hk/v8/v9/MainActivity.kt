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
import com.google.zxing.integration.android.IntentIntegrator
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
    private val blue = Color.rgb(12, 92, 244)
    private val ink = Color.rgb(31, 38, 53)
    private val muted = Color.rgb(102, 112, 133)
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
            if (op in listOf("push","logout","cancel_scan","watch","back","refresh","answer","cancel","voice","choose","switch_agent","new_thread","dictate","answer_question")) {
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
                    if (op == "logout") optedIn = false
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
        setContentView(root)
        render()
        // the phone keeps its key between launches, so the computer sees the same device and does not ask again
        runOp("identity","saved" to getSharedPreferences("device",MODE_PRIVATE).getString("key","").orEmpty(),
            // the Android id stays the same across reinstalls (it changes with a factory reset)
            "seed" to (android.provider.Settings.Secure.getString(contentResolver,android.provider.Settings.Secure.ANDROID_ID).orEmpty()),
            // the app's private folder (the manifest turns backup off): the conversations with platform agents are kept there
            "dir" to filesDir.absolutePath)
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
        val scan = IntentIntegrator.parseActivityResult(requestCode,resultCode,data)
        if (scan != null) scan.contents?.let { runOp("scan","ticket" to it) }
        else super.onActivityResult(requestCode,resultCode,data)
    }
    private fun surface(color:Int, radius:Int, border:Boolean=false) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = dp(radius).toFloat()
        if(border) setStroke(dp(1),Color.rgb(231,232,236))
    }
    private val mist = Color.rgb(246,247,249)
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
    private fun showDrawer() {
        if(menu?.isShowing == true) return
        hideKeyboard()  // an open keyboard would shrink the menu and leave a blank block over the list
        val pane = column().apply {
            setBackgroundColor(Color.WHITE)
            setPadding(dp(12),root.paddingTop,dp(12),root.paddingBottom)
        }
        val popup = PopupWindow(pane,minOf(dp(360),root.width*4/5),-1,true)
        menu = popup
        popup.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Color.WHITE))
        popup.isOutsideTouchable = true
        popup.elevation = dp(12).toFloat()
        popup.setOnDismissListener { menu=null }
        pane.row {
            fill(label("V9 Code",23).apply { setTypeface(null,1) })
            if(state.rows("agents").isNotEmpty()) addView(action("＋","新建会话"){}.apply {
                setOnClickListener { v ->
                    if(agentMode()) {
                        val agents=state.rows("agents")
                        pickMenu(v,agents.map { Triple("新建对话 · "+it.str("name"),null as List<String>?,false) }) { i -> runOp("new_thread","agent" to agents[i].str("id")) }
                        return@setOnClickListener
                    }
                    val projects=state.rows("projects")
                    val entries=listOf(Triple("新建会话",null as List<String>?,false))+projects.map { Triple("新建会话 · "+it.str("name"),null as List<String>?,false) }
                    pickMenu(v,entries) { i ->
                        if(i==0) runOp("new_thread") else runOp("new_thread","project_id" to projects[i-1].str("id"))
                    }
                }
            })
            addView(action("×","关闭菜单"){popup.dismiss()})
        }
        val search = input("搜索会话或项目",InputType.TYPE_CLASS_TEXT).apply { background=surface(mist,16) }
        pane.addView(search)
        val list = column()
        pane.addView(ScrollView(this).apply {addView(list)},LinearLayout.LayoutParams(-1,0,1f))
        fun results(q:String) {
            list.removeAllViews()
            if(q.isBlank()) for(i in listOf(0,4,1,2)) {
                if(agentMode() && i==1) continue
                list.addView(label(listOf("◯    会话","▤    项目","♢    消息","","◈    机器人")[i],17).apply {
                    if(tab==i && state.str("thread").isEmpty()) background=surface(mist,14)
                    setOnClickListener {navigate(i)}
                })
            }
            list.addView(label(if(q.isBlank()) "最近会话" else "搜索结果",13,muted))
            val threads = state.rows("threads").filter { (it.str("title")+" "+it.str("project")).contains(q,true) }
            if(threads.isEmpty()) list.addView(label("暂无会话",15,muted))
            for(t in threads) list.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER_VERTICAL
                setPadding(dp(12),0,0,0)
                if(t.str("botName").isNotEmpty()) addView(BotFace(t.optInt("botAvatar",-1),t.str("botName"),dp(28),true),LinearLayout.LayoutParams(dp(28),dp(28)).apply { marginEnd=dp(8) })
                else addView(markView(listOf(t.str("agent"),t.str("agent_kind")),20))
                addView(label(approvalPrefix(t)+t.str("title").ifBlank {"新会话"}).apply {
                    maxLines=1
                    ellipsize=android.text.TextUtils.TruncateAt.END
                    setPadding(0,dp(13),dp(14),dp(13))
                },LinearLayout.LayoutParams(0,-2,1f))
                if(state.str("thread")==t.str("id")) background=surface(mist,12)
                setOnClickListener {openThread(t.str("id"))}
                setOnLongClickListener { confirmDelete(t);true }
            })
        }
        search.addTextChangedListener(object:android.text.TextWatcher {
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int) {}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int) {results(s.toString())}
            override fun afterTextChanged(s:android.text.Editable?) {}
        })
        results("")
        pane.row {
            addView(Avatar(dp(36)).apply { layoutParams=LinearLayout.LayoutParams(dp(36),dp(36)).apply { marginStart=dp(8) };setOnClickListener {navigate(3)} })
            fill(label(state.str("user"),17).apply {maxLines=1;setOnClickListener {navigate(3)}})
            addView(action("⚙","设置"){navigate(3)})
        }
        popup.softInputMode=WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
        popup.showAtLocation(root,Gravity.START or Gravity.TOP,0,0)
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
        private val pad=if(rim) dp(3) else 0
        private val room=dp(if(rim) 7 else 0)
        override fun onMeasure(w:Int,h:Int)=setMeasuredDimension(px+2*room,px+2*room)
        override fun onDraw(canvas:Canvas) {
            val c=(px+2*room)/2f
            val face=android.graphics.RectF(room.toFloat(),room.toFloat(),(room+px).toFloat(),(room+px).toFloat())
            if(rim) {
                paint.style=android.graphics.Paint.Style.FILL
                paint.color=Color.WHITE
                paint.setShadowLayer(dp(4).toFloat(),0f,dp(2).toFloat(),Color.argb(60,0,0,0))
                setLayerType(LAYER_TYPE_SOFTWARE,null)
                canvas.drawCircle(c,c,px/2f,paint)
                paint.clearShadowLayer()
                paint.style=android.graphics.Paint.Style.STROKE
                paint.strokeWidth=dp(1).toFloat()
                paint.color=Color.argb(26,0,0,0)
                canvas.drawCircle(c,c,px/2f,paint)
                face.inset(pad.toFloat(),pad.toFloat())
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
                paint.strokeWidth=dp(3).toFloat()
                paint.strokeCap=android.graphics.Paint.Cap.ROUND
                paint.color=blue
                val r=px/2f+dp(2)
                canvas.drawArc(c-r,c-r,c+r,c+r,(System.currentTimeMillis()%1000)*0.36f,240f,false,paint)
                if(isAttachedToWindow) postInvalidateOnAnimation()
            }
        }
    }
    /** What a bot said, as the computer shows it: the face, its name in bold, the words in a bubble. */
    private fun botBubble(item:JSONObject):View {
        val name=item.str("bot")
        val bubble=column().apply {
            background=surface(mist,14)
            setPadding(dp(12),dp(10),dp(12),dp(10))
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
            layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(12);bottomMargin=dp(4) }
            addView(BotFace(item.optInt("avatar",-1),name,dp(36),false),LinearLayout.LayoutParams(dp(36),dp(36)).apply { marginEnd=dp(10) })
            addView(column().apply {
                addView(label(name,13,ink).apply { setTypeface(null,1);setPadding(0,0,0,dp(4)) })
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
                    background=surface(Color.WHITE,16,true)
                    elevation=dp(4).toFloat()
                    gravity=Gravity.CENTER_HORIZONTAL
                    setPadding(dp(14),dp(30),dp(14),dp(8))
                    minimumWidth=dp(88)
                    addView(label(name+" ›",15,ink).apply { setTypeface(null,1);setPadding(0,0,0,0);maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END })
                    addView(label(if(working) "工作中…" else "空闲",12,if(working) blue else muted).apply { setPadding(0,dp(1),0,0) })
                }
                addView(card,FrameLayout.LayoutParams(-2,-2).apply { topMargin=dp(22) })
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
        val place=listOf(if(showProject) t.str("project") else "",t.str("agent")).filter { it.isNotEmpty() }.joinToString(" · ")
        return LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            setPadding(dp(12),dp(6),dp(12),dp(6))
            addView(FrameLayout(this@MainActivity).apply {
                background=surface(mist,21)
                addView(AgentMark(listOf(t.str("agent"),t.str("agent_kind")),dp(22)),FrameLayout.LayoutParams(dp(22),dp(22),Gravity.CENTER))
                if(busy) addView(View(this@MainActivity).apply { background=surface(blue,7) },FrameLayout.LayoutParams(dp(13),dp(13),Gravity.BOTTOM or Gravity.END))
            },LinearLayout.LayoutParams(dp(42),dp(42)).apply { marginEnd=dp(12) })
            addView(column().apply {
                addView(label(t.str("title").ifBlank { "新会话" },16).apply {setTypeface(null,1);setPadding(0,0,0,dp(1));maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END})
                val sub=if(busy) t.str("operation").ifBlank { "正在运行…" } else place
                if(sub.isNotEmpty()) addView(label(sub,13,if(busy) blue else muted).apply {setPadding(0,0,0,0);maxLines=1;ellipsize=android.text.TextUtils.TruncateAt.END})
            },LinearLayout.LayoutParams(0,-2,1f))
            val badge=when { approvals>0 -> "待审批 $approvals" to Color.rgb(245,124,0); questions>0 -> "待回答" to blue; else -> null }
            if(badge!=null) addView(label(badge.first,12,Color.WHITE).apply {
                setTypeface(null,1);background=surface(badge.second,12);setPadding(dp(8),dp(3),dp(8),dp(3))
            }) else addView(label("›",22,muted).apply {setPadding(dp(8),0,dp(4),0)})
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
        val pane=column().apply { background=surface(Color.WHITE,14,true);setPadding(dp(4),dp(4),dp(4),dp(4)) }
        val popup=PopupWindow(pane,-2,-2,true)
        entries.forEachIndexed { i,(text,marks,on) ->
            pane.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER_VERTICAL
                setPadding(dp(12),0,dp(16),0)
                if(marks!=null) addView(markView(marks,18))
                addView(label(text,16,if(on) blue else ink).apply { setPadding(0,dp(12),0,dp(12)); if(on) setTypeface(null,1) })
                setOnClickListener { popup.dismiss(); onPick(i) }
            })
        }
        popup.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Color.TRANSPARENT))
        popup.elevation=dp(8).toFloat()
        pane.measure(0,0)
        popup.showAsDropDown(anchor,0,0)
    }
    private fun chip(text:String,marks:List<String>?,arrow:Boolean,click:(View)->Unit)=LinearLayout(this).apply {
        gravity=Gravity.CENTER_VERTICAL
        setPadding(dp(8),0,dp(8),0)
        minimumHeight=dp(34)
        if(marks!=null) addView(markView(marks,16).apply { (layoutParams as LinearLayout.LayoutParams).marginEnd=dp(4) })
        addView(label(text+(if(arrow) " ▾" else ""),13,muted).apply {
            setPadding(0,dp(6),0,dp(6)); maxLines=1; maxWidth=dp(150)
            ellipsize=android.text.TextUtils.TruncateAt.END
        })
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
            setPadding(dp(4),dp(4),dp(4),0)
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
            if(meta.str("project").isNotEmpty()) addView(chip("▤ "+meta.str("project"),null,false) {})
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
        for(bot in choices) box.addView(LinearLayout(this).apply {
            gravity=Gravity.CENTER_VERTICAL
            setPadding(dp(12),dp(7),dp(12),dp(7))
            addView(BotFace(bot.optInt("avatar",-1),bot.str("name"),dp(30),true),LinearLayout.LayoutParams(dp(30),dp(30)).apply { marginEnd=dp(10) })
            addView(label("@"+bot.str("mention"),16,ink).apply {setTypeface(null,1);setPadding(0,0,0,0);maxLines=1},LinearLayout.LayoutParams(0,-2,1f))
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
            background=surface(Color.WHITE,22,true)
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
    private var questionDialog:android.app.AlertDialog?=null
    private var questionKey=""
    private fun pendingQuestions():List<JSONObject> =
        state.rows("threads").find { it.str("id")==state.str("thread") }?.rows("questions") ?: emptyList()
    /** The agent's question: its options, a box for an own answer, and submit, skip or ignore. */
    private fun showQuestion(q:JSONObject,count:Int) {
        questionKey=state.str("thread")+"|"+q.str("title")
        val thread=state.str("thread")
        val options=q.optJSONArray("options")?.let { a -> (0 until a.length()).map { a.getString(it) } } ?: emptyList()
        var selected=-1
        val content=column().apply { setPadding(dp(8),dp(4),dp(8),0) }
        val own=input("或输入自己的回答",InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE).apply {
            setSingleLine(false);background=surface(mist,12)
        }
        val rows=mutableListOf<TextView>()
        fun paint() = rows.forEachIndexed { i,r -> r.background=surface(if(i==selected) Color.rgb(222,232,255) else mist,12,i==selected) }
        content.addView(label(q.str("title"),17).apply { setTypeface(null,1) })
        options.forEachIndexed { i,o ->
            val parts=o.split("\n",limit=2)
            rows+=label((i+1).toString()+"   "+parts[0].trim()+(if(parts.size>1) "\n"+parts[1].trim() else ""),15).apply {
                setOnClickListener { selected=i;own.setText("");paint() }
            }.also { content.addView(it,LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(6) }) }
        }
        paint()
        own.addTextChangedListener(object:android.text.TextWatcher {
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int) {}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int) { if(!s.isNullOrEmpty() && selected>=0){selected=-1;paint()} }
            override fun afterTextChanged(s:android.text.Editable?) {}
        })
        content.addView(own,LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(10) })
        fun reply(text:String?) {
            questionDialog?.dismiss()
            if(text==null) runOp("answer_question","thread" to thread,"title" to q.str("title"),"dismiss" to "1")
            else runOp("answer_question","thread" to thread,"title" to q.str("title"),"text" to text)
        }
        questionDialog=android.app.AlertDialog.Builder(this)
            .setTitle(if(count>1) "智能体提问 · 共 $count 个" else "智能体提问")
            .setView(ScrollView(this).apply { addView(content) })
            .setPositiveButton("提交回答",null)
            .setNeutralButton("跳过") { _,_ -> reply("") }
            .setNegativeButton("忽略") { _,_ -> reply(null) }
            .show().also { d ->
                d.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                    val text=if(selected>=0) options[selected] else own.text.toString().trim()
                    if(text.isEmpty()) hint("请选择或输入回答") else reply(text)
                }
            }
    }
    private var approvalDialog:android.app.AlertDialog?=null
    private var approvalKey=""
    private fun approvalIdentity()=listOf(state.str("host"),state.str("thread"),state.optJSONObject("approval")?.str("req")).joinToString("|")
    private fun showApproval(p:JSONObject){
        val thread=state.str("thread")
        val host=state.str("host")
        approvalKey=approvalIdentity()
        val content=column()
        val device=if(agentMode()) state.rows("threads").find {it.str("id")==thread}?.str("agent")?.ifBlank { null } ?: "平台智能体"
            else state.rows("devices").find {it.str("id")==host}?.str("name") ?: "已连接电脑"
        content.addView(label(device,14,muted))
        content.addView(label(p.str("title")).apply {setTextIsSelectable(true)})
        fun reply(option:String?){
            approvalDialog?.dismiss()
            runOp("answer","thread" to thread,"host" to host,"title" to p.str("title"),"req" to p.str("req"),
                "option" to (option?:""),"decline" to if(option==null)"yes" else "no")
        }
        for(o in p.rows("options")){
            content.addView(button(o.str("name")){reply(o.str("id"))}.apply {
                if(o.str("kind").startsWith("reject"))setTextColor(Color.rgb(191,46,46))
            })
        }
        content.addView(button("拒绝并取消本次操作"){reply(null)}.apply {setTextColor(Color.rgb(191,46,46))})
        approvalDialog=android.app.AlertDialog.Builder(this).setTitle(if(agentMode()) "审批智能体操作" else "审批电脑操作")
            .setView(ScrollView(this).apply {addView(content)}).setNegativeButton("稍后处理",null).show()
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
                "h" -> add(text(inline(b.str("t")),when(b.optInt("l",3)){1->21;2->19;3->17;else->16}).apply {setTypeface(null,1)},12)
                "li" -> add(LinearLayout(this).apply {
                    setPadding(dp(b.optInt("d")*16),0,0,0)
                    addView(text(b.str("m"),17,muted).apply { minWidth=dp(20) })
                    addView(text(inline(b.str("t"))),LinearLayout.LayoutParams(0,-2,1f))
                },4)
                "code" -> add(HorizontalScrollView(this).apply {
                    background=surface(Color.rgb(228,231,238),10)
                    isHorizontalScrollBarEnabled=false
                    addView(text(b.str("t"),13).apply { typeface=android.graphics.Typeface.MONOSPACE;setPadding(dp(10),dp(10),dp(10),dp(10)) })
                })
                "quote" -> add(LinearLayout(this).apply {
                    addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(100,102,112,133)) },LinearLayout.LayoutParams(dp(3),-1))
                    addView(text(inline(b.str("t")),17,muted).apply { setPadding(dp(8),0,0,0) },LinearLayout.LayoutParams(0,-2,1f))
                })
                "table" -> {
                    val rows=b.optJSONArray("rows")?:org.json.JSONArray()
                    add(HorizontalScrollView(this).apply {
                        background=surface(Color.rgb(228,231,238),10)
                        isHorizontalScrollBarEnabled=false
                        addView(TableLayout(this@MainActivity).apply {
                            setPadding(dp(10),dp(8),dp(10),dp(8))
                            for(r in 0 until rows.length()) {
                                val cells=rows.getJSONArray(r)
                                addView(TableRow(this@MainActivity).apply {
                                    for(c in 0 until cells.length()) addView(text(inline(cells.getString(c)),14).apply {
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
                    "Elapsed" -> {body.addView(label(item.str("text"),13,muted));return body}
                }
                val images = item.optJSONArray("images")
                if(images!=null) {
                    for(i in 0 until images.length()) body.addView(Picture(images.getString(i)))
                    return body
                }
                if(item.optBoolean("note")) {
                    // a plain note of the computer ("handed to a bot")
                    body.addView(label(item.str("text"),13,muted).apply {setPadding(0,dp(6),0,dp(2))})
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
                        setPadding(dp(14),dp(12),dp(14),dp(12))
                        layoutParams = LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(12);bottomMargin=dp(4) }
                        setOnLongClickListener {
                            (getSystemService(CLIPBOARD_SERVICE) as android.content.ClipboardManager).setPrimaryClip(android.content.ClipData.newPlainText("V9",item.str("text")))
                            hint("已复制");true
                        }
                    })
                } else
                body.addView(label(item.str("text"),17,if(mine) Color.WHITE else ink).apply {
                    background = surface(if(mine) blue else mist,19)
                    setLineSpacing(dp(4).toFloat(),1f)
                    layoutParams = LinearLayout.LayoutParams(-2,-2).apply {
                        gravity=if(mine) Gravity.END else Gravity.START
                        topMargin=dp(12)
                        bottomMargin=dp(4)
                        if(mine) marginStart=dp(46)
                    }
                    setOnLongClickListener {
                        (getSystemService(CLIPBOARD_SERVICE) as android.content.ClipboardManager).setPrimaryClip(android.content.ClipData.newPlainText("V9",item.str("text")))
                        hint("已复制");true
                    }
                })
                item.optJSONObject("permission")?.let { p ->
                    if(p.str("answer").isNotEmpty()) body.addView(label("已处理 · "+p.str("answer"),14,muted))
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
        if (logged) root.row {
            addView(action("☰","菜单"){showDrawer()})
            val title = if(chat) state.rows("threads").find {it.str("id")==state.str("thread")}?.str("title").orEmpty().ifBlank {"V9 Code"}
                else if(tab==1 && project.isNotEmpty()) state.rows("projects").find { it.str("id")==project }?.str("name").orEmpty().ifBlank {names[tab]} else names[tab]
            fill(column().apply {
                addView(label(title,17).apply {
                    gravity=Gravity.CENTER; setTypeface(null,1); maxLines=1
                    ellipsize=android.text.TextUtils.TruncateAt.END
                    setPadding(dp(6),dp(8),dp(6),dp(5))
                })
                if(chat) addView(label(state.str("status"),12,muted).apply {gravity=Gravity.CENTER;setPadding(0,0,0,dp(6))})
            })
            if(chat) addView(action("⋯","Agent 与模型"){showChoices=!showChoices;render()})
            else if(tab==1 && project.isNotEmpty() && state.rows("agents").isNotEmpty()) addView(action("✎","在此项目中新建会话"){runOp("new_thread","project_id" to project)})
            else if(agentMode() && tab==0) addView(action("✎","新建对话"){runOp("new_thread")})
            addView(if(chat) action("‹","全部会话"){navigate(0)} else action("↻","刷新"){runOp("refresh")})
        }
        if(logged && !chat && tab==3) {
            body.setPadding(dp(10),dp(10),dp(10),dp(10))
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
            body.addView(TextView(this).apply {
                text="▯  ···  ▭";textSize=22f;setTextColor(Color.WHITE);gravity=Gravity.CENTER
                background=surface(blue,22);elevation=dp(6).toFloat()
            },LinearLayout.LayoutParams(dp(150),dp(76)).apply { gravity=Gravity.CENTER_HORIZONTAL })
            body.addView(center("请在电脑上确认登录",22,ink,true).apply {setPadding(0,dp(22),0,0)})
            body.addView(center("核对下面的数字与电脑上显示的是否一致，一致再在电脑上点「允许」",14,muted).apply {setPadding(dp(8),dp(8),dp(8),dp(24))})
            body.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER
                for(part in listOf(code.take(3),code.drop(3))) addView(TextView(this@MainActivity).apply {
                    text=part;textSize=36f;typeface=android.graphics.Typeface.MONOSPACE;setTypeface(typeface,1)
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
                timeText.setTextColor(if(left<20) Color.rgb(245,124,0) else muted)
                if(left>0 && state.str("pairCode")==code) handler.postDelayed({ if(!isDestroyed) refresh() },1000)
            }
            refresh()
            body.addView(bar,LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(24);marginStart=dp(50);marginEnd=dp(50) })
            body.addView(timeText)
            body.addView(center("⚠ 数字不一致，请马上取消：这不是你要连接的电脑",13,Color.rgb(245,124,0)).apply {setPadding(dp(8),dp(20),dp(8),dp(20))})
            body.addView(button("取消配对"){runOp("cancel_scan")}.apply {
                setTextColor(Color.rgb(211,46,52));textSize=15f;setTypeface(null,1);setPadding(0,dp(12),0,dp(12))
                background=surface(mist,12)
            })
            return
        }
        if (!logged) {
            root.setBackgroundColor(Color.WHITE)
            body.setPadding(dp(24),dp(24),dp(24),dp(32))
            // the message of the last try, as a small banner over the page rather than a band above it
            if(state.str("note").isNotEmpty()) body.addView(label(state.str("note"),13,Color.rgb(177,86,5)).apply {
                gravity=Gravity.CENTER;setTypeface(null,1)
                background=surface(Color.rgb(255,243,224),12)
                layoutParams=LinearLayout.LayoutParams(-1,-2).apply { bottomMargin=dp(16) }
            })
            body.setPadding(dp(24),dp(24),dp(24),dp(32))
            body.addView(View(this),LinearLayout.LayoutParams(-1,dp(if(state.str("note").isNotEmpty()) 8 else 24)))
            fun center(v:View)=v.apply { (this as? TextView)?.gravity=Gravity.CENTER }
            body.addView(codeMark(),LinearLayout.LayoutParams(dp(76),dp(76)).apply { gravity=Gravity.CENTER_HORIZONTAL })
            body.addView(center(label("V9 Code",30).apply {setTypeface(null,1);setPadding(0,dp(16),0,0)}))
            body.addView(center(label("在手机上控制电脑里的智能体",14,muted).apply {setPadding(0,dp(4),0,dp(28))}))
            // the two fields in one rounded card
            for(f in listOf(phone,code)) (f.parent as? ViewGroup)?.removeView(f)
            phone.hint="手机号";phone.background=null;phone.setPadding(dp(8),dp(16),dp(8),dp(16))
            phone.filters=arrayOf(android.text.InputFilter.LengthFilter(11))
            code.hint="短信验证码";code.background=null;code.setPadding(dp(16),dp(16),dp(8),dp(16))
            code.filters=arrayOf(android.text.InputFilter.LengthFilter(6))
            smsButton=label(smsText(),14,blue).apply {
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
                textSize=15f;setTypeface(null,1);setPadding(0,dp(12),0,dp(12))
                background=surface(blue,12)
                layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(16) }
            })
            body.addView(LinearLayout(this).apply {
                gravity=Gravity.CENTER_VERTICAL
                addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(60,102,112,133)) },LinearLayout.LayoutParams(0,1,1f))
                addView(label("或",13,muted))
                addView(View(this@MainActivity).apply { setBackgroundColor(Color.argb(60,102,112,133)) },LinearLayout.LayoutParams(0,1,1f))
            },LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(16);bottomMargin=dp(6) })
            body.addView(button("扫码登录"){
                IntentIntegrator(this).setDesiredBarcodeFormats(IntentIntegrator.QR_CODE)
                    .setPrompt("扫描电脑上的 V9 配对二维码").setBeepEnabled(false).initiateScan()
            }.apply {
                textSize=15f;setTypeface(null,1);setPadding(0,dp(12),0,dp(12))
                background=surface(mist,12)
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
                setImageResource(android.R.drawable.arrow_down_float)
                setColorFilter(ink)
                contentDescription="回到最新消息"
                background=surface(Color.WHITE,20,true)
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
                root.addView(label(if(waiting)"正在等待电脑确认" else (if(agentMode()) "智能体请求执行操作" else "电脑操作待审批")+" · 查看  ›  "+approval.str("title"),15,Color.rgb(144,75,6)).apply {
                    background=surface(Color.rgb(255,245,226),14)
                    maxLines=2
                    ellipsize=android.text.TextUtils.TruncateAt.END
                    if(!waiting)setOnClickListener {showApproval(approval)}
                })
            }
            pendingQuestions().firstOrNull()?.let { q ->
                root.addView(label("智能体在等你回答 · 回答  ›  "+q.str("title"),15,blue).apply {
                    background=surface(Color.rgb(232,240,255),14)
                    maxLines=2
                    ellipsize=android.text.TextUtils.TruncateAt.END
                    setOnClickListener { questionDialog?.dismiss();showQuestion(q,pendingQuestions().size) }
                })
            }
            if(preparing || attachment!=null || sending) root.row {
                if(photoPreview!=null) addView(ImageView(this@MainActivity).apply {
                    setImageBitmap(photoPreview)
                    layoutParams=LinearLayout.LayoutParams(dp(86),dp(76))
                })
                if(sending || preparing) fill(label(if(sending)"正在发送…" else "正在准备图片…",14,muted))
                else if(audioFile!=null) fill(button("试听语音"){playVoice()})
                else fill(label("图片",14,muted))
                if(!sending) addView(action("×","删除附件"){clearMedia();render()})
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
                body.addView(label(state.str("status"),14,muted))
                if (tab == 1 && project.isEmpty()) {
                    val projects = state.rows("projects")
                    if(projects.isEmpty()) {
                        body.addView(label("暂无项目",18).apply {gravity=Gravity.CENTER;setTypeface(null,1);setPadding(0,dp(60),0,dp(4))})
                        body.addView(label("在电脑上添加项目后，会显示在这里",13,muted).apply {gravity=Gravity.CENTER})
                    }
                    val all=state.rows("threads")
                    val palette=intArrayOf(Color.rgb(12,92,244),Color.rgb(88,86,214),Color.rgb(0,150,136),Color.rgb(245,124,0),Color.rgb(142,68,173),Color.rgb(216,67,125))
                    for(p in projects.sortedBy { if(it.optBoolean("pinned")) 0 else 1 }) {
                        val mine=all.filter { it.str("project_id")==p.str("id") }
                        val busy=mine.count { it.optBoolean("busy") }
                        body.addView(LinearLayout(this).apply {
                            gravity=Gravity.CENTER_VERTICAL
                            setPadding(dp(8),dp(8),dp(8),dp(8))
                            addView(TextView(this@MainActivity).apply {
                                text="▤";textSize=20f;setTextColor(Color.WHITE);gravity=Gravity.CENTER
                                background=surface(palette[Math.abs(p.str("name").hashCode())%palette.size],12)
                            },LinearLayout.LayoutParams(dp(42),dp(42)).apply { marginEnd=dp(12) })
                            addView(column().apply {
                                addView(label(p.str("name")+(if(p.optBoolean("pinned")) "  📌" else ""),17).apply {setTypeface(null,1);setPadding(0,0,0,dp(2));maxLines=1})
                                addView(label(if(mine.isEmpty()) "还没有会话" else "${mine.size} 个会话"+(if(busy>0) " · $busy 个进行中" else ""),13,if(busy>0) blue else muted).apply {setPadding(0,0,0,0)})
                            },LinearLayout.LayoutParams(0,-2,1f))
                            addView(label("›",22,muted).apply {setPadding(dp(8),0,dp(8),0)})
                            setOnClickListener {project=p.str("id");render()}
                        })
                    }
                } else {
                    if(tab == 1) body.addView(label("‹  全部项目",15,blue).apply {setOnClickListener {project="";render()}})
                    val threads = state.rows("threads").filter { tab==0 || it.str("project_id")==project }
                    if(threads.isEmpty()) {
                        if(agentMode()) {
                            val any=state.rows("platformAgents").isNotEmpty()
                            body.addView(label(if(any) "还没有对话" else "管理员还没有给你分配平台智能体"))
                            if(any) body.addView(button("新建对话"){runOp("new_thread")})
                        } else body.addView(label(if(state.optBoolean("connected")) "暂无会话" else "请在「设置」中连接电脑"))
                    }
                    fun waiting(t:JSONObject)=t.optInt("pending_approvals")>0 || (t.optJSONArray("questions")?.length()?:0)>0
                    val needs=threads.filter { waiting(it) }
                    val running=threads.filter { it.optBoolean("busy") && !waiting(it) }
                    val rest=threads.filter { !waiting(it) && !it.optBoolean("busy") }
                    for((heading,group) in listOf("需要你处理" to needs,"进行中" to running,(if(needs.isEmpty()&&running.isEmpty()) "" else "最近会话") to rest)) {
                        if(group.isEmpty()) continue
                        if(heading.isNotEmpty()) body.addView(label(heading,13,muted).apply {setTypeface(null,1);setPadding(dp(14),dp(12),dp(14),dp(2))})
                        for(t in group) body.addView(sessionRow(t,tab==0))
                    }
                    if(threads.isNotEmpty()) body.addView(label("长按会话可以删除",12,muted).apply {gravity=Gravity.CENTER;setPadding(0,dp(14),0,dp(10))})
                }
            }
            4 -> {
                // The computer's bots: tap one to talk with it. What is said goes to the computer over the same encrypted
                // channel as everything else (straight to it when the two can reach each other, else through the platform
                // as ciphertext only), and the computer's bot answers.
                val bots = state.rows("bots")
                val connected = state.optBoolean("connected") && !agentMode()
                body.addView(label(state.str("status"),14,muted))
                if(bots.isEmpty()) {
                    body.addView(label(if(connected) "电脑上还没有机器人" else if(agentMode()) "正在切换到电脑" else "请在「设置」中连接电脑",18).apply {gravity=Gravity.CENTER;setTypeface(null,1);setPadding(0,dp(60),0,dp(4))})
                    if(connected) body.addView(label("在电脑的客户端里添加机器人后，会显示在这里",13,muted).apply {gravity=Gravity.CENTER})
                }
                for(b in bots) {
                    val working=b.optBoolean("working")
                    body.addView(LinearLayout(this).apply {
                        gravity=Gravity.CENTER_VERTICAL
                        setPadding(dp(8),dp(8),dp(8),dp(8))
                        addView(BotFace(b.optInt("avatar",-1),b.str("name"),dp(46),true),LinearLayout.LayoutParams(dp(46),dp(46)).apply { marginEnd=dp(14) })
                        addView(column().apply {
                            addView(label(b.str("name"),17).apply {setTypeface(null,1);setPadding(0,0,0,dp(2));maxLines=1})
                            addView(label(if(working) "工作中…" else if(b.str("thread").isNotEmpty()) "空闲" else "还没有对话",13,if(working) blue else muted).apply {setPadding(0,0,0,0)})
                        },LinearLayout.LayoutParams(0,-2,1f))
                        addView(label("›",22,muted).apply {setPadding(dp(8),0,dp(8),0)})
                        setOnClickListener { runOp("open_bot","id" to b.str("id")) }
                    })
                }
                if(bots.isNotEmpty()) body.addView(label("对话内容端到端加密，只在这台手机和电脑之间传送。能直连时不经过平台，不能直连时平台只转发密文。",12,muted).apply {setPadding(dp(8),dp(16),dp(8),0)})
            }
            2 -> {
                val messages = state.optJSONArray("messages")
                val count = messages?.length() ?: 0
                if(count == 0) body.addView(label("暂无新消息"))
                for(i in 0 until count) body.addView(label(messages!!.getString(i)))
            }
            3 -> {
                fun heading(t:String)=body.addView(label(t,13,muted).apply {setTypeface(null,1);setPadding(dp(8),dp(18),dp(8),dp(6))})
                fun card(block:LinearLayout.()->Unit)=body.addView(column().apply {
                    background=surface(Color.WHITE,16,true);setPadding(dp(4),dp(4),dp(4),dp(4));block()
                })
                fun row(icon:String,tint:Int,title:String,sub:String,trailing:View?,click:(()->Unit)?,lead:View?=null):View=LinearLayout(this).apply {
                    gravity=Gravity.CENTER_VERTICAL
                    setPadding(dp(10),dp(10),dp(10),dp(10))
                    addView(lead ?: TextView(this@MainActivity).apply {
                        text=icon;textSize=15f;setTextColor(Color.WHITE);gravity=Gravity.CENTER
                        background=surface(tint,8)
                    },LinearLayout.LayoutParams(dp(32),dp(32)).apply { marginEnd=dp(12) })
                    addView(column().apply {
                        addView(label(title,16).apply {setPadding(0,0,0,0)})
                        if(sub.isNotEmpty()) addView(label(sub,12,muted).apply {setPadding(0,dp(2),0,0)})
                    },LinearLayout.LayoutParams(0,-2,1f))
                    if(trailing!=null) addView(trailing)
                    if(click!=null) setOnClickListener {click()}
                }
                // the account
                body.addView(LinearLayout(this).apply {
                    gravity=Gravity.CENTER_VERTICAL
                    setPadding(dp(8),dp(8),dp(8),dp(8))
                    addView(Avatar(dp(58)),LinearLayout.LayoutParams(dp(58),dp(58)).apply { marginEnd=dp(14) })
                    addView(column().apply {
                        addView(label(state.str("user"),21).apply {setTypeface(null,1);setPadding(0,0,0,0);maxLines=1})
                    })
                })
                // the working mode
                heading("工作模式")
                card {
                    val group=android.widget.RadioGroup(this@MainActivity).apply { orientation=LinearLayout.HORIZONTAL;setPadding(dp(8),dp(6),dp(8),dp(6)) }
                    for((value,title) in listOf("computer" to "控制电脑","agent" to "平台智能体")) group.addView(android.widget.RadioButton(this@MainActivity).apply {
                        text=title;textSize=15f;setTextColor(ink)
                        isChecked=(if(agentMode()) "agent" else "computer")==value
                        setOnClickListener { if((if(agentMode()) "agent" else "computer")!=value){project="";runOp("mode","value" to value)} }
                    },LinearLayout.LayoutParams(0,-2,1f))
                    addView(group)
                }
                body.addView(label(if(agentMode()) "直接和平台提供的智能体对话，不需要电脑在线。" else "连接你的电脑，在手机上操作电脑里的智能体。",12,muted).apply {setPadding(dp(8),dp(6),dp(8),0)})
                if(agentMode()) {
                    heading("平台智能体")
                    val agents=state.rows("platformAgents")
                    card {
                        if(agents.isEmpty()) addView(label("管理员还没有给你分配平台智能体。",13,muted))
                        for(a in agents) addView(row("",blue,a.str("name"),"新建对话",
                            label("＋",20,blue).apply {setPadding(dp(6),0,dp(6),0)},
                            {tab=0;runOp("new_thread","agent" to a.str("id"))},
                            markView(listOf(a.str("name"),a.str("agent")),22)))
                    }
                    body.addView(label("对话数据经平台转发给智能体，不显示服务器地址。暂不支持图片和语音，请输入文字。",12,muted).apply {setPadding(dp(8),dp(6),dp(8),0)})
                } else {
                // the connection and the computers
                heading("我的电脑")
                val mode=state.str("status")
                val direct=mode.endsWith("直连")
                val linked=direct || mode=="平台中继"
                val tint=if(direct) Color.rgb(46,160,67) else Color.rgb(245,124,0)
                card {
                    addView(row(if(direct) "⚡" else "◉",if(linked) tint else Color.GRAY,"连接状态",
                        if(linked) (if(direct) "数据在手机和电脑之间直接传输" else "数据经平台加密转发") else mode.ifBlank { "未连接" },
                        if(linked) label(mode,12,tint).apply {setTypeface(null,1);background=surface(Color.argb(30,Color.red(tint),Color.green(tint),Color.blue(tint)),12);setPadding(dp(9),dp(4),dp(9),dp(4))} else null,null))
                    val devices=state.rows("devices")
                    if(devices.isEmpty()) addView(label("没有可连接的电脑。请在电脑上登录同一账号并开启远程控制。",13,muted))
                    for(d in devices) {
                        val online=d.optBoolean("online") && d.optBoolean("allow_remote")
                        val current=state.str("host")==d.str("id")
                        addView(row("▭",if(online) blue else Color.GRAY,d.str("name"),
                            if(online) (if(current) "已连接" else "在线") else if(d.optBoolean("online")) "未开启远程控制" else "离线",
                            label(if(current) "✓" else if(online) "连接" else "",if(current) 18 else 14,if(current) Color.rgb(46,160,67) else blue).apply {setPadding(dp(6),0,dp(6),0)},
                            if(online) {{ project="";runOp("connect","id" to d.str("id")) }} else null,
                            DeviceMark(d.str("device_icon"),d.str("platform"),dp(32)).apply { alpha=if(online) 1f else 0.45f }))
                    }
                }
                body.addView(label("可连接已登录同一账号、在线且允许远程控制的电脑。",12,muted).apply {setPadding(dp(8),dp(6),dp(8),0)})
                }
                // notifications
                heading("通知")
                card {
                    val on=state.str("push").isNotEmpty()
                    val toggle=android.widget.Switch(this@MainActivity).apply {
                        isChecked=on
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
                    addView(row("🔔",Color.rgb(211,46,52),"后台通知",
                        PushManager.status.ifBlank { if(on) "已开启 · 团队 @、待办、审批会推送到此设备" else "未开启" },toggle,null))
                }
                // about
                heading("关于")
                card {
                    addView(row("i",Color.GRAY,"版本","",label(runCatching { packageManager.getPackageInfo(packageName,0).let { "${it.versionName} (${it.longVersionCode})" } }.getOrDefault("1.0"),15,muted),null))
                }
                body.addView(button("退出登录"){runOp("logout")}.apply {
                    setTextColor(Color.rgb(211,46,52));background=surface(Color.WHITE,16,true)
                    layoutParams=LinearLayout.LayoutParams(-1,-2).apply { topMargin=dp(20);bottomMargin=dp(20) }
                })
            }
        }

    }
}
