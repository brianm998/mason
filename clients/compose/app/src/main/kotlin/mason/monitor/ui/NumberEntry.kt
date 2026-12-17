// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import mason.monitor.NumberEntryRule

/** Test tags of a [NumberEntry] built with `tag`. */
fun numberValueTag(tag: String) = "$tag:value"
fun numberFieldTag(tag: String) = "$tag:field"
fun numberHintTag(tag: String) = "$tag:hint"

/**
 * "before [-] value [+] after": the minus and plus step the number, and a click on the number turns
 * it into a text field holding the current value, selected. Enter or leaving the field sends the
 * number once; Escape puts the label back. A value out of range or not a number is not sent: the
 * field stays open and the range shows under it. While a save is pending the control stays enabled
 * and shows the new number at once; the daemon's value replaces it when it changes (or when
 * [answers] changes, so a refusal puts the old number back).
 */
@Composable
fun NumberEntry(
    value: Int,
    range: IntRange,
    tag: String,
    before: String = "",
    after: String = "",
    unit: String = "",
    step: Int = 1,
    enabled: Boolean = true,
    answers: Int = 0,
    startEditing: Boolean = false,
    set: (Int) -> Unit,
) {
    val theme = LocalTheme.current
    var pending by remember(value, answers) { mutableStateOf<Int?>(null) }
    var editing by remember { mutableStateOf(startEditing) }
    var invalid by remember { mutableStateOf<String?>(null) }
    var text by remember { mutableStateOf(TextFieldValue(value.toString(), TextRange(0, value.toString().length))) }
    val shown = pending ?: value

    fun send(n: Int) {
        if (n == value && pending == null) return
        pending = n
        set(n)
    }
    fun stepBy(d: Int) = send((shown + d).coerceIn(range.first, range.last))
    fun commit() {
        when (val o = NumberEntryRule.parse(text.text, range)) {
            is NumberEntryRule.Outcome.Invalid -> invalid = o.hint
            is NumberEntryRule.Outcome.Value -> { editing = false; invalid = null; send(o.n) }
        }
    }
    fun cancel() { editing = false; invalid = null }

    Column {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing),
            modifier = Modifier.testTag(tag)) {
            if (before.isNotEmpty()) Text(before, style = theme.body())
            Pill("−", enabled = enabled && shown > range.first, modifier = Modifier.testTag("$tag:decrease")) { stepBy(-step) }
            if (editing) {
                val focus = remember { FocusRequester() }
                var wasFocused by remember { mutableStateOf(false) }
                BasicTextField(
                    value = text, onValueChange = { text = it }, singleLine = true,
                    textStyle = theme.body(FontWeight.SemiBold),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
                    keyboardActions = KeyboardActions(onDone = { commit() }),
                    modifier = Modifier.width(72.dp)
                        .focusRequester(focus)
                        .onFocusChanged { f ->
                            if (f.isFocused) wasFocused = true
                            else if (wasFocused && editing) commit()
                        }
                        .onPreviewKeyEvent { e ->
                            if (e.type != KeyEventType.KeyDown) false
                            else when (e.key) {
                                Key.Escape -> { cancel(); true }
                                Key.Enter, Key.NumPadEnter -> { commit(); true }
                                else -> false
                            }
                        }
                        .testTag(numberFieldTag(tag)),
                )
                LaunchedEffect(Unit) { focus.requestFocus() }
                if (unit.isNotEmpty()) Text(unit, style = theme.body())
            } else {
                Text("$shown$unit", style = theme.body(FontWeight.SemiBold),
                    modifier = Modifier.pointerHoverIcon(PointerIcon.Text)
                        .clickable(enabled = enabled) {
                            val s = shown.toString()
                            text = TextFieldValue(s, TextRange(0, s.length))
                            invalid = null
                            editing = true
                        }
                        .testTag(numberValueTag(tag)))
            }
            Pill("+", enabled = enabled && shown < range.last, modifier = Modifier.testTag("$tag:increase")) { stepBy(step) }
            if (after.isNotEmpty()) Text(after, style = theme.body())
        }
        invalid?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag(numberHintTag(tag))) }
    }
}
