package hk.v8.v9

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.telephony.TelephonyManager
import com.alibaba.sdk.android.push.AndroidPopupActivity
import com.alibaba.sdk.android.push.MessageReceiver
import com.alibaba.sdk.android.push.CommonCallback
import com.alibaba.sdk.android.push.noonesdk.PushServiceFactory
import com.alibaba.sdk.android.push.notification.CPushMessage
import com.google.android.gms.common.GoogleApiAvailabilityLight
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import java.util.UUID

class V9Application : Application() {
    override fun onCreate() {
        super.onCreate()
        PushManager.init(this)
    }
}

class TeamMessages : FirebaseMessagingService() {
    override fun onNewToken(token:String) = PushManager.rotated(token)
}
class EmasPopupActivity : AndroidPopupActivity()

class EmasReceiver : MessageReceiver() {
    override fun onMessage(context:Context, message:CPushMessage?) {}
    override fun onNotification(context:Context,title:String?,summary:String?,extra:Map<String,String>?) {}
    override fun onNotificationRemoved(context:Context,id:String?) {}
    override fun onNotificationOpened(context:Context,title:String?,summary:String?,extra:Map<String,String>?) {
        context.startActivity(Intent(context,MainActivity::class.java)
            .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra("screen","messages"))
    }
}

object PushManager {
    data class Registration(val provider:String,val token:String,val installation:String)
    private lateinit var app: Application
    private val main = Handler(Looper.getMainLooper())
    private val prefs get() = app.getSharedPreferences("notifications",Context.MODE_PRIVATE)
    private val installation by lazy {
        prefs.getString("installation",null) ?: UUID.randomUUID().toString().also {
            prefs.edit().putString("installation",it).apply()
        }
    }
    private var generation = 0
    private var active = ""
    private var result:Registration? = null
    var status = ""
        private set
    fun take() = result.also { result = null }
    fun init(application:Application) {
        app = application
        if(prefs.getString("channel","")=="emas") runCatching { EmasAdapter.initialize(app) }
    }
    fun rotated(token:String) {
        main.post {
            if (active=="fcm" && token.isNotBlank()) result=Registration("fcm",token,installation)
        }
    }
    fun enable(enabled:Set<String>) {
        val manager=app.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel("teams","团队动态",NotificationManager.IMPORTANCE_DEFAULT))
        if (!manager.areNotificationsEnabled() || manager.getNotificationChannel("teams")?.importance==NotificationManager.IMPORTANCE_NONE) {
            status="请在系统设置中允许团队通知"
            return
        }
        val country=runCatching { app.getSystemService(TelephonyManager::class.java).networkCountryIso }.getOrNull()
            .orEmpty().ifBlank { app.resources.configuration.locales[0].country }
        val play=runCatching { GoogleApiAvailabilityLight.getInstance().isGooglePlayServicesAvailable(app)==0 }.getOrDefault(false)
        val routes=PushRoute.candidates(country.equals("CN",true),play,FirebaseApp.getApps(app).isNotEmpty(),EmasAdapter.configured(app),enabled)
        result=null
        active=""
        generation++
        if(routes.isEmpty()){
            status=if(enabled.none { it=="fcm" || it=="emas" }) "平台尚未启用 Android 推送" else "本机没有配置可用的推送通道"
            return
        }
        attempt(routes)
    }
    private fun attempt(routes:List<String>) {
        val current=++generation
        val provider=routes.firstOrNull() ?: run { status="推送注册失败，请检查网络和应用配置";return }
        status="正在登记 "+provider.uppercase()
        fun finish(token:String?) {
            main.post {
                if(current!=generation) return@post
                if(token.isNullOrBlank()){attempt(routes.drop(1));return@post}
                generation++
                active=provider
                prefs.edit().putString("channel",provider).apply()
                result=Registration(provider,token,installation)
                status=""
            }
        }
        main.postDelayed({ if (generation==current) finish(null) },15000)
        runCatching {
            if(provider=="fcm"){
                FirebaseMessaging.getInstance().token.addOnCompleteListener { finish(if(it.isSuccessful) it.result else null) }
            }else{
                EmasAdapter.initialize(app)
                val service=PushServiceFactory.getCloudPushService()
                service.register(app,object:CommonCallback{
                    override fun onSuccess(response:String?){
                        main.post {
                            if(current!=generation) return@post
                            runCatching { EmasAdapter.registerVendor(app) }
                            finish(service.deviceId)
                        }
                    }
                    override fun onFailed(code:String?,message:String?) { finish(null) }
                })
            }
        }.onFailure { finish(null) }
    }
    fun disable() {
        generation++
        result=null
        active=""
        status=""
        prefs.edit().remove("channel").apply()
        app.getSystemService(NotificationManager::class.java).cancelAll()
    }
}
