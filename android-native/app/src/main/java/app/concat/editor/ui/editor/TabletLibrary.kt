// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.editor

import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.concat.editor.R
import app.concat.editor.api.ClipKind
import app.concat.editor.api.MediaItem
import app.concat.editor.api.ProjectView
import app.concat.editor.media.MediaCache
import app.concat.editor.media.StripKey
import app.concat.editor.ui.components.ConcatIcon
import app.concat.editor.ui.icons.ConcatIcons
import app.concat.editor.ui.secondsLabel
import app.concat.editor.ui.theme.ConcatColors
import app.concat.editor.ui.theme.ConcatType

private enum class LibraryTab(@StringRes val label: Int, val icon: ImageVector, val shelf: Shelf? = null) {
    Media(R.string.common_media, ConcatIcons.Film),
    Text(R.string.common_text, ConcatIcons.TextMark),
    Transitions(R.string.mediaPane_transitions, ConcatIcons.Transition, Shelf.Transitions),
    Effects(R.string.common_effects, ConcatIcons.Sparkle, Shelf.Effects),
    Filters(R.string.mediaPane_filters, ConcatIcons.Filter, Shelf.Filters),
    Audio(R.string.common_audio, ConcatIcons.Music),
    Stickers(R.string.mediaPane_stickers, ConcatIcons.Sticker),
}

private enum class BinFilter(@StringRes val label: Int, val kind: String?) {
    All(R.string.mediaPane_allMedia, null),
    Video(R.string.common_video, "video"),
    Audio(R.string.common_audio, "audio"),
    Images(R.string.mediaPane_images, "image");
    fun matches(item: MediaItem) = kind == null || item.kind.equals(kind, ignoreCase = true)
}

