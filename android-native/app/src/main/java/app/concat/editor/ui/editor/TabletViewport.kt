// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.editor

internal enum class TabletZoom { In, Out, Fit }

internal fun tabletZoomScale(proposed: Float, density: Float) = proposed.coerceIn(0.01f * density, 600f * density)

/** Timeline content geometry, independent of the playhead and fixed track gutter. */
internal data class TabletViewport(
    val start: Double,
    val pixelsPerSecond: Float,
    val gutter: Float,
    val width: Float,
) {
    private val contentWidth get() = (width - gutter).coerceAtLeast(0f)
    private val visibleSeconds get() = contentWidth / pixelsPerSecond

    fun xAt(time: Double) = gutter + ((time - start) * pixelsPerSecond).toFloat()

    fun timeAt(x: Float) = start + (x - gutter) / pixelsPerSecond

    fun pan(pixels: Float, duration: Double): TabletViewport = copy(
        start = (start - pixels / pixelsPerSecond).coerceIn(
            0.0, (duration - visibleSeconds * 0.2).coerceAtLeast(0.0),
        ),
    )

    fun follow(playhead: Double): TabletViewport = when {
        playhead < start -> copy(start = playhead.coerceAtLeast(0.0))
        playhead > start + visibleSeconds -> copy(start = (playhead - visibleSeconds * 0.8).coerceAtLeast(0.0))
        else -> this
    }

    fun zoom(request: TabletZoom, duration: Double, density: Float): TabletViewport {
        val proposed = when (request) {
            TabletZoom.In -> pixelsPerSecond * 1.35f
            TabletZoom.Out -> pixelsPerSecond / 1.35f
            TabletZoom.Fit -> (contentWidth - 16f * density) / duration.coerceAtLeast(1.0).toFloat()
        }
        return copy(
            start = if (request == TabletZoom.Fit) 0.0 else start,
            pixelsPerSecond = tabletZoomScale(proposed, density),
        )
    }
}

/** The native playback clock stores whole microseconds (truncating, not rounding).
 * Add back at most one tick before quantizing the clock to a displayed or adjacent frame.
 * Without this, 1/24 s reads back as .041666 s: the counter shows frame zero and
 * repeatedly stepping forward targets frame one forever. */
internal object TabletFrameClock {
    private const val TICK = 1.0 / 1_000_000

    fun displayTime(seconds: Double) = seconds + TICK

    fun step(seconds: Double, fps: Double, forward: Boolean): Double {
        if (!fps.isFinite() || fps < 1.0) return seconds
        val frame = if (forward) kotlin.math.floor(displayTime(seconds) * fps) + 1
        else kotlin.math.ceil((seconds - TICK) * fps) - 1
        return (frame / fps).coerceAtLeast(0.0)
    }
}
