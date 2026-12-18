// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.editor

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.concat.editor.R
import app.concat.editor.api.Clip
import app.concat.editor.api.ClipKind
import app.concat.editor.api.ProjectView
import app.concat.editor.ui.components.ConcatIcon
import app.concat.editor.ui.components.IconAction
import app.concat.editor.ui.icons.ConcatIcons
import app.concat.editor.ui.settings.QuickActionsAlignment
import app.concat.editor.ui.theme.ConcatColors as C
import app.concat.editor.ui.theme.ConcatType as Type
import app.concat.editor.ui.timecode
import java.text.DecimalFormat
import java.text.NumberFormat
import java.text.ParsePosition

// Violet accent variant of the desktop dark palette (ui/theme/dark.slint).
internal val TabletAccent = Color(0xFFB394FF)
private val field = Color(0xFF323235)
private val corners = RoundedCornerShape(8.dp)

@Composable
private fun Caption(text: String, modifier: Modifier = Modifier, color: Color = C.fgMuted) {
    Text(text, modifier, style = Type.label, color = color, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

@Composable
internal fun TabletTitle(
    view: ProjectView?, onBack: () -> Unit, onRename: () -> Unit, onExport: () -> Unit,
    onUndo: () -> Unit, onRedo: () -> Unit, onFull: () -> Unit, onAspect: () -> Unit,
) {
    var menu by remember { mutableStateOf<Int?>(null) }
    Row(Modifier.fillMaxWidth().height(48.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        IconAction(ConcatIcons.ChevronLeft, stringResource(R.string.phoneEditor_saveAndClose), onBack, size = 17.dp, box = 48.dp)
        for (id in listOf(R.string.titleBar_file, R.string.titleBar_edit, R.string.titleBar_view)) {
            Box {
                Box(Modifier.height(48.dp).clickable(role = Role.Button) { menu = id }.padding(horizontal = 12.dp), contentAlignment = Alignment.Center) {
                    Caption(stringResource(id))
                }
                DropdownMenu(menu == id, { menu = null }) {
                    val rows = when (id) {
                        R.string.titleBar_file -> listOf(Triple(R.string.phoneCommon_rename, view != null, onRename), Triple(R.string.common_export, view?.clips?.isNotEmpty() == true, onExport), Triple(R.string.phoneEditor_saveAndClose, true, onBack))
                        R.string.titleBar_edit -> listOf(Triple(R.string.studio_undo, view?.canUndo == true, onUndo), Triple(R.string.studio_redo, view?.canRedo == true, onRedo))
                        else -> listOf(Triple(R.string.previewPane_fullScreen, true, onFull), Triple(R.string.phoneEditor_aspect, view != null, onAspect))
                    }
                    for ((label, enabled, act) in rows) DropdownMenuItem(text = { Text(stringResource(label)) }, enabled = enabled, onClick = { menu = null; act() })
                }
            }
        }
        Box(Modifier.weight(1f).height(48.dp).clickable(onClickLabel = stringResource(R.string.phoneCommon_rename), onClick = onRename), contentAlignment = Alignment.Center) {
            Caption(view?.name.orEmpty(), color = C.fg)
        }
        val enabled = view?.clips?.isNotEmpty() == true
        Row(Modifier.height(48.dp).clickable(enabled, role = Role.Button, onClick = onExport).padding(vertical = 8.dp)
            .background(if (enabled) TabletAccent else C.raised, RoundedCornerShape(6.dp)).padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
            ConcatIcon(ConcatIcons.Export, size = 15.dp, tint = if (enabled) C.page else C.fgDim)
            Caption(stringResource(R.string.common_export), color = if (enabled) C.page else C.fgDim)
        }
    }
}

/** The landscape seats reproduce the screenshot. In portrait the monitor gets the entire width,
 * with the two scrollable side panes immediately below instead of shrinking the canvas. */
@Composable
internal fun TabletSeats(
    portrait: Boolean, wide: Boolean, modifier: Modifier,
    library: @Composable () -> Unit, monitor: @Composable () -> Unit, inspector: @Composable () -> Unit,
) {
    // Move the same content between seats on rotation: preserve the selected bin tab,
    // scroll position, inspector tab, and live preview surface instead of replacing all three.
    val currentLibrary by rememberUpdatedState(library)
    val currentMonitor by rememberUpdatedState(monitor)
    val currentInspector by rememberUpdatedState(inspector)
    val bin = remember { movableContentOf { currentLibrary() } }
    val player = remember { movableContentOf { currentMonitor() } }
    val properties = remember { movableContentOf { currentInspector() } }
    val pane = Modifier.fillMaxSize().clip(corners).background(C.panel)
    if (portrait) Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Box(pane.weight(1.15f)) { player() }
        Row(Modifier.fillMaxWidth().weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Box(pane.weight(1.08f)) { bin() }; Box(pane.weight(1f)) { properties() }
        }
    } else Row(modifier, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        if (wide) {
            Box(pane.weight(.31f)) { bin() }; Box(pane.weight(.46f)) { player() }; Box(pane.weight(.23f)) { properties() }
        } else {
            var details by rememberSaveable { mutableStateOf(false) }
            Column(pane.weight(.40f)) {
                Tabs(listOf(R.string.common_media, R.string.configPane_details), if (details) 1 else 0) { details = it == 1 }
                if (details) properties() else bin()
            }
            Box(pane.weight(.60f)) { player() }
        }
    }
}

@Composable
internal fun TabletMonitor(ui: EditorUi, model: EditorViewModel, onFull: () -> Unit, image: @Composable () -> Unit) {
    val view = ui.view
    val fps = view?.fps ?: 30.0
    val duration = view?.duration ?: 0.0
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().height(38.dp).padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Caption(stringResource(R.string.common_preview), Modifier.weight(1f), C.fg)
            if (view != null) Caption("${view.width} × ${view.height} · ${rate(view.fps)} fps")
        }
        Box(Modifier.fillMaxWidth().weight(1f).background(C.well).padding(8.dp), contentAlignment = Alignment.Center) { image() }
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val compact = maxWidth < 480.dp
            Column {
                if (compact) Caption(timecode(TabletFrameClock.displayTime(ui.position), fps) + " / " + timecode(TabletFrameClock.displayTime(duration), fps), Modifier.padding(start = 12.dp, top = 4.dp))
                Row(Modifier.fillMaxWidth().height(48.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center) {
                    if (!compact) Caption(timecode(TabletFrameClock.displayTime(ui.position), fps) + " / " + timecode(TabletFrameClock.displayTime(duration), fps), Modifier.weight(1f).padding(start = 8.dp))
                    fun step(forward: Boolean) {
                        model.scrubTo(TabletFrameClock.step(ui.position, fps, forward))
                    }
                    val all = duration > 0
                    IconAction(ConcatIcons.SkipBack, stringResource(R.string.common_goToStart), { model.scrubTo(0.0) }, enabled = all, box = 48.dp, size = 16.dp)
                    IconAction(ConcatIcons.StepBack, stringResource(R.string.previewPane_previousFrame), { step(false) }, enabled = all, box = 48.dp, size = 16.dp)
                    IconAction(if (ui.playing) ConcatIcons.Pause else ConcatIcons.Play, stringResource(if (ui.playing) R.string.previewPane_pause else R.string.previewPane_play), model::togglePlay, enabled = all, tint = TabletAccent, box = 48.dp, size = 19.dp)
                    IconAction(ConcatIcons.StepForward, stringResource(R.string.previewPane_nextFrame), { step(true) }, enabled = all, box = 48.dp, size = 16.dp)
                    IconAction(ConcatIcons.SkipForward, stringResource(R.string.common_goToEnd), { model.scrubTo(duration) }, enabled = all, box = 48.dp, size = 16.dp)
                    if (!compact) Spacer(Modifier.weight(.25f))
                    IconAction(ConcatIcons.Maximize, stringResource(R.string.previewPane_fullScreen), onFull, box = 48.dp, size = 15.dp)
                }
            }
        }
    }
}