@Composable
internal fun TabletLibrary(
    view: ProjectView?,
    media: MediaCache,
    projectPath: String,
    model: EditorViewModel,
    catalogue: CatalogueViewModel,
    onImport: () -> Unit,
    onImportAudio: () -> Unit,
    onText: () -> Unit,
    onCaptions: () -> Unit,
    onSpeech: () -> Unit,
    onTransitions: () -> Unit,
    onEffects: () -> Unit,
    onFilters: () -> Unit,
    onStickers: () -> Unit,
    onVoiceover: () -> Unit,
    onOverlay: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var tab by rememberSaveable(projectPath) { mutableStateOf(LibraryTab.Media) }
    var filter by rememberSaveable(projectPath) { mutableStateOf(BinFilter.All) }
    val shape = RoundedCornerShape(9.dp)
    Column(modifier.clip(shape).background(ConcatColors.panel)) {
        Row(
            Modifier.fillMaxWidth().background(ConcatColors.well).horizontalScroll(rememberScrollState())
                .selectableGroup().padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            LibraryTab.entries.forEach { entry ->
                val selected = entry == tab
                Column(
                    Modifier.clip(RoundedCornerShape(5.dp)).background(if (selected) ConcatColors.raised else Color.Transparent)
                        .selectable(selected, role = Role.Tab) { tab = entry }
                        .height(44.dp).widthIn(min = 46.dp).padding(horizontal = 5.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(3.dp, Alignment.CenterVertically),
                ) {
                    ConcatIcon(entry.icon, size = 15.dp, tint = if (selected) TabletAccent else ConcatColors.fgMuted)
                    Text(stringResource(entry.label), color = if (selected) ConcatColors.fg else ConcatColors.fgMuted, style = ConcatType.caption)
                }
            }
        }
        Spacer(Modifier.fillMaxWidth().height(1.dp).background(ConcatColors.line))
        when (tab) {
            LibraryTab.Media -> TabletBin(view?.media.orEmpty(), filter, { filter = it }, media,
                onImport, onOverlay, model::placeLibraryMedia)
            LibraryTab.Text -> LibraryActions {
                LibraryAction(ConcatIcons.Plus, R.string.phonePanels_addText, onText)
                LibraryAction(ConcatIcons.Rows, R.string.mediaPane_autoCaptions, onCaptions)
                LibraryAction(ConcatIcons.Waveform, R.string.speech_textToSpeech, onSpeech)
            }
            LibraryTab.Audio -> LibraryActions {
                LibraryAction(ConcatIcons.Import, R.string.sounds_sounds, onImportAudio)
                LibraryAction(ConcatIcons.Mic, R.string.voiceover_title, onVoiceover)
                LibraryAction(ConcatIcons.Waveform, R.string.speech_textToSpeech, onSpeech)
            }
            LibraryTab.Stickers -> LibraryActions { LibraryAction(ConcatIcons.Sticker, R.string.mediaPane_stickers, onStickers) }
            else -> {
                val browse = when (tab) {
                    LibraryTab.Transitions -> onTransitions
                    LibraryTab.Effects -> onEffects
                    else -> onFilters
                }
                val shelf = checkNotNull(tab.shelf)
                key(shelf) { TabletPackages(shelf, catalogue, model, browse) }
            }
        }
    }
}

@Composable
private fun TabletBin(
    items: List<MediaItem>,
    filter: BinFilter,
    onFilter: (BinFilter) -> Unit,
    media: MediaCache,
    onImport: () -> Unit,
    onOverlay: () -> Unit,
    onPlace: (String) -> Unit,
) {
    val visible = remember(items, filter) { items.filter(filter::matches) }
    Row(Modifier.fillMaxWidth()) {
        Column(
            Modifier.width(81.dp).fillMaxHeight().verticalScroll(rememberScrollState()).selectableGroup().padding(4.dp),
        ) {
            BinFilter.entries.forEach { category ->
                val selected = category == filter
                Column(
                    Modifier.fillMaxWidth().heightIn(min = 44.dp).clip(RoundedCornerShape(5.dp))
                        .background(if (selected) ConcatColors.raised else Color.Transparent)
                        .selectable(selected, role = Role.Tab) { onFilter(category) }.padding(horizontal = 5.dp),
                    verticalArrangement = Arrangement.Center,
                ) {
                    Text(stringResource(category.label), color = if (selected) ConcatColors.fg else ConcatColors.fgMuted, style = ConcatType.caption)
                    val count = items.count(category::matches)
                    if (count > 0) Text(count.toString(), color = ConcatColors.fgMuted, style = ConcatType.badge)
                }
            }
        }
        Spacer(Modifier.fillMaxHeight().width(1.dp).background(ConcatColors.line))
        Column(Modifier.weight(1f).padding(4.dp)) {
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                LibraryAction(ConcatIcons.Import, R.string.mediaPane_import, onImport)
                LibraryAction(ConcatIcons.Image, R.string.phoneEditor_overlay, onOverlay)
            }
            if (visible.isEmpty()) {
                Text(stringResource(R.string.mediaPane_nothingKindProject), Modifier.padding(8.dp), style = ConcatType.caption, color = ConcatColors.fgMuted)
            } else {
                LazyVerticalGrid(
                    columns = GridCells.Adaptive(62.dp),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    items(visible, key = { it.id }) { item -> MediaCard(item, media) { onPlace(item.id) } }
                }
            }
        }
    }
}

