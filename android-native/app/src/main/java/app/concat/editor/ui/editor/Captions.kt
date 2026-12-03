// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

package app.concat.editor.ui.editor

import android.app.Application
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.annotation.StringRes
import app.concat.editor.R
import androidx.compose.ui.res.stringResource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.concat.editor.api.CaptionSegment
import app.concat.editor.api.Clip
import app.concat.editor.api.JobTracker
import app.concat.editor.api.errorMessage
import app.concat.editor.api.wasCancelled
import app.concat.editor.concat
import app.concat.editor.ui.Palette
import app.concat.editor.ui.components.ToolPanel
import app.concat.editor.ui.theme.ConcatColors
import app.concat.editor.ui.timecode
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.json.JSONObject

/** The languages offered; null is "find it by ear". */
val CAPTION_LANGUAGES: List<Pair<String?, Int>> = listOf(
    null to R.string.common_auto, "en" to R.string.phoneCaptions_english, "es" to R.string.speech_spanish, "fr" to R.string.speech_french,
    "de" to R.string.phoneCaptions_german, "pt" to R.string.speech_portuguese, "it" to R.string.speech_italian, "nl" to R.string.phoneCaptions_dutch,
    "ar" to R.string.phoneCaptions_arabic, "hi" to R.string.speech_hindi, "ur" to R.string.phoneCaptions_urdu, "tr" to R.string.phoneCaptions_turkish,
    "ru" to R.string.phoneCaptions_russian, "ja" to R.string.speech_japanese, "ko" to R.string.phoneCaptions_korean, "zh" to R.string.speech_chinese,
)

enum class CaptionsStep { Setup, Hearing, Review }

/** The engine's caption styles (`captions.styles`), by id, with their names here. */
val CAPTION_STYLES: List<Pair<String, Int>> = listOf(
    "classic" to R.string.captionStyle_classic, "highlight" to R.string.captionStyle_highlight, "box" to R.string.captionStyle_box,
    "pop" to R.string.captionStyle_pop, "subtle" to R.string.captionStyle_subtle, "karaoke" to R.string.captionStyle_karaoke,
)

/** How heard words are cut into captions, by the engine's names. */
val CAPTION_SPLITS: List<Pair<String, Int>> = listOf(
    "short" to R.string.captions_splitShort, "twoLines" to R.string.captions_splitTwoLines, "oneWord" to R.string.captions_splitOneWord,
)

data class CaptionsUi(
    val step: CaptionsStep = CaptionsStep.Setup,
    val clipId: String? = null,
    val model: String? = null,
    val language: String? = null,
    val placement: String = "bottom",
    val size: String = "medium",
    val split: String = "short",
    val style: String = "classic",
    val stage: String = "",
    val fraction: Float = 0f,
    val segments: List<CaptionSegment> = emptyList(),
    val error: String? = null,
)

/**
 * Captions for one project: `captions.transcribe` as a job, its words
 * held for correcting, then `captions.place` through the editor, one undo
 * step. The job outlives the sheet: close it while hearing and open it
 * again to find it still going.
 */
class CaptionsViewModel(application: Application, private val path: String) : AndroidViewModel(application) {
    private val api = application.concat.api
    private val _ui = MutableStateFlow(CaptionsUi())
    val ui: StateFlow<CaptionsUi> = _ui
    private val tracker = JobTracker("captions", ::handle)

    init {
        viewModelScope.launch { api.rawEvents.collect { tracker.offer(it) } }
    }

    private fun handle(event: JSONObject) {
        when (event.optString("event")) {
            "captions.progress" -> _ui.update { it.copy(stage = event.optString("stage"), fraction = event.optDouble("fraction", 0.0).toFloat()) }
            "captions.done" -> {
                tracker.stop()
                val segments = CaptionSegment.list(event.optJSONArray("segments"))
                _ui.update {
                    it.copy(
                        step = if (segments.isEmpty()) CaptionsStep.Setup else CaptionsStep.Review,
                        segments = segments,
                        error = if (segments.isEmpty()) t(R.string.phoneCaptions_nothingSaid) else null,
                    )
                }
            }
            "captions.failed" -> {
                tracker.stop()
                _ui.update { it.copy(step = CaptionsStep.Setup, error = if (event.wasCancelled()) null else event.errorMessage(t(R.string.phoneJobs_didNotWork))) }
            }
        }
    }

    private fun t(@StringRes id: Int): String = getApplication<Application>().getString(id)

