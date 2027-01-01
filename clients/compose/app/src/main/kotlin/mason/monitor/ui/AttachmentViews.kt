// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.draganddrop.dragAndDropTarget
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draganddrop.DragAndDropEvent
import androidx.compose.ui.draganddrop.DragAndDropTarget
import androidx.compose.ui.draganddrop.awtTransferable
import androidx.compose.ui.graphics.toComposeImageBitmap
import androidx.compose.ui.input.key.*
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import java.awt.datatransfer.DataFlavor
import java.awt.datatransfer.Transferable
import java.io.File
import mason.monitor.*

/* The desktop monitor's views for files attached to a task. */

/** The file chooser; tests give their own, so nothing opens on screen. */
val LocalFileChooser = staticCompositionLocalOf<() -> List<File>> { ::chooseAttachmentFiles }

private fun chooseAttachmentFiles(): List<File> {
    val dialog = java.awt.FileDialog(null as java.awt.Frame?, "Attach file", java.awt.FileDialog.LOAD)
    dialog.isMultipleMode = true
    dialog.isVisible = true
    return dialog.files.toList()
}

/** What a clipboard or a drag holds: copied files, text, or an image made into a PNG. */
internal fun pasteContent(t: Transferable): PasteContent {
    fun data(flavor: DataFlavor): Any? =
        if (t.isDataFlavorSupported(flavor)) runCatching { t.getTransferData(flavor) }.getOrNull() else null
    val files = (data(DataFlavor.javaFileListFlavor) as? List<*>)?.filterIsInstance<File>().orEmpty()
    val text = data(DataFlavor.stringFlavor) as? String
    val image = if (files.isEmpty() && text.isNullOrEmpty()) (data(DataFlavor.imageFlavor) as? java.awt.Image)?.let(::png) else null
    return PasteContent(text, files, image)
}

private fun png(image: java.awt.Image): ByteArray? {
    val loaded = javax.swing.ImageIcon(image).image
    val w = loaded.getWidth(null)
    val h = loaded.getHeight(null)
    if (w <= 0 || h <= 0) return null
    val buffered = java.awt.image.BufferedImage(w, h, java.awt.image.BufferedImage.TYPE_INT_ARGB)
    val g = buffered.createGraphics()
    g.drawImage(loaded, 0, 0, null)
    g.dispose()
    val out = java.io.ByteArrayOutputStream()
    return if (javax.imageio.ImageIO.write(buffered, "png", out)) out.toByteArray() else null
}

/** The clipboard; tests give their own. */
val LocalClipboardFiles = staticCompositionLocalOf<() -> PasteContent> {
    {
        runCatching { pasteContent(java.awt.Toolkit.getDefaultToolkit().systemClipboard.getContents(null)) }
            .getOrDefault(PasteContent())
    }
}

/**
 * Files dropped on the view, and (while [pasting]) pasted with Command-V or Control-V, go to [take].
 * The key is read before a text field gets it; a paste with text is passed on untouched.
 */
@OptIn(ExperimentalFoundationApi::class, ExperimentalComposeUiApi::class)
@Composable
fun Modifier.attachmentInput(enabled: Boolean, pasting: Boolean = true, take: (List<AttachmentSource>) -> Unit): Modifier {
    if (!enabled) return this
    val theme = LocalTheme.current
    val clipboard = LocalClipboardFiles.current
    val current by rememberUpdatedState(take)
    var targeted by remember { mutableStateOf(false) }
    val target = remember {
        object : DragAndDropTarget {
            override fun onEntered(event: DragAndDropEvent) { targeted = true }
            override fun onExited(event: DragAndDropEvent) { targeted = false }
            override fun onEnded(event: DragAndDropEvent) { targeted = false }
            override fun onDrop(event: DragAndDropEvent): Boolean {
                targeted = false
                // A drag of files may carry their names as text too; the files are what was dragged.
                val content = pasteContent(event.awtTransferable)
                val found = PasteContent(files = content.files, image = content.image).attachments
                if (found.isEmpty()) return false
                current(found)
                return true
            }
        }
    }
    return this
        .then(if (targeted) Modifier.border(2.dp, theme.text, RoundedCornerShape(theme.radius)) else Modifier)
        .dragAndDropTarget(shouldStartDragAndDrop = { e ->
            val t = e.awtTransferable
            t.isDataFlavorSupported(DataFlavor.javaFileListFlavor) || t.isDataFlavorSupported(DataFlavor.imageFlavor)
        }, target = target)
        .onPreviewKeyEvent { e ->
            if (!pasting || e.type != KeyEventType.KeyDown || e.key != Key.V || !(e.isMetaPressed || e.isCtrlPressed)) {
                return@onPreviewKeyEvent false
            }
            val found = clipboard().attachments
            if (found.isNotEmpty()) current(found)
            found.isNotEmpty()
        }
}

