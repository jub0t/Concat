// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.settings

import android.app.Application
import android.content.ClipData
import android.app.Activity
import android.content.Context
import android.content.Intent
import androidx.activity.compose.BackHandler
import app.concat.editor.R
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.stringArrayResource
import androidx.compose.foundation.clickable
import androidx.compose.foundation.background
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.Switch
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.FileProvider
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import app.concat.editor.BuildConfig
import app.concat.editor.api.ModelInfo
import app.concat.editor.api.VersionInfo
import app.concat.editor.concat
import app.concat.editor.models.sizeLabel
import app.concat.editor.ui.Palette
import app.concat.editor.ui.editor.ModelFacts
import app.concat.editor.ui.icons.ConcatIcons
import java.io.File
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

class SettingsViewModel(application: Application) : AndroidViewModel(application) {
    private val app = application.concat
    val models = app.models
    val fake get() = app.api.engine.isFake
    private val _version = MutableStateFlow<VersionInfo?>(null)
    val version: StateFlow<VersionInfo?> = _version

    fun load() {
        models.refresh()
        viewModelScope.launch {
            _version.value = try {
                app.api.version()
            } catch (_: Exception) {
                null
            }
        }
    }
}

/**
 * Settings: the speech models (download, delete) and what this build is.
 * There is no log to share: the API offers none, so the engine's lines go
 * to logcat only.
 */
@Composable
internal fun SettingsScreen(
    onBack: () -> Unit,
    tabletPrefs: TabletEditorPreferences?,
    onTabletPrefs: (TabletEditorPreferences) -> Unit,
    model: SettingsViewModel = viewModel(),
) {
    val models by model.models.state.collectAsStateWithLifecycle()
    val version by model.version.collectAsStateWithLifecycle()
    var deleting by remember { mutableStateOf<ModelInfo?>(null) }
    LaunchedEffect(Unit) { model.load() }
    BackHandler(onBack = onBack)

    Column(Modifier.fillMaxSize().background(Palette.background).safeDrawingPadding()) {
        Row(Modifier.fillMaxWidth().height(52.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = onBack) {
                Icon(ConcatIcons.ChevronLeft, contentDescription = stringResource(R.string.phoneCommon_back), tint = Palette.text)
            }
            Text(stringResource(R.string.common_settings), color = Palette.text, fontWeight = FontWeight.SemiBold, fontSize = 18.sp)
        }
        LazyColumn(
            Modifier.fillMaxSize().padding(horizontal = 16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            item { Heading(stringResource(R.string.settings_language)) }
            item { LanguageRow() }
            if (tabletPrefs != null) {
                item { Heading(stringResource(R.string.phoneSettings_tabletEditor)) }
                item { TabletEditorSettings(tabletPrefs, onTabletPrefs) }
            }
            item { Heading(stringResource(R.string.phoneSettings_captionsModels)) }
            items(models.info.transcribers, key = { "t-${it.id}" }) { info ->
                ModelRow(info, models.downloads[info.id]?.fraction, onDownload = { model.models.download(info) }, onDelete = { deleting = info })
            }
            item { Heading(stringResource(R.string.phoneSettings_readAloudModels)) }
            items(models.info.speech, key = { "s-${it.id}" }) { info ->
                ModelRow(info, models.downloads[info.id]?.fraction, onDownload = { model.models.download(info) }, onDelete = { deleting = info })
            }
            if (!models.loaded) item { Text(stringResource(R.string.phoneCommon_loading), color = Palette.muted, fontSize = 12.sp) }
            item { Heading(stringResource(R.string.settings_about)) }
            item {
                Column(
                    Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Palette.surface).padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    About(stringResource(R.string.phoneSettings_app), "${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})")
                    // What a bug report needs, kept off the screen: copied whole.
                    val context = LocalContext.current
                    var copied by remember { mutableStateOf(false) }
                    TextButton(onClick = {
                        val details = listOf(
                            "Concat ${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})",
                            "Engine ${version?.concat ?: "?"}, API ${version?.apiVersion ?: "?"}" + if (model.fake) ", in memory" else "",
                            "${android.os.Build.MANUFACTURER} ${android.os.Build.MODEL}, Android ${android.os.Build.VERSION.RELEASE} (API ${android.os.Build.VERSION.SDK_INT})",
                            "ABI ${android.os.Build.SUPPORTED_ABIS.firstOrNull() ?: "?"}",
                        ).joinToString("\n")
                        context.getSystemService(android.content.ClipboardManager::class.java)
                            .setPrimaryClip(ClipData.newPlainText("Concat", details))
                        copied = true
                    }) {
                        Text(stringResource(if (copied) R.string.phoneSettings_copied else R.string.phoneSettings_copyDetails))
                    }
                }
            }
            item {
                val context = LocalContext.current
                var noLog by remember { mutableStateOf(false) }
                OutlinedButton(onClick = { noLog = !shareLatestLog(context) }, modifier = Modifier.fillMaxWidth()) {
                    Text(stringResource(R.string.phoneSettings_shareLog))
                }
                if (noLog) Text(stringResource(R.string.phoneSettings_noLog), color = Palette.muted, fontSize = 12.sp)
            }
            item { Spacer(Modifier.height(24.dp)) }
        }
    }

    deleting?.let { info ->
        AlertDialog(
            onDismissRequest = { deleting = null },
            confirmButton = {
                TextButton(onClick = {
                    model.models.delete(info)
                    deleting = null
                }) { Text(stringResource(R.string.common_delete)) }
            },
            dismissButton = { TextButton(onClick = { deleting = null }) { Text(stringResource(R.string.phoneSettings_keep)) } },
            text = { Text(stringResource(R.string.phoneSettings_deleteModel, info.label, sizeLabel(info.sizeBytes))) },
        )
    }
    models.error?.let { message ->
        AlertDialog(
            onDismissRequest = model.models::dismissError,
            confirmButton = { TextButton(onClick = model.models::dismissError) { Text(stringResource(R.string.phoneCommon_ok)) } },
            text = { Text(message) },
        )
    }
}