    fun chooseClip(id: String) = _ui.update { if (it.step == CaptionsStep.Setup) it.copy(clipId = id) else it }
    fun chooseModel(id: String) = _ui.update { it.copy(model = id) }
    fun chooseLanguage(code: String?) = _ui.update { it.copy(language = code) }
    fun choosePlacement(value: String) = _ui.update { it.copy(placement = value) }
    fun chooseSize(value: String) = _ui.update { it.copy(size = value) }
    fun chooseSplit(value: String) = _ui.update { it.copy(split = value) }
    fun chooseStyle(value: String) = _ui.update { it.copy(style = value) }
    fun dismissError() = _ui.update { it.copy(error = null) }

    fun transcribe() {
        val now = _ui.value
        val clip = now.clipId ?: return
        val model = now.model ?: return
        _ui.update { it.copy(step = CaptionsStep.Hearing, stage = "starting", fraction = 0f, error = null) }
        tracker.expect()
        viewModelScope.launch {
            try {
                tracker.start(api.captionsTranscribe(path, clip, model, now.language))
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                tracker.stop()
                _ui.update { it.copy(step = CaptionsStep.Setup, error = error.message ?: t(R.string.phoneCaptions_didNotStart)) }
            }
        }
    }

    fun cancel() {
        val job = tracker.job
        if (job == null) {
            tracker.stop()
            _ui.update { it.copy(step = CaptionsStep.Setup) }
            return
        }
        viewModelScope.launch {
            try {
                api.captionsCancel(job)
            } catch (error: Exception) {
                tracker.stop()
                _ui.update { it.copy(step = CaptionsStep.Setup) }
            }
        }
    }

    fun editSegment(index: Int, text: String) = _ui.update { ui ->
        ui.copy(segments = ui.segments.mapIndexed { i, segment -> if (i == index) segment.copy(text = text) else segment })
    }

    fun discard() = _ui.update { it.copy(step = CaptionsStep.Setup, segments = emptyList()) }

    /** The words, as corrected, over their clip as titles. */
    fun place(editor: EditorViewModel, done: () -> Unit) {
        val now = _ui.value
        val clip = now.clipId ?: return
        val segments = now.segments.filter { it.text.isNotBlank() }
        if (segments.isEmpty()) return
        editor.edit(t(R.string.captions_captions)) { api.captionsPlace(path, clip, segments, now.placement, now.size, now.split, now.style) }
        _ui.update { it.copy(step = CaptionsStep.Setup, segments = emptyList()) }
        done()
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CaptionsSheet(captions: CaptionsViewModel, editor: EditorViewModel, preferClip: String?, onDismiss: () -> Unit) {
    val ui by captions.ui.collectAsStateWithLifecycle()
    val editorUi by editor.ui.collectAsStateWithLifecycle()
    val store = editor.models
    val models by store.state.collectAsStateWithLifecycle()
    val view = editorUi.view
    val sound: List<Clip> = view?.clips?.filter { it.kind.hasSound } ?: emptyList()

    // A SubRip file, placed with the placement and size chosen here.
    val pickSubtitles = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            editor.importSubtitles(uri, ui.placement, ui.size)
            onDismiss()
        }
    }
    LaunchedEffect(Unit) { store.refresh() }
    LaunchedEffect(preferClip, sound.size) {
        val wanted = preferClip?.takeIf { id -> sound.any { it.id == id } } ?: ui.clipId?.takeIf { id -> sound.any { it.id == id } }
        (wanted ?: sound.firstOrNull()?.id)?.let(captions::chooseClip)
    }
    LaunchedEffect(models.info.transcribers) {
        if (ui.model == null || models.info.transcribers.none { it.id == ui.model && it.downloaded }) {
            models.info.transcribers.firstOrNull { it.downloaded }?.let { captions.chooseModel(it.id) }
        }
    }

