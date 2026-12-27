//! snippetController2.ts in the inputs that are code editors upstream and that the port draws itself (`snippet_input`): an
//! inserted snippet's session, which follows the input's edits, and the moves between its placeholders. An input has one
//! cursor, so the other placeholders of the current index take the text of the one it is in.

use std::ops::Range;

use gpui::{Context, MouseButton, Window, div, prelude::*, px};
use serde_json::json;

use super::Workbench;
use super::input_box_view::InputId;
use super::snippet_actions::snippet_input;
use crate::commands::Outcome;
use crate::editor::snippet_session::{Inserted, SnippetSession};
use crate::editor::{Indentation, Position, Selection, SnippetText, end_of, text_between};
use crate::filters::{FuzzyScoreOptions, fuzzy_score};
use crate::input_box::InputBox;

#[cfg(test)]
mod tests;

pub(super) struct InputSnippet {
    session: SnippetSession,
    /// The input's value as the session knows it: a value set from elsewhere ends it (`onDidChangeModelContent`'s `isFlush`).
    value: String,
    /// The choice options shown while a choice placeholder is active (`snippetController2.ts` `_handleChoice`).
    choice: Option<InputChoice>,
}

pub(super) struct InputChoice {
    options: Vec<String>,
    selected: usize,
    /// The choice group that filled `options`, so a new choice resets the selection and unhides the widget.
    key: Option<(Vec<String>, Position, Position)>,
    hidden: bool,
}

fn lines(value: &str) -> Vec<String> {
    value.split('\n').map(str::to_owned).collect()
}

/// The position of char `offset` of `value`.
fn position(value: &str, offset: usize) -> Position {
    end_of(Position::new(0, 0), &value.chars().take(offset).collect::<String>())
}

fn offset(value: &str, position: Position) -> usize {
    value.split('\n').take(position.line).map(|line| line.chars().count() + 1).sum::<usize>() + position.column
}

fn select(input: &mut InputBox, selections: &[Selection]) {
    if let Some(selection) = selections.first() {
        input.selection = (offset(&input.value, selection.anchor), offset(&input.value, selection.head));
    }
}

impl InputSnippet {
    /// `_doInsert`: the snippet replaces the input's selection and a session starts on its placeholders, or it joins the
    /// one `running`.
    fn insert(running: Option<InputSnippet>, input: &mut InputBox, text: &SnippetText) -> Option<InputSnippet> {
        input.push_undo_stop();
        let version = input.undo_depth();
        let range = input.selected_range();
        let (start, end) = (position(&input.value, range.start), position(&input.value, range.end));
        let running = running.filter(|snippet| snippet.value == input.value);
        input.insert(None, &text.text);
        input.push_undo_stop();
        let inserted = [Inserted { start, text: &text.text, stops: &text.stops, choices: &text.choices, transforms: &text.transforms, line_indent: &text.line_indent }];
        let session = match running {
            Some(InputSnippet { mut session, .. }) => {
                session.track(start, end, &text.text);
                let trivial = text.stops.iter().all(|(index, _)| *index == 0);
                if !trivial && session.merge(&inserted) {
                    select(input, &session.selections());
                }
                session
            }
            None if text.stops.is_empty() => return None,
            None => {
                let mut session = SnippetSession::new(&inserted, version);
                let selections = session.move_to(true);
                select(input, &selections);
                session
            }
        };
        InputSnippet { session, value: String::new(), choice: None }.update_state(input)
    }

    /// Runs an edit or a caret move of the input and follows it; `None` when it ends the session.
    fn follow(mut self, input: &mut InputBox, edit: impl FnOnce(&mut InputBox)) -> Option<InputSnippet> {
        let known = input.value == self.value;
        edit(input);
        if !known {
            return None;
        }
        if input.value != self.value {
            self.track_edit(input)?;
        }
        self.update_state(input)
    }

