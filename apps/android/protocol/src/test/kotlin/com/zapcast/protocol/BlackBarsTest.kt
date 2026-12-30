package com.zapcast.protocol

import kotlin.math.abs
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals
import kotlin.test.assertTrue

/** The tests of `black_bars.rs`, so that the two keep behaving alike. */
class BlackBarsTest {
    private val w = 320
    private val h = 180
    private val none = Bars()
    private val b = BlackBars()
    private var now = 0L

    /** Feeds the same picture every 200 ms and returns what is hidden at the end. */
    private fun play(ms: Int, luma: (Int, Int) -> Int): Bars {
        var out = none
        repeat(ms / 200) {
            now += 200
            out = b.observe(now, w, h, luma)
        }
        return out
    }

    /** A lit rectangle, [x] and [y] in from each side, on black with some noise. */
    private fun rect(x: Int, y: Int) = { px: Int, py: Int ->
        if (px in x until w - x && py in y until h - y) 120 else px * 7 % 16
    }

    @Test
    fun steadyBarsAreHiddenAfterAWait() {
        assertEquals(none, play(1_000, rect(0, 40)))
        val bars = play(2_000, rect(0, 40))
        assertTrue(abs(bars.y - 40f / 180) < 0.01f && bars.x == 0f, "$bars")
    }

    @Test
    fun barsOnAllFourSidesTakeLonger() {
        assertEquals(none, play(3_000, rect(120, 67)))
        val bars = play(2_000, rect(120, 67))
        assertTrue(bars.x > 0.36f && bars.y > 0.36f, "$bars")
        assertTrue(bars.zoom(320f, 180f, 1920f, 1080f) in 3.8f..4f)
    }

    @Test
    fun aBlackScreenChangesNothing() {
        assertEquals(none, play(60_000) { _, _ -> 10 })
        val bars = play(3_000, rect(0, 40))
        assertNotEquals(none, bars)
        assertEquals(bars, play(60_000) { _, _ -> 10 })
        assertEquals(none, play(200) { _, _ -> 120 })
    }

    @Test
    fun darkScenesAndBlackPagesAreNotBars() {
        assertEquals(none, play(60_000) { x, y -> if ((x - 160) * (x - 160) + (y - 90) * (y - 90) < 900) 200 else 5 })
        assertEquals(none, play(60_000) { x, y -> if (y in 40 until 140 && y % 12 < 6 && x in 30 until 290 && x % 5 == 0) 200 else 0 })
        assertEquals(none, play(60_000) { x, _ -> if (x < 150) 120 else 0 })
    }

    @Test
    fun aDarkSceneKeepsTheBarsHidden() {
        val bars = play(3_000, rect(0, 40))
        assertEquals(bars, play(30_000) { x, y -> if (y in 80 until 100 && x in 150 until 170) 60 else 4 })
    }

    @Test
    fun subtitlesInTheBarBringItBackAndSlowTheNextTry() {
        val video = rect(0, 40)
        assertNotEquals(none, play(3_000, video))
        assertEquals(none, play(200) { x, y -> if (y in 155 until 165 && x in 100 until 220 && x % 3 == 0) 220 else video(x, y) })
        assertEquals(none, play(3_000, video))
        assertNotEquals(none, play(2_000, video))
    }

    @Test
    fun encoderSpecksInABarDoNotCount() {
        val (bars, sure) = BlackBars.measure(1170, 2532) { x, y ->
            if (y in 937 until 1595 || ((y == 634 || y == 1902) && x in 400 until 408)) 110 else 1
        }!!
        assertTrue(sure && abs(bars.y - 0.37f) < 0.001f, "$bars")
    }
}
