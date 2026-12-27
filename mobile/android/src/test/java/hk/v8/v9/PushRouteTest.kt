package hk.v8.v9

import org.junit.Assert.assertEquals
import org.junit.Test

class PushRouteTest {
    private val both = setOf("fcm","emas")
    @Test fun mainlandPrefersEmas() = assertEquals(listOf("emas","fcm"),PushRoute.candidates(true,true,true,true,both))
    @Test fun noGooglePlay() = assertEquals(listOf("emas"),PushRoute.candidates(false,false,true,true,both))
    @Test fun overseasPrefersFcm() = assertEquals(listOf("fcm","emas"),PushRoute.candidates(false,true,true,true,both))
    @Test fun disabledServer() = assertEquals(emptyList<String>(),PushRoute.candidates(false,true,true,true,emptySet()))
    @Test fun missingEmasConfig() = assertEquals(listOf("fcm"),PushRoute.candidates(true,true,true,false,both))
    @Test fun noUsableProvider() = assertEquals(emptyList<String>(),PushRoute.candidates(true,false,true,false,both))
    @Test fun serverHasOnlyEmas() = assertEquals(listOf("emas"),PushRoute.candidates(false,true,true,true,setOf("emas")))
}
