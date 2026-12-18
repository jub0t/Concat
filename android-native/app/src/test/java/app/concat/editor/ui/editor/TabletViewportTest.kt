// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.editor

import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class TabletViewportTest {
    private val viewport = TabletViewport(start = 5.0, pixelsPerSecond = 32f, gutter = 96f, width = 736f)

    @Test
    fun rulerMapsBothWaysAfterPanning() {
        val shifted = viewport.pan(-96f, duration = 40.0)
        assertEquals(8.0, shifted.start, 0.001)
        assertEquals(96f, shifted.xAt(8.0), 0.001f)
        assertEquals(13.0, shifted.timeAt(256f), 0.001)
        assertEquals(256f, shifted.xAt(shifted.timeAt(256f)), 0.001f)
    }

    @Test
    fun panClampsToProjectAndRetainsEndContext() {
        assertEquals(0.0, viewport.pan(2000f, 40.0).start, 0.001)
        assertEquals(36.0, viewport.pan(-2000f, 40.0).start, 0.001)
        assertEquals(0.0, viewport.pan(-2000f, 1.0).start, 0.001)
    }

    @Test
    fun fitUsesOnlyContentWidthAndReturnsToZero() {
        val fit = viewport.zoom(TabletZoom.Fit, duration = 120.0, density = 1f)
        assertEquals(96f, fit.xAt(0.0), 0.001f)
        assertEquals(720f, fit.xAt(120.0), 0.001f)
        assertTrue(viewport.copy(width = 1f).zoom(TabletZoom.Fit, duration = 0.0, density = 1f).pixelsPerSecond > 0f)
    }

    @Test
    fun zoomStepsAreReversibleAndFollowDoesNotMoveVisiblePlayhead() {
        val zoomed = viewport.zoom(TabletZoom.In, duration = 40.0, density = 1f)
        assertTrue(zoomed.pixelsPerSecond > viewport.pixelsPerSecond)
        val restored = zoomed.zoom(TabletZoom.Out, duration = 40.0, density = 1f)
        assertEquals(viewport.pixelsPerSecond, restored.pixelsPerSecond, 0.001f)
        assertEquals(5.0, restored.follow(10.0).start, 0.001)
        assertEquals(14.0, restored.follow(30.0).start, 0.001)
        assertEquals(1.0, restored.follow(1.0).start, 0.001)
    }

    @Test
    fun smallPinchRemainsSmallAfterFittingALongMovie() {
        val fit = viewport.zoom(TabletZoom.Fit, duration = 7200.0, density = 1f)
        assertEquals(624f / 7200f, fit.pixelsPerSecond, 1e-6f)
        val pinched = tabletZoomScale(fit.pixelsPerSecond * 1.02f, density = 1f)
        assertEquals(fit.pixelsPerSecond * 1.02f, pinched, 1e-6f)
        assertEquals(0.02f, tabletZoomScale(0.001f, density = 2f), 1e-6f)
        assertEquals(1200f, tabletZoomScale(3000f, density = 2f), 1e-6f)
    }

    @Test
    fun steppingAdvancesPastMicrosecondTruncationAtNativeFrameRates() {
        for (fps in listOf(24.0, 25.0, 30000.0 / 1001.0, 60.0)) {
            for (frame in 1..120) {
                val nativeTime = kotlin.math.floor(frame.toDouble() / fps * 1_000_000) / 1_000_000
                assertEquals(frame.toDouble(), kotlin.math.floor(TabletFrameClock.displayTime(nativeTime) * fps), 0.0)
                assertEquals((frame + 1) / fps, TabletFrameClock.step(nativeTime, fps, true), 1e-10)
                assertEquals((frame - 1) / fps, TabletFrameClock.step(nativeTime, fps, false), 1e-10)
            }
            assertEquals(0.0, TabletFrameClock.step(0.0, fps, false), 0.0)
            assertEquals(1.0 / fps, TabletFrameClock.step(.5 / fps, fps, true), 1e-10)
            assertEquals(0.0, TabletFrameClock.step(.5 / fps, fps, false), 0.0)
        }
    }

    @Test
    fun splitButtonAndRazorRequireStrictEngineMargins() {
        val start = 2.0
        val end = 4.0
        assertFalse(canSplitTabletClip(start, end, start))
        assertFalse(canSplitTabletClip(start, end, start + 1.0 / 60.0))
        assertFalse(canSplitTabletClip(start, end, end - 1.0 / 60.0))
        assertTrue(canSplitTabletClip(start, end, 3.0))
    }

    @Test
    fun failedPickerItemDoesNotHideEarlierSuccessfulImport() {
        val imported = mutableListOf<String>()
        val failed = mutableListOf<Exception>()
        val latest = runBlocking {
            importBinItems(listOf("video", "no-access"), { name ->
                if (name == "no-access") throw IOException("Permission was revoked")
                imported.add(name)
                imported.toList()
            }, { failed.add(it) })
        }
        assertEquals(listOf("video"), latest)
        assertEquals("Permission was revoked", failed.single().message)
        assertThrows(CancellationException::class.java) {
            runBlocking {
                importBinItems(listOf("canceled"), { throw CancellationException() }, { error("cancellation was swallowed") })
            }
        }
    }
}
