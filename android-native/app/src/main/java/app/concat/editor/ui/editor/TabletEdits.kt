// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.editor

import kotlinx.coroutines.CancellationException

/** Matches the document engine's strict 1/60s margin on both sides. */
internal fun canSplitTabletClip(start: Double, end: Double, at: Double) =
    at > start + 1.0 / 60.0 && at < end - 1.0 / 60.0

/** Keep the last successful view even if a later Android picker item is unreadable. */
internal suspend fun <T, V> importBinItems(
    items: Iterable<T>,
    importOne: suspend (T) -> V,
    onFailure: (Exception) -> Unit,
): V? {
    var latest: V? = null
    for (item in items) {
        try {
            latest = importOne(item)
        } catch (canceled: CancellationException) {
            throw canceled
        } catch (error: Exception) {
            onFailure(error)
        }
    }
    return latest
}