@Composable
fun AttachFileButton(tag: String, enabled: Boolean = true, take: (List<AttachmentSource>) -> Unit) {
    val choose = LocalFileChooser.current
    Pill("Attach file…", enabled = enabled, modifier = Modifier.testTag(tag)) {
        take(choose().map { AttachmentSource.OnDisk(it) })
    }
}

/** A copy in the temporary folder, opened by the computer. */
private fun openCopy(model: MonitorModel, file: AttachmentInfo, data: ByteArray) {
    runCatching {
        val dir = java.nio.file.Files.createTempDirectory("mason-attachment").toFile()
        val copy = File(dir, File(file.name).name)
        copy.writeBytes(data)
        java.awt.Desktop.getDesktop().open(copy)
    }.onFailure { model.lastResult = "Could not open ${file.name}: ${it.message}" }
}

/** One attached file: a thumbnail for an image, the name and size, open and remove. */
@Composable
internal fun AttachmentRow(model: MonitorModel, task: Long, file: AttachmentInfo, canRemove: Boolean) {
    val theme = LocalTheme.current
    val store = model.attachments
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(theme.spacing),
        modifier = Modifier.testTag("attachment:$task:${file.name}"),
    ) {
        if (file.isImage) {
            LaunchedEffect(task, file) { store.content(task, file) }
            val data = store.cachedContent(task, file)
            val picture = remember(data) {
                data?.let { runCatching { org.jetbrains.skia.Image.makeFromEncoded(it).toComposeImageBitmap() }.getOrNull() }
            }
            Box(Modifier.size(theme.cell * 2), contentAlignment = Alignment.Center) {
                if (picture != null) {
                    Image(picture, contentDescription = null, contentScale = ContentScale.Fit,
                        modifier = Modifier.fillMaxSize().testTag("attachment:$task:thumbnail:${file.name}"))
                } else {
                    Text("▧", style = theme.body(color = theme.muted))
                }
            }
        }
        Text(file.name, style = theme.body(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        Text(Format.bytes(file.bytes), style = theme.small(color = theme.muted), maxLines = 1)
        Pill("Open", modifier = Modifier.testTag("attachment:$task:open:${file.name}")) {
            store.content(task, file) { openCopy(model, file, it) }
        }
        if (canRemove) {
            Pill("Remove", modifier = Modifier.testTag("attachment:$task:remove:${file.name}")) { store.remove(task, file.name) }
        }
    }
}

/** The names being sent, and what the daemon said about one it refused. */
@Composable
internal fun AttachmentStatus(store: AttachmentStore, task: Long) {
    val theme = LocalTheme.current
    store.uploading[task].orEmpty().forEach { Text("Uploading $it…", style = theme.small(color = theme.muted)) }
    if (store.isWaiting(task)) {
        Text("The answer is sent when the upload ends.", style = theme.small(color = theme.muted),
            modifier = Modifier.testTag("attachments:$task:waiting"))
    }
    store.errors[task]?.let {
        Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("attachments:$task:error"))
    }
}

/** The files attached from a question card. */
@Composable
internal fun CardAttachments(model: MonitorModel, task: Long) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        model.attachments.cardFiles(task).forEach { AttachmentRow(model, task, it, canRemove = model.canAct) }
        AttachmentStatus(model.attachments, task)
    }
}

/** The task page's "Attachments": shown while the task is open, or when it has files. */
@Composable
internal fun TaskAttachmentsSection(model: MonitorModel, task: Long, state: String) {
    val store = model.attachments
    if (store.transport == null || !model.localDaemon) return
    // Asked for even when nothing is drawn: a finished task that has files shows them.
    LaunchedEffect(task, state, model.connected) { if (model.connected) store.refresh(task) }
    val files = store.files[task].orEmpty()
    val open = state != "landed" && state != "canceled"
    if (!open && files.isEmpty()) return
    val canChange = open && model.canAct
    val theme = LocalTheme.current
    Column(
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
        modifier = Modifier.fillMaxWidth().attachmentInput(canChange, pasting = false) { store.attach(task, it) }
            .testTag("attachments:$task"),
    ) {
        Text("Attachments", style = theme.body(FontWeight.SemiBold))
        files.forEach { AttachmentRow(model, task, it, canRemove = canChange) }
        AttachmentStatus(store, task)
        if (canChange) AttachFileButton("attachments:$task:attach") { store.attach(task, it) }
    }
}

/** Add task: the files to go with the new task. */
@Composable
internal fun NewTaskAttachments(filing: NewTaskFiling) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        filing.pending.forEachIndexed { i, s ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text(s.name, style = theme.body(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false))
                Pill("Remove", enabled = !filing.busy, modifier = Modifier.testTag("add-task:remove:$i")) { filing.remove(i) }
            }
        }
        if (filing.busy) Text("Adding…", style = theme.small(color = theme.muted))
        filing.error?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("add-task:error")) }
        AttachFileButton("add-task:attach", enabled = !filing.busy) { filing.add(it) }
    }
}