    /// The edit that turned the known value into the input's moves the placeholders, and the current index's other
    /// placeholders take the text of the one with the caret.
    fn track_edit(&mut self, input: &mut InputBox) -> Option<()> {
        let (old, new): (Vec<char>, Vec<char>) = (self.value.chars().collect(), input.value.chars().collect());
        // The caret is after what typing, pasting or deleting wrote; undo may have put it anywhere.
        let caret = input.selection.1;
        let after = new.len() - caret;
        let (old_end, new_end) = match old.len().checked_sub(after) {
            Some(old_end) if old[old_end..] == new[caret..] => (old_end, caret),
            _ if self.session.selections().len() > 1 => return self.track_repeated_edit(&old, &new).then_some(()),
            _ => {
                let same = old.iter().rev().zip(new.iter().rev()).take_while(|(old, new)| old == new).count();
                (old.len() - same, new.len() - same)
            }
        };
        let start = old[..old_end].iter().zip(&new[..new_end]).take_while(|(old, new)| old == new).count();
        self.session.track(position(&self.value, start), position(&self.value, old_end), &new[start..new_end].iter().collect::<String>());

        let caret = position(&input.value, caret);
        let Some(source) = self.session.selections().iter().position(|range| range.anchor <= caret && caret <= range.head) else { return Some(()) };
        let text = |session: &SnippetSession, input: &InputBox, index: usize| {
            let range = session.selections()[index];
            (range, text_between(&lines(&input.value), range.anchor, range.head))
        };
        let (_, typed) = text(&self.session, input, source);
        for index in (0..self.session.selections().len()).filter(|index| *index != source) {
            let (range, shown) = text(&self.session, input, index);
            if shown != typed {
                input.replace_too(offset(&input.value, range.anchor)..offset(&input.value, range.head), &typed);
                self.session.track(range.anchor, range.head, &typed);
            }
        }
        Some(())
    }

    /// Reconciles an undo or redo that changed every repeated placeholder of the current stop identically.
    fn track_repeated_edit(&mut self, old: &[char], new: &[char]) -> bool {
        let mut ranges: Vec<(usize, usize, Selection)> = self
            .session
            .selections()
            .into_iter()
            .map(|sel| (offset(&self.value, sel.anchor), offset(&self.value, sel.head), sel))
            .collect();
        ranges.sort_by_key(|(start, _, _)| *start);
        let placeholder_len: usize = ranges.iter().map(|(start, end, _)| end - start).sum();
        let Some(fixed_len) = old.len().checked_sub(placeholder_len) else { return false };
        let Some(replaced_total) = new.len().checked_sub(fixed_len) else { return false };
        if replaced_total % ranges.len() != 0 {
            return false;
        }
        let each_len = replaced_total / ranges.len();
        let mut old_pos = 0;
        let mut new_pos = 0;
        let mut replacement: Option<&[char]> = None;
        for &(start, end, _) in &ranges {
            let fixed = &old[old_pos..start];
            if new_pos + fixed.len() > new.len() || &new[new_pos..new_pos + fixed.len()] != fixed {
                return false;
            }
            new_pos += fixed.len();
            if new_pos + each_len > new.len() {
                return false;
            }
            let slice = &new[new_pos..new_pos + each_len];
            match replacement {
                Some(prev) if prev != slice => return false,
                None => replacement = Some(slice),
                _ => {}
            }
            new_pos += each_len;
            old_pos = end;
        }
        if &old[old_pos..] != &new[new_pos..] {
            return false;
        }
        let text: String = replacement.unwrap_or_default().iter().collect();
        for (_, _, sel) in ranges.into_iter().rev() {
            self.session.track(sel.anchor, sel.head, &text);
        }
        true
    }

    /// `next` and `prev`: the transforms of the placeholders being left, then the next ones' selection.
    fn step(mut self, input: &mut InputBox, forward: bool, indentation: Indentation) -> Option<InputSnippet> {
        if input.value != self.value {
            return None;
        }
        let value_lines = lines(&input.value);
        let mut edits = self.session.transform_edits(&value_lines, indentation);
        edits.retain(|(start, end, text)| text_between(&value_lines, *start, *end) != *text);
        edits.sort_by_key(|(start, ..)| std::cmp::Reverse(*start));
        input.push_undo_stop();
        for (index, (start, end, text)) in edits.into_iter().enumerate() {
            let range = offset(&input.value, start)..offset(&input.value, end);
            match index {
                0 => input.insert(Some(range), &text),
                _ => input.replace_too(range, &text),
            }
            self.session.track(start, end, &text);
        }
        input.push_undo_stop();
        let selections = self.session.move_to(forward);
        select(input, &selections);
        self.update_state(input)
    }

