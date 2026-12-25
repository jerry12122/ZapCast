package com.zapcast.protocol

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class H264SizeTest {
    private fun size(hex: String) = h264Size(hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray())

    @Test
    fun readsTheSizeFromRealStreams() {
        // NVENC, high profile; all but the last are cut from a multiple of 16.
        assertEquals(1080 to 1920, size("67640028ac2ca501100f1e5f011000003e800002710e000003016e3600007a120bbca23e38532c"))
        assertEquals(1920 to 1080, size("67640028ac2ca501e0089f97011000003e800002710e000003016e3600007a120bbca23e38532c"))
        assertEquals(886 to 1918, size("67640028ac2ca503803c79ab011000003e800002710e000003016e3600007a120bbca23e38532c"))
        assertEquals(640 to 360, size("67640016ac2ca50280bfe5c04400000fa000009c43800000c35000007a120bbca23e384b2c"))
        // Baseline, as a browser sends.
        assertEquals(1280 to 720, size("6742e01fda014016e8"))
    }

    @Test
    fun refusesWhatIsNotOne() {
        assertNull(size("68ce3c80"))
        assertNull(size("6764002800"))
        assertNull(size("674200280000000000000000"))
    }
}
