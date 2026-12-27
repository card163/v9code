package hk.v8.v9

internal object PushRoute {
    fun candidates(mainland: Boolean, play: Boolean, fcm: Boolean, emas: Boolean, enabled: Set<String>): List<String> {
        val order = if (mainland) listOf("emas","fcm") else listOf("fcm","emas")
        return order.filter { it in enabled && if (it == "fcm") play && fcm else emas }
    }
}