    /// `_updateState`: undoing the insert, reaching the last placeholder or leaving the placeholders ends the session.
    fn update_state(mut self, input: &mut InputBox) -> Option<InputSnippet> {
        if input.undo_depth() == self.session.version || !self.session.has_placeholder() {
            return None;
        }
        let selection = Selection { anchor: position(&input.value, input.selection.0), head: position(&input.value, input.selection.1) };
        if self.session.is_at_last() || !self.session.selections_within(&[selection]) {
            input.push_undo_stop();
            return None;
        }
        self.value.clone_from(&input.value);
        self.choice = match self.session.active_choice() {
            Some((all, start, end)) => {
                let key = Some((all.to_vec(), start, end));
                let same = self.choice.as_ref().is_some_and(|choice| choice.key == key);
                let hidden = same && self.choice.as_ref().is_some_and(|choice| choice.hidden);
                let selected = self.choice.as_ref().filter(|_| same).map_or(0, |choice| choice.selected);
                let word = text_between(&lines(&input.value), start, end);
                let any_of_options = all.iter().any(|option| *option == word);
                let word_low = word.to_lowercase();
                let options: Vec<String> = all
                    .iter()
                    .filter(|option| any_of_options || word.is_empty() || fuzzy_score(&word, &word_low, 0, option, &option.to_lowercase(), 0, FuzzyScoreOptions::default()).is_some())
                    .cloned()
                    .collect();
                if hidden || options.is_empty() {
                    None
                } else {
                    let selected = selected.min(options.len() - 1);
                    Some(InputChoice { options, selected, key, hidden })
                }
            }
            None => None,
        };
        Some(self)
    }

    /// The placeholders to draw as char ranges of the value, each with whether it is the final one.
    pub(super) fn placeholders(&self) -> Vec<(std::ops::Range<usize>, bool)> {
        self.session.placeholders().map(|(placeholder, _)| (offset(&self.value, placeholder.start)..offset(&self.value, placeholder.end), placeholder.is_final)).collect()
    }
}

impl Workbench {
    /// The focused snippet input showing a choice widget.
    pub(super) fn focused_choice_input(&self, window: &Window) -> Option<InputId> {
        self.focused_snippet_input(window).filter(|id| self.input_snippet(*id).and_then(|snippet| snippet.choice.as_ref()).is_some())
    }

    /// Intercepts the suggest commands while an input's snippet choice widget shows, delegating otherwise.
    pub(super) fn register_input_snippet_choice_commands(&mut self) {
        let moves = [
            ("selectNextSuggestion", 1isize, true),
            ("selectPrevSuggestion", -1, true),
            ("selectNextPageSuggestion", 11, false),
            ("selectPrevPageSuggestion", -11, false),
        ];
        for (id, delta, wrap) in moves {
            let previous = self.commands.get(id);
            self.commands.register(id, move |workbench, args, window, cx| {
                let Some(id) = workbench.focused_choice_input(window) else {
                    return previous.as_ref().map_or_else(Outcome::done, |handler| handler(workbench, args, window, cx));
                };
                let choice = workbench.input_view_mut(id).snippet.as_mut().and_then(|snippet| snippet.choice.as_mut()).expect("checked above");
                let count = choice.options.len() as isize;
                let target = choice.selected as isize + delta;
                choice.selected = if wrap { target.rem_euclid(count) } else { target.clamp(0, count - 1) } as usize;
                cx.notify();
                Outcome::done()
            });
        }
        let previous = self.commands.get("acceptSelectedSuggestion");
        self.commands.register("acceptSelectedSuggestion", move |workbench, args, window, cx| {
            if workbench.focused_choice_input(window).is_none() || !workbench.input_snippet_choice_accept_on_enter(window) {
                return previous.as_ref().map_or_else(Outcome::done, |handler| handler(workbench, args, window, cx));
            }
            workbench.accept_input_snippet_choice(None, window, cx);
            Outcome::done()
        });
        let previous = self.commands.get("hideSuggestWidget");
        self.commands.register("hideSuggestWidget", move |workbench, args, window, cx| {
            if let Some(id) = workbench.focused_choice_input(window) {
                let choice = workbench.input_view_mut(id).snippet.as_mut().and_then(|snippet| snippet.choice.as_mut()).expect("checked above");
                choice.hidden = true;
                cx.notify();
                return Outcome::done();
            }
            previous.as_ref().map_or_else(Outcome::done, |handler| handler(workbench, args, window, cx))
        });
    }

