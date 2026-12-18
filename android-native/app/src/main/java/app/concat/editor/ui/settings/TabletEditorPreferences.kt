// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.settings

import android.content.Context

internal enum class QuickActionsAlignment { Off, Left, Center, Right }

internal data class TabletEditorPreferences(
    val classic: Boolean = false,
    val quickActions: QuickActionsAlignment = QuickActionsAlignment.Center,
) {
    fun write(context: Context) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putBoolean(CLASSIC, classic)
            .putString(QUICK_ACTIONS, quickActions.name)
            .apply()
    }

    companion object {
        private const val FILE = "app.concat.editor.tablet"
        private const val CLASSIC = "classic"
        private const val QUICK_ACTIONS = "quickActions"

        fun read(context: Context): TabletEditorPreferences {
            val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
            val alignment = prefs.getString(QUICK_ACTIONS, null)
            return TabletEditorPreferences(
                classic = prefs.getBoolean(CLASSIC, false),
                quickActions = QuickActionsAlignment.entries.firstOrNull { it.name == alignment }
                    ?: QuickActionsAlignment.Center,
            )
        }
    }
}