@Composable
private fun TabletEditorSettings(prefs: TabletEditorPreferences, onChange: (TabletEditorPreferences) -> Unit) {
    val classicLabel = stringResource(R.string.phoneSettings_tabletClassic)
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Palette.surface).padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(classicLabel, color = Palette.text, fontSize = 14.sp)
                Text(stringResource(R.string.phoneSettings_tabletClassicHint), color = Palette.muted, fontSize = 12.sp)
            }
            Switch(
                checked = prefs.classic,
                onCheckedChange = { onChange(prefs.copy(classic = it)) },
                modifier = Modifier.semantics {
                    contentDescription = classicLabel
                },
            )
        }
        Text(stringResource(R.string.phoneSettings_tabletQuickActions), color = Palette.text, fontSize = 14.sp)
        Row(Modifier.fillMaxWidth().selectableGroup(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            for (option in QuickActionsAlignment.entries) {
                val label = stringResource(when (option) {
                    QuickActionsAlignment.Off -> R.string.settings_off
                    QuickActionsAlignment.Left -> R.string.common_left
                    QuickActionsAlignment.Center -> R.string.textPanel_center
                    QuickActionsAlignment.Right -> R.string.common_right
                })
                val selected = option == prefs.quickActions
                Box(
                    Modifier.weight(1f).heightIn(min = 48.dp).clip(RoundedCornerShape(8.dp))
                        .background(if (selected && !prefs.classic) Palette.background else Palette.surface)
                        .selectable(
                            selected = selected, enabled = !prefs.classic, role = Role.RadioButton,
                            onClick = { onChange(prefs.copy(quickActions = option)) },
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(label, color = if (selected && !prefs.classic) Palette.accent else Palette.muted, fontSize = 13.sp)
                }
            }
        }
    }
}