private fun rate(n: Double) = if (n % 1 == 0.0) n.toInt().toString() else "%.2f".format(n)

@Composable
private fun Tabs(ids: List<Int>, active: Int, select: (Int) -> Unit) {
    Row(Modifier.fillMaxWidth().selectableGroup().padding(horizontal = 5.dp), verticalAlignment = Alignment.CenterVertically) {
        for ((i, id) in ids.withIndex()) Box(Modifier.weight(1f).height(48.dp)
            .selectable(selected = i == active, role = Role.Tab, onClick = { select(i) }).padding(vertical = 9.dp)
            .clip(RoundedCornerShape(5.dp)).background(if (active == i) field else C.well),
            contentAlignment = Alignment.Center) { Caption(stringResource(id), color = if (active == i) C.fg else C.fgMuted) }
    }
    Spacer(Modifier.fillMaxWidth().height(1.dp).background(C.line))
}

@Composable
private fun Heading(@StringRes label: Int) {
    Caption(stringResource(label), Modifier.padding(start = 10.dp, top = 12.dp, bottom = 5.dp), C.fg)
}

/** Read-only and editable values share the inspector's aligned field column. */
@Composable
private fun Field(@StringRes label: Int, value: String, action: (() -> Unit)? = null) {
    val modifier = if (action == null) Modifier.heightIn(min = 32.dp) else Modifier.heightIn(min = 48.dp).clickable(role = Role.Button, onClick = action)
    Row(Modifier.fillMaxWidth().then(modifier).padding(horizontal = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        Caption(stringResource(label), Modifier.weight(1f))
        Caption(value, Modifier.weight(1.05f).background(if (action == null) Color.Transparent else field, RoundedCornerShape(4.dp)).padding(6.dp), C.fg)
    }
}

@Composable
private fun NumberField(@StringRes label: Int, value: Double, unit: String, range: ClosedFloatingPointRange<Double>, apply: (Double) -> Unit) {
    val locale = LocalConfiguration.current.locales[0]
    val format = remember(locale) { (NumberFormat.getNumberInstance(locale) as DecimalFormat).apply { isGroupingUsed = false; maximumFractionDigits = 3 } }
    var open by remember { mutableStateOf(false) }
    Field(label, format.format(value) + unit) { open = true }
    if (open) {
        var input by remember { mutableStateOf(format.format(value)) }
        val end = ParsePosition(0)
        val n = format.parse(input.trim(), end)?.toDouble()?.takeIf { it.isFinite() && it in range && end.index == input.trim().length }
        AlertDialog(onDismissRequest = { open = false }, title = { Text(stringResource(label)) },
            text = { OutlinedTextField(input, { input = it }, label = { Text("${format.format(range.start)}…${format.format(range.endInclusive)} $unit") },
                singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = if (range.start < 0) KeyboardType.Text else KeyboardType.Decimal)) },
            confirmButton = { TextButton(enabled = n != null, onClick = { n?.let(apply); open = false }) { Text(stringResource(R.string.common_apply)) } },
            dismissButton = { TextButton(onClick = { open = false }) { Text(stringResource(R.string.common_cancel)) } })
    }
}