    /// `acceptSuggestionOnEnter`: the SCM input uses the editor setting, the Debug Console its own.
    fn input_snippet_choice_accept_on_enter(&self, window: &Window) -> bool {
        match self.focused_choice_input(window) {
            Some(InputId::DebugConsole) => self.setting("debug.console.acceptSuggestionOnEnter") == json!("on"),
            _ => matches!(self.setting("editor.acceptSuggestionOnEnter").as_str(), Some("on" | "smart") | None),
        }
    }

    /// Choosing an option replaces the choice range, then `jumpToNextSnippetPlaceholder` moves on.
    fn accept_input_snippet_choice(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.focused_choice_input(window) else { return };
        let (option, range) = {
            let snippet = self.input_snippet(id).expect("checked above");
            let choice = snippet.choice.as_ref().expect("checked above");
            let (_, start, end) = snippet.session.active_choice().expect("a choice");
            let value = &self.input_box(id).expect("checked above").value;
            (choice.options[index.unwrap_or(choice.selected)].clone(), offset(value, start)..offset(value, end))
        };
        self.edit_input_box_then_select(id, None, window, cx, |input| input.replace_too(range, &option));
        self.move_input_snippet(id, true, window, cx);
    }

    /// The choice widget's overlay, positioned below the placeholder's chars (`showSimpleSuggestions`).
    pub(super) fn input_snippet_choice_widget(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let id = self.focused_choice_input(window)?;
        let snippet = self.input_snippet(id)?;
        let choice = snippet.choice.as_ref()?;
        let (_, start, end) = snippet.session.active_choice()?;
        let value = &self.input_box(id)?.value;
        let bounds = self.input_bounds_for_range(id, offset(value, start)..offset(value, end))?;
        const ROW_HEIGHT: f32 = 20.;
        const WIDTH: f32 = 180.;
        const MAX_VISIBLE: usize = 12;
        let viewport = window.viewport_size();
        let viewport_width = f32::from(viewport.width);
        let viewport_height = f32::from(viewport.height);
        let height = choice.options.len().min(MAX_VISIBLE) as f32 * ROW_HEIGHT;
        let left = bounds.origin.x.min(px((viewport_width - WIDTH).max(0.)));
        let top = if bounds.bottom() + px(2. + height) > px(viewport_height) && bounds.origin.y >= px(2. + height) {
            bounds.origin.y - px(2. + height)
        } else {
            bounds.bottom() + px(2.)
        };
        let rows = choice.options.iter().enumerate().map(|(index, option)| {
            let selected = index == choice.selected;
            div()
                .id(("input-snippet-choice", index))
                .debug_selector(move || format!("input-snippet-choice-{index}"))
                .h(px(ROW_HEIGHT))
                .px(px(6.))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .cursor_pointer()
                .text_color(self.color("editorSuggestWidget.foreground"))
                .when(selected, |row| row.bg(self.color("editorSuggestWidget.selectedBackground")))
                .child(option.clone())
                .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _, window, cx| {
                    cx.stop_propagation();
                    workbench.accept_input_snippet_choice(Some(index), window, cx);
                }))
        });
        Some(
            div()
                .id("input-snippet-choice-widget")
                .debug_selector(|| "input-snippet-choice-widget".into())
                .absolute()
                .top(top)
                .left(left)
                .w(px(WIDTH))
                .rounded(px(4.))
                .overflow_hidden()
                .when_some(self.theme.color("editorSuggestWidget.border"), |widget, border| widget.border_1().border_color(border))
                .bg(self.color("editorSuggestWidget.background"))
                .shadow(vec![gpui::BoxShadow { color: self.color("widget.shadow").into(), offset: gpui::point(px(0.), px(2.)), blur_radius: px(8.), spread_radius: px(0.), inset: false }])
                .children(rows)
                .into_any_element(),
        )
    }

    /// The focused input when it has its own `SnippetController2`: the snippet commands are its, not the active editor's.
    pub(super) fn focused_snippet_input(&self, window: &Window) -> Option<InputId> {
        self.focused_input(window).and_then(snippet_input).map(|(id, _)| id)
    }

    /// The session running in `id`.
    pub(super) fn input_snippet(&self, id: InputId) -> Option<&InputSnippet> {
        let value = &self.input_box(id)?.value;
        self.input_view(id).snippet.as_ref().filter(|snippet| snippet.value == *value)
    }

    /// An edit or caret move of an input, which its snippet session follows.
    pub(super) fn edit_input_box(&mut self, id: InputId, window: &mut Window, cx: &mut Context<Self>, edit: impl FnOnce(&mut InputBox)) -> crate::commands::Outcome {
        self.edit_input_box_then_select(id, None, window, cx, edit)
    }

    /// `edit_input_box`, then `selection` (chars) is selected. The running snippet tracks the edit with the caret
    /// where the edit left it, after the inserted text, before the selection moves it.
    pub(super) fn edit_input_box_then_select(&mut self, id: InputId, selection: Option<std::ops::Range<usize>>, window: &mut Window, cx: &mut Context<Self>, edit: impl FnOnce(&mut InputBox)) -> crate::commands::Outcome {
        let snippet = self.input_view_mut(id).snippet.take();
        let mut followed = None;
        let outcome = self.apply_input_edit(id, window, cx, |input| {
            match snippet {
                Some(snippet) => followed = snippet.follow(input, edit),
                None => edit(input),
            }
            if let Some(selection) = selection {
                input.select(selection.start, selection.end);
            }
        });
        self.input_view_mut(id).snippet = followed;
        outcome
    }

    pub(super) fn insert_expanded_snippet(&mut self, id: InputId, text: &SnippetText, window: &mut Window, cx: &mut Context<Self>) {
        let running = self.input_view_mut(id).snippet.take();
        let mut snippet = None;
        self.apply_input_edit(id, window, cx, |input| snippet = InputSnippet::insert(running, input, text));
        self.input_view_mut(id).snippet = snippet;
        cx.notify();
    }

    pub(super) fn move_input_snippet(&mut self, id: InputId, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snippet) = self.input_view_mut(id).snippet.take() else { return };
        let indentation = self.snippet_input_indentation(id);
        let mut moved = None;
        self.apply_input_edit(id, window, cx, |input| moved = snippet.step(input, forward, indentation));
        self.input_view_mut(id).snippet = moved;
        cx.notify();
    }

    /// The context keys of a focused input's own controller, over the active editor's.
    pub(super) fn input_snippet_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        let Some(id) = self.focused_snippet_input(window) else { return };
        let session = self.input_snippet(id).map(|snippet| &snippet.session);
        super::snippet_controller::insert_snippet_keys(context, session);
        if session.is_some() {
            // The snippet keys' bindings need them. The SCM input has `textInputFocus` only here: the port's other
            // commands under it act on the active editor.
            context.insert("textInputFocus".into(), json!(true));
            context.insert("editorHasSelection".into(), json!(self.input_box(id).is_some_and(|input| !input.selected_range().is_empty())));
        }
        if let Some(choice) = self.input_snippet(id).and_then(|snippet| snippet.choice.as_ref()) {
            let accept_on_enter = self.input_snippet_choice_accept_on_enter(window);
            context.insert("suggestWidgetVisible".into(), json!(true));
            context.insert("suggestWidgetHasFocusedSuggestion".into(), json!(true));
            context.insert("suggestionMakesTextEdit".into(), json!(true));
            context.insert("suggestWidgetMultipleSuggestions".into(), json!(choice.options.len() > 1));
            context.insert("acceptSuggestionOnEnter".into(), json!(accept_on_enter));
        }
    }
}