@Composable
private fun MediaCard(item: MediaItem, media: MediaCache, onPlace: () -> Unit) {
    val label = stringResource(R.string.phoneTimeline_addMedia)
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(5.dp)).clickable(onClickLabel = label, role = Role.Button, onClick = onPlace),
    ) {
        Box(
            Modifier.fillMaxWidth().aspectRatio(16f / 9).clip(RoundedCornerShape(4.dp)).background(ConcatColors.well),
            contentAlignment = Alignment.Center,
        ) {
            val picture = item.kind.equals("video", true) || item.kind.equals("image", true)
            val strip = if (picture && item.path.isNotBlank() && !item.placeholder) {
                // The cache is populated asynchronously, including after an import.
                media.version
                media.strip(StripKey(item.path, 0.0, 0.1, 1, 96))
            } else null
            if (strip != null) {
                Image(strip, contentDescription = null, modifier = Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            } else {
                val icon = when {
                    item.kind.equals("audio", true) -> ConcatIcons.Waveform
                    item.kind.equals("image", true) -> ConcatIcons.Image
                    else -> ConcatIcons.Film
                }
                ConcatIcon(icon, tint = ConcatColors.fgMuted, size = 17.dp)
            }
            item.duration?.takeIf { it.isFinite() && it > 0.0 }?.let { seconds ->
                Text(
                    secondsLabel(seconds), Modifier.align(Alignment.BottomEnd).padding(2.dp)
                        .background(Color.Black.copy(alpha = 0.75f), RoundedCornerShape(2.dp)).padding(horizontal = 3.dp),
                    color = Color.White, style = ConcatType.badge, maxLines = 1,
                )
            }
        }
        Text(item.name.ifBlank { item.path.substringAfterLast('/') }, color = ConcatColors.fgMuted, style = ConcatType.caption,
            maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun LibraryActions(content: @Composable () -> Unit) {
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(6.dp), verticalArrangement = Arrangement.spacedBy(5.dp)) { content() }
}

@Composable
private fun LibraryAction(icon: ImageVector, @StringRes label: Int, onClick: () -> Unit) {
    val shape = RoundedCornerShape(5.dp)
    Row(
        Modifier.height(44.dp).clip(shape).border(1.dp, ConcatColors.line, shape)
            .clickable(role = Role.Button, onClick = onClick).padding(horizontal = 7.dp),
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        ConcatIcon(icon, size = 14.dp, tint = ConcatColors.fgMuted)
        Text(stringResource(label), style = ConcatType.caption, color = ConcatColors.fg, maxLines = 1)
    }
}

@Composable
private fun TabletPackages(shelf: Shelf, catalogue: CatalogueViewModel, editor: EditorViewModel, onBrowse: () -> Unit) {
    val state by catalogue.ui.collectAsStateWithLifecycle()
    val editorUi by editor.ui.collectAsStateWithLifecycle()
    val clip = editorUi.view?.clip(editorUi.selected)
    val canApply = shelf == Shelf.Transitions || when (clip?.kind) {
        ClipKind.Audio -> shelf == Shelf.Effects
        ClipKind.Video, ClipKind.Image, ClipKind.Text, ClipKind.Shape -> true
        else -> false
    }
    val kinds = shelf.kinds(clip)
    val packages = remember(state.packages, kinds) { state.packages.filter { it.kind in kinds } }
    LaunchedEffect(catalogue) { catalogue.load() }
    Column(Modifier.fillMaxWidth().padding(6.dp)) {
        LibraryAction(ConcatIcons.Search, R.string.export_browse, onBrowse)
        val message = when {
            !state.loaded -> stringResource(R.string.phoneCommon_loading)
            state.error != null -> state.error
            !canApply -> stringResource(R.string.phoneCatalogue_selectToApply)
            else -> null
        }
        if (message != null) Text(message, Modifier.padding(vertical = 4.dp), style = ConcatType.caption, color = ConcatColors.fgMuted)
        LazyVerticalGrid(columns = GridCells.Adaptive(74.dp), horizontalArrangement = Arrangement.spacedBy(4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            items(packages, key = { it.id }) { pkg ->
                Box(
                    Modifier.heightIn(min = 44.dp).clip(RoundedCornerShape(5.dp)).background(ConcatColors.well)
                        .clickable(enabled = canApply, role = Role.Button) { editor.applyPackage(pkg.kind, pkg.id, pkg.name) }
                        .padding(5.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(pkg.name, color = if (canApply) ConcatColors.fg else ConcatColors.fgMuted,
                        style = ConcatType.caption, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
}