@Composable
internal fun TabletInspector(
    view: ProjectView?, selected: Clip?, model: EditorViewModel, tools: List<Tool>,
    onAspect: () -> Unit, onName: () -> Unit, onBackground: () -> Unit, onCover: () -> Unit, onText: () -> Unit, onEffects: () -> Unit,
) {
    key(selected?.id) {
        var tab by rememberSaveable { mutableIntStateOf(0) }
        Column {
            if (selected == null) Heading(R.string.configPane_details) else Tabs(listOf(when (selected.kind) {
                ClipKind.Text -> R.string.common_text
                ClipKind.Video, ClipKind.Image -> R.string.common_video
                ClipKind.Audio -> R.string.common_audio
                else -> R.string.configPane_basic
            }, R.string.common_effects), tab) { tab = it }
            Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(bottom = 8.dp)) {
                if (selected == null && view != null) {
                    Heading(R.string.configPane_project)
                    Field(R.string.common_name, view.name, onName)
                    Field(R.string.export_resolution, "${view.width} × ${view.height}", onAspect)
                    Field(R.string.common_frameRate, rate(view.fps))
                    Field(R.string.common_duration, timecode(view.duration, view.fps))
                    Heading(R.string.configPane_contents)
                    Field(R.string.configPane_tracks, view.tracks.size.toString())
                    Field(R.string.configPane_clips, view.clips.size.toString())
                    Field(R.string.clipInspector_background, stringResource(R.string.titleBar_edit), onBackground)
                    Field(R.string.phoneCover_title, stringResource(R.string.titleBar_edit), onCover)
                } else if (selected != null && tab == 0) {
                    val c = selected
                    if (c.kind == ClipKind.Text) {
                        Heading(R.string.textPanel_typography)
                        Field(R.string.textPanel_content, c.text?.optString("content").orEmpty(), onText)
                        val style = c.text
                        val size = style?.optDouble("fontSize", .07) ?: .07
                        NumberField(R.string.common_size, size * 100, "%", 1.0..50.0) {
                            model.saveText(c.id, style?.optString("content") ?: c.name, it / 100, style?.optString("color", "#ffffff") ?: "#ffffff")
                        }
                        Field(R.string.common_color, style?.optString("color", "#ffffff") ?: "#ffffff", onText)
                    }
                    if (c.placeable) {
                        Heading(R.string.clipInspector_transform)
                        NumberField(R.string.common_scale, c.scale * 100, "%", 5.0..800.0) { model.setTransform(c.id, it / 100, c.offsetX, c.offsetY, c.rotation) }
                        NumberField(R.string.common_positionX, c.offsetX * 100, "%", -200.0..200.0) { model.setTransform(c.id, c.scale, it / 100, c.offsetY, c.rotation) }
                        NumberField(R.string.common_positionY, c.offsetY * 100, "%", -200.0..200.0) { model.setTransform(c.id, c.scale, c.offsetX, it / 100, c.rotation) }
                        NumberField(R.string.common_rotation, c.rotation, "°", -360.0..360.0) { model.setTransform(c.id, c.scale, c.offsetX, c.offsetY, it) }
                        NumberField(R.string.common_opacity, c.opacity * 100, "%", 0.0..100.0) { model.setOpacity(it / 100) }
                    }
                    if (c.kind.hasSound) {
                        Heading(R.string.common_audio)
                        NumberField(R.string.phoneCommon_volume, c.volume * 100, "%", 0.0..200.0) { model.setVolume(it / 100) }
                    }
                    Heading(R.string.titleBar_edit)
                    for (tool in tools.filter { it.label.isNotEmpty() }) InspectorAction(tool)
                } else if (selected != null) {
                    Heading(R.string.common_effects)
                    for (effect in selected.videoEffects + selected.filters) Caption(effect.id, Modifier.padding(10.dp))
                    InspectorAction(Tool(ConcatIcons.Sliders, stringResource(R.string.common_adjust), onClick = onEffects))
                }
            }
        }
    }
}

