package com.zapcast.protocol

import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/**
 * Share of the width ([x]) and height ([y]) that is black on *each* side. Always the same on
 * both, so the picture stays centred and uneven borders are cut by the narrower one.
 */
data class Bars(val x: Float = 0f, val y: Float = 0f) {
    internal fun same(o: Bars) = abs(x - o.x) <= SAME && abs(y - o.y) <= SAME

    /** Something is visible where [o] has a bar. */
    internal fun breaks(o: Bars) = x + SAME < o.x || y + SAME < o.y

    /** How much larger than fitted to the area the picture can be drawn, about its centre. */
    fun zoom(width: Float, height: Float, areaW: Float, areaH: Float): Float {
        fun fit(w: Float, h: Float) = min(areaW / w, areaH / h)
        return fit(width * (1 - 2 * x), height * (1 - 2 * y)) / fit(width, height)
    }

    internal companion object {
        /** Differences below this are not one. */
        const val SAME = 0.012f
    }
}

/**
 * Finds black bars that are part of the received picture. The same as `black_bars.rs` in
 * `zapcast-core`, which explains the numbers; keep the two alike.
 */
class BlackBars {
    private var shown = Bars()
    private var changedMs = 0L
    private var candidate: Bars? = null
    private var since = 0L
    private var waitMs = WAIT_MS

    /** Looks at one picture and returns the bars to hide from now on. */
    fun observe(nowMs: Long, width: Int, height: Int, luma: (Int, Int) -> Int): Bars {
        // All black says nothing about where the picture ends: leave everything as it is.
        val (seen, sure) = measure(width, height, luma) ?: return shown
        if (seen.breaks(shown)) {
            val brief = nowMs - changedMs < BRIEF_MS
            waitMs = if (brief) min(waitMs * 2, MAX_WAIT_MS) else WAIT_MS
            shown = Bars()
            changedMs = nowMs
            candidate = null
        }
        if (candidate?.let(seen::breaks) == true) candidate = null
        // A dark scene neither confirms the bars nor starts the wait again.
        if (!sure || seen.same(shown)) return shown
        if (candidate?.same(seen) == true) {
            // Black all round is also what a small window on a black page looks like.
            val wait = if (seen.x > 0 && seen.y > 0) waitMs * 2 else waitMs
            if (nowMs - since >= wait) {
                shown = seen
                changedMs = nowMs
                candidate = null
            }
        } else {
            candidate = seen
            since = nowMs
        }
        return shown
    }

    internal companion object {
        const val BLACK = 24
        const val SAMPLES = 128
        const val LINE = 3
        const val MIN_BAR = 0.02f
        const val MIN_KEPT = 0.2f
        const val WAIT_MS = 2_000L
        const val MAX_WAIT_MS = 30_000L
        const val BRIEF_MS = 10_000L

        /** The bars of one picture, and whether its edges are clear enough to go by. Null when all black. */
        fun measure(width: Int, height: Int, luma: (Int, Int) -> Int): Pair<Bars, Boolean>? {
            fun lit(x: Int, y: Int) = luma(x, y) > BLACK
            fun step(n: Int) = max(n / SAMPLES, 1)
            fun row(y: Int): Boolean {
                var n = 0
                for (x in 0 until width step step(width)) if (lit(x, y) && ++n == LINE) return true
                return false
            }
            fun col(x: Int): Boolean {
                var n = 0
                for (y in 0 until height step step(height)) if (lit(x, y) && ++n == LINE) return true
                return false
            }
            val top = (0 until height).firstOrNull(::row) ?: return null
            val bottom = (height - 1 downTo 0).first(::row)
            val left = (0 until width).firstOrNull(::col) ?: return null
            val right = (width - 1 downTo 0).first(::col)
            fun share(a: Int, b: Int, n: Int) = (min(a, n - 1 - b).toFloat() / n).let { if (it < MIN_BAR) 0f else it }
            val bars = Bars(share(left, right, width), share(top, bottom, height))

            // A video ends in a straight line lit along most of its length. A lamp in a dark
            // scene or text on a black page does not.
            fun clear(line: IntProgression, lit: (Int) -> Boolean) = line.count(lit) * 2 >= line.count()
            fun rowClear(y: Int) = clear(left..right step step(right - left + 1)) { lit(it, y) }
            fun colClear(x: Int) = clear(top..bottom step step(bottom - top + 1)) { lit(x, it) }
            // Just inside the edge, past where scaling and compression blend it into the bar.
            val dx = (right - left) / 100
            val dy = (bottom - top) / 100
            val sure = (bars.y == 0f || (rowClear(top + dy) && rowClear(bottom - dy))) &&
                (bars.x == 0f || (colClear(left + dx) && colClear(right - dx))) &&
                1 - 2 * bars.x >= MIN_KEPT && 1 - 2 * bars.y >= MIN_KEPT
            return bars to sure
        }
    }
}