    ToolPanel(stringResource(R.string.mediaPane_autoCaptions), onClose = onDismiss, scroll = false, padding = androidx.compose.foundation.layout.PaddingValues(0.dp)) {
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp).imePadding(),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            ui.error?.let { Text(it, color = ConcatColors.warn, fontSize = 12.sp) }
            when (ui.step) {
                CaptionsStep.Setup -> Column(
                    Modifier.heightIn(max = 520.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    if (sound.isEmpty()) {
                        SectionLabel(stringResource(R.string.phoneCaptions_noSound))
                    } else {
                        SectionLabel(stringResource(R.string.phoneCaptions_clip))
                        ChoiceChips(sound.map { it.id }, ui.clipId ?: "", { id ->
                            val clip = sound.first { it.id == id }
                            stringResource(R.string.phoneCaptions_clipAt, clip.name.ifBlank { clip.kind.name }.take(18), timecode(clip.start, view?.fps ?: 30.0))
                        }, captions::chooseClip)
                    }
                    SectionLabel(stringResource(R.string.phoneCaptions_speechModel))
                    ModelPicker(models.info.transcribers, ui.model, models.downloads, { captions.chooseModel(it.id) }, store::download)
                    val englishOnly = models.info.transcribers.firstOrNull { it.id == ui.model }?.englishOnly == true
                    if (!englishOnly) {
                        SectionLabel(stringResource(R.string.common_language))
                        ChoiceChips(CAPTION_LANGUAGES, CAPTION_LANGUAGES.first { it.first == ui.language }, { stringResource(it.second) }) {
                            captions.chooseLanguage(it.first)
                        }
                    }
                    SectionLabel(stringResource(R.string.textPanel_style))
                    ChoiceChips(CAPTION_STYLES, CAPTION_STYLES.first { it.first == ui.style }, { stringResource(it.second) }) { captions.chooseStyle(it.first) }
                    SectionLabel(stringResource(R.string.captions_wordsOnScreen))
                    ChoiceChips(CAPTION_SPLITS, CAPTION_SPLITS.first { it.first == ui.split }, { stringResource(it.second) }) { captions.chooseSplit(it.first) }
                    SectionLabel(stringResource(R.string.captions_placement))
                    ChoiceChips(listOf("top", "middle", "bottom"), ui.placement, { stringResource(when (it) { "top" -> R.string.common_top; "middle" -> R.string.phoneCaptions_middle; else -> R.string.common_bottom }) }, captions::choosePlacement)
                    SectionLabel(stringResource(R.string.common_size))
                    ChoiceChips(listOf("small", "medium", "large"), ui.size, { stringResource(when (it) { "small" -> R.string.common_small; "medium" -> R.string.common_medium; else -> R.string.common_large }) }, captions::chooseSize)
                    Button(
                        onClick = captions::transcribe,
                        enabled = ui.clipId != null && models.info.transcribers.any { it.id == ui.model && it.downloaded },
                        modifier = Modifier.fillMaxWidth(),
                    ) { Text(stringResource(R.string.phoneCaptions_transcribe)) }
                    OutlinedButton(
                        onClick = { pickSubtitles.launch(arrayOf("application/x-subrip", "text/*", "application/octet-stream")) },
                        modifier = Modifier.fillMaxWidth(),
                    ) { Text(stringResource(R.string.captions_importSrt)) }
                }
                CaptionsStep.Hearing -> {
                    JobProgress(ui.stage, ui.fraction)
                    SectionLabel(stringResource(R.string.phoneCaptions_carriesOn))
                    OutlinedButton(onClick = captions::cancel, modifier = Modifier.fillMaxWidth()) { Text(stringResource(R.string.common_cancel)) }
                }
                CaptionsStep.Review -> {
                    SectionLabel(if (ui.segments.size == 1) stringResource(R.string.phoneCaptions_oneLineHeard) else stringResource(R.string.phoneCaptions_linesHeard, ui.segments.size))
                    // Weighted: the list takes the room the panel has left, so Place
                    // and Discard below it are always on screen (#949).
                    LazyColumn(Modifier.fillMaxWidth().weight(1f, fill = false).heightIn(max = 380.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        itemsIndexed(ui.segments) { index, segment ->
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(
                                    timecode(segment.start, view?.fps ?: 30.0),
                                    color = Palette.muted,
                                    fontSize = 11.sp,
                                    modifier = Modifier.padding(end = 8.dp),
                                )
                                OutlinedTextField(
                                    value = segment.text,
                                    onValueChange = { captions.editSegment(index, it) },
                                    modifier = Modifier.weight(1f),
                                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                                    maxLines = 3,
                                )
                            }
                        }
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedButton(onClick = captions::discard, modifier = Modifier.weight(1f)) { Text(stringResource(R.string.phoneCaptions_discard)) }
                        Button(
                            onClick = { captions.place(editor, onDismiss) },
                            enabled = ui.segments.any { it.text.isNotBlank() },
                            modifier = Modifier.weight(1f),
                        ) { Text(stringResource(R.string.phoneCaptions_place)) }
                    }
                }
            }
            Spacer(Modifier.navigationBarsPadding().padding(bottom = 8.dp))
        }
    }
}
