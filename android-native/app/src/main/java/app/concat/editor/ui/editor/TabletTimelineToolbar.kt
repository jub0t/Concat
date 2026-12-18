// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.editor

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.unit.dp
import app.concat.editor.R
import app.concat.editor.ui.components.IconAction
import app.concat.editor.ui.icons.ConcatIcons
import app.concat.editor.ui.theme.ConcatColors

/** One editor's viewport controls, not part of the project document. */
class TabletTimelineControls {
    internal var razor by mutableStateOf(false)
    internal var snapping by mutableStateOf(true)
    internal var zoom by mutableStateOf<TabletZoom?>(null)
}

@Composable
internal fun TabletTimelineToolbar(
    controls: TabletTimelineControls,
    canUndo: Boolean,
    canRedo: Boolean,
    canSplit: Boolean,
    canDelete: Boolean,
    onAdd: () -> Unit,
    onUndo: () -> Unit,
    onRedo: () -> Unit,
    onSplit: () -> Unit,
    onDelete: () -> Unit,
    onText: () -> Unit,
    onAudio: () -> Unit,
) {
    BoxWithConstraints(Modifier.fillMaxWidth().height(48.dp).background(ConcatColors.launchPanel)) {
        val room = maxWidth
        Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
            IconAction(ConcatIcons.Plus, stringResource(R.string.tray_addTrack), onAdd, box = 48.dp, size = 17.dp)
            ToolbarSeparator()
            IconAction(ConcatIcons.Undo, stringResource(R.string.studio_undo), onUndo, enabled = canUndo, box = 48.dp, size = 17.dp)
            IconAction(ConcatIcons.Redo, stringResource(R.string.studio_redo), onRedo, enabled = canRedo, box = 48.dp, size = 17.dp)
            ToolbarSeparator()
            IconAction(ConcatIcons.Split, stringResource(R.string.studio_splitAtPlayhead), onSplit, enabled = canSplit, box = 48.dp, size = 17.dp)
            IconAction(ConcatIcons.Razor, stringResource(R.string.shortcuts_splitTool), { controls.razor = !controls.razor },
                modifier = Modifier.semantics { toggleableState = ToggleableState(controls.razor) },
                box = 48.dp, size = 17.dp, tint = if (controls.razor) TabletAccent else ConcatColors.fg)
            IconAction(ConcatIcons.Trash, stringResource(R.string.tray_deleteSelected), onDelete, enabled = canDelete, box = 48.dp, size = 17.dp)
            ToolbarSeparator()
            IconAction(ConcatIcons.Magnet, stringResource(R.string.common_snapToEdges), { controls.snapping = !controls.snapping },
                modifier = Modifier.semantics { toggleableState = ToggleableState(controls.snapping) },
                box = 48.dp, size = 17.dp, tint = if (controls.snapping) TabletAccent else ConcatColors.fg)
            IconAction(ConcatIcons.TextMark, stringResource(R.string.phonePanels_addText), onText, box = 48.dp, size = 17.dp)
            IconAction(ConcatIcons.Music, stringResource(R.string.common_audio), onAudio, box = 48.dp, size = 17.dp)
            Spacer(Modifier.width((room - 580.dp).coerceAtLeast(0.dp)))
            ToolbarSeparator()
            IconAction(ConcatIcons.Fit, stringResource(R.string.tray_zoomToFit), { controls.zoom = TabletZoom.Fit }, box = 48.dp, size = 17.dp)
            IconAction(ConcatIcons.Minus, stringResource(R.string.common_zoomOut), { controls.zoom = TabletZoom.Out }, box = 48.dp, size = 17.dp)
            IconAction(ConcatIcons.Plus, stringResource(R.string.common_zoomIn), { controls.zoom = TabletZoom.In }, box = 48.dp, size = 17.dp)
        }
    }
}

@Composable
private fun ToolbarSeparator() {
    Box(Modifier.width(1.dp).height(17.dp).background(ConcatColors.line))
}