/** The app's language: the phone's own, or one of the 27 Concat speaks. */
@Composable
private fun LanguageRow() {
    val context = LocalContext.current
    val activity = context as? Activity ?: return
    val tags = stringArrayResource(R.array.concat_language_tags)
    val names = stringArrayResource(R.array.concat_language_names)
    val phone = stringResource(R.string.settings_phoneLanguage)
    var choosing by remember { mutableStateOf(false) }
    val picked = AppLanguage.picked(context)
    val shown = picked?.let { tag -> tags.indexOfFirst { it.equals(tag, ignoreCase = true) }.takeIf { it >= 0 }?.let { names[it] } } ?: phone
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Palette.surface)
            .clickable { choosing = true }.padding(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(shown, color = Palette.text, fontSize = 14.sp, modifier = Modifier.weight(1f))
        Icon(ConcatIcons.ChevronRight, contentDescription = null, tint = Palette.muted)
    }
    if (choosing) {
        AlertDialog(
            onDismissRequest = { choosing = false },
            confirmButton = {},
            title = { Text(stringResource(R.string.settings_language)) },
            text = {
                LazyColumn {
                    item { LanguageChoice(phone, picked == null) { choosing = false; AppLanguage.pick(activity, null) } }
                    items(tags.indices.toList()) { i ->
                        LanguageChoice(names[i], picked.equals(tags[i], ignoreCase = true)) {
                            choosing = false
                            AppLanguage.pick(activity, tags[i])
                        }
                    }
                }
            },
        )
    }
}

@Composable
private fun LanguageChoice(name: String, chosen: Boolean, onClick: () -> Unit) =
    Text(
        name,
        color = if (chosen) Palette.accent else Palette.text,
        fontSize = 15.sp,
        fontWeight = if (chosen) FontWeight.SemiBold else FontWeight.Normal,
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(vertical = 12.dp),
    )

@Composable
private fun Heading(text: String) =
    Text(text, color = Palette.muted, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 16.dp, bottom = 4.dp))

@Composable
private fun About(label: String, value: String) {
    Row {
        Text(label, color = Palette.muted, fontSize = 13.sp, modifier = Modifier.width(88.dp))
        Text(value, color = Palette.text, fontSize = 13.sp)
    }
}

@Composable
private fun ModelRow(info: ModelInfo, progress: Float?, onDownload: () -> Unit, onDelete: () -> Unit) {
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Palette.surface).padding(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(info.label, color = Palette.text, fontWeight = FontWeight.Medium)
                ModelFacts(info)
            }
            when {
                progress != null -> Text("${(progress * 100).toInt()}%", color = Palette.accent, fontSize = 12.sp)
                info.downloaded && info.sizeBytes > 0 -> OutlinedButton(onClick = onDelete) { Text(stringResource(R.string.common_delete)) }
                info.downloaded -> Text(stringResource(R.string.phoneSettings_ready), color = Palette.muted, fontSize = 12.sp)
                else -> OutlinedButton(onClick = onDownload) { Text(stringResource(R.string.settings_download)) }
            }
        }
        if (progress != null) {
            Spacer(Modifier.height(8.dp))
            LinearProgressIndicator(progress = { progress }, modifier = Modifier.fillMaxWidth())
        }
    }
}

/**
 * Hands this run's log - the newest file in the engine's log folder - to
 * the share sheet, for a bug report. False when there is none.
 */
private fun shareLatestLog(context: Context): Boolean {
    val folder = File(context.filesDir, "app.concat.editor/logs")
    val newest = folder.listFiles { file -> file.isFile && file.name.endsWith(".log") }
        ?.maxByOrNull { it.lastModified() }
        ?: return false
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", newest)
    val send = Intent(Intent.ACTION_SEND)
        .setType("text/plain")
        .putExtra(Intent.EXTRA_STREAM, uri)
        .putExtra(Intent.EXTRA_SUBJECT, context.getString(R.string.phoneSettings_logSubject, newest.name))
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    // The chooser reads the file too, for its preview; the grant reaches
    // it through the clip.
    send.clipData = ClipData.newRawUri(newest.name, uri)
    context.startActivity(Intent.createChooser(send, context.getString(R.string.phoneSettings_shareLog)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    return true
}
