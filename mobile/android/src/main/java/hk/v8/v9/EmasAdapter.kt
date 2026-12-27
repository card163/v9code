package hk.v8.v9

import android.app.Application
import android.content.RestrictionsManager
import android.os.Build
import com.alibaba.sdk.android.push.HonorRegister
import com.alibaba.sdk.android.push.huawei.HuaWeiRegister
import com.alibaba.sdk.android.push.noonesdk.PushInitConfig
import com.alibaba.sdk.android.push.noonesdk.PushServiceFactory
import com.alibaba.sdk.android.push.register.MiPushRegister
import com.alibaba.sdk.android.push.register.OppoRegister
import com.alibaba.sdk.android.push.register.VivoRegister

// The managed deployment supplies SDK settings locally. No secrets ship in the APK.
internal object EmasAdapter {
    private var initialized = false
    private fun setting(app:Application,k:String) =
        app.getSystemService(RestrictionsManager::class.java).applicationRestrictions?.getString(k).orEmpty().trim()
    fun configured(app:Application) = setting(app,"emas_app_key").isNotEmpty() && setting(app,"emas_app_secret").isNotEmpty()
    fun initialize(app:Application) {
        if (initialized) return
        check(configured(app))
        PushServiceFactory.init(PushInitConfig.Builder().application(app)
            .appKey(setting(app,"emas_app_key")).appSecret(setting(app,"emas_app_secret")).build())
        initialized = true
    }
    fun registerVendor(app:Application) {
        val brand = Build.BRAND.lowercase()
        val manufacturer = Build.MANUFACTURER.lowercase()
        when {
            brand=="honor" || manufacturer=="honor" -> HonorRegister.register(app)
            manufacturer=="huawei" -> HuaWeiRegister.register(app)
            manufacturer=="xiaomi" || brand in setOf("redmi","poco") -> {
                val id=setting(app,"xiaomi_app_id")
                val key=setting(app,"xiaomi_app_key")
                if(id.isNotBlank() && key.isNotBlank()) MiPushRegister.register(app,id,key)
            }
            manufacturer in setOf("oppo","oneplus","realme") -> {
                val key=setting(app,"oppo_app_key")
                val secret=setting(app,"oppo_app_secret")
                if(key.isNotBlank() && secret.isNotBlank()) OppoRegister.register(app,key,secret)
            }
            manufacturer=="vivo" || brand=="iqoo" -> VivoRegister.register(app)
        }
    }
}