@Composable
private fun InspectorAction(tool: Tool) {
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(tool.enabled, role = Role.Button, onClick = tool.onClick)
        .padding(horizontal = 10.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(9.dp)) {
        val color = if (!tool.enabled) C.fgDim else if (tool.active) TabletAccent else C.fg
        ConcatIcon(tool.icon, size = 16.dp, tint = color)
        Caption(tool.label, color = color)
    }
}

@Composable
internal fun TabletTimelineHeader(view: ProjectView?, tools: List<Tool>, alignment: QuickActionsAlignment) {
    Row(Modifier.fillMaxWidth().height(48.dp).background(C.well).padding(horizontal = 5.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Caption(view?.timelineName?.takeIf { it.isNotBlank() } ?: stringResource(R.string.configPane_timeline), Modifier.widthIn(max = 180.dp).background(C.raised, RoundedCornerShape(5.dp)).padding(horizontal = 10.dp, vertical = 6.dp), C.fg)
        if (alignment != QuickActionsAlignment.Off) Box(Modifier.weight(1f), contentAlignment = when (alignment) {
            QuickActionsAlignment.Left -> AbsoluteAlignment.CenterLeft
            QuickActionsAlignment.Right -> AbsoluteAlignment.CenterRight
            else -> Alignment.Center
        }) {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for (tool in tools) IconAction(tool.icon, tool.label, tool.onClick, enabled = tool.enabled, tint = if (tool.active) TabletAccent else C.fgMuted, box = 48.dp, size = 17.dp)
            }
        }
    }
}
