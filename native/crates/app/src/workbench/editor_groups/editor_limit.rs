//! editorsObserver.ts `ensureOpenedEditorsLimit`: on an open protect the new editor, on a settings
//! change protect the active one. Close before sending the workbench's tab changes to the host.

use std::cmp::Reverse;

use gpui::{Context, PromptLevel};

use super::Workbench;
use super::super::terminal_editor::terminal_editor_id;
use crate::dialog::{InTests, show_message_box};
use crate::editor::OpenEditor;

impl Workbench {
    pub(in crate::workbench) fn ensure_editor_limit(&mut self, opened: Option<(u32, u32)>, cx: &mut Context<Self>) -> bool {
        if self.setting("workbench.editor.limit.enabled") != true {
            return false;
        }
        let Some(limit) = self.setting("workbench.editor.limit.value").as_f64().filter(|limit| *limit > 0.) else { return false };
        let exclude_dirty = self.setting("workbench.editor.limit.excludeDirty") == true;
        let exclude = opened.map(|(_, tab)| tab).or_else(|| self.editors.group_active_tab(self.editor_group_id()).map(|tab| tab.model_id));
        let groups: Vec<_> = self.groups_including_modal().collect();
        if self.setting("workbench.editor.limit.perEditorGroup") != true {
            return self.trim_editors(&groups, limit as usize, exclude_dirty, exclude, cx);
        }
        let mut closed = false;
        for group in groups {
            if opened.is_none_or(|(target, _)| target == group) {
                closed |= self.trim_editors(&[group], limit as usize, exclude_dirty, exclude, cx);
            }
        }
        closed
    }

    fn trim_editors(&mut self, groups: &[u32], limit: usize, exclude_dirty: bool, exclude: Option<u32>, cx: &mut Context<Self>) -> bool {
        let mut count = groups.iter().map(|group| self.editors.group_tabs(*group).0.len()).sum::<usize>();
        if count <= limit {
            return false;
        }
        let mut closable = Vec::new();
        for &group in groups {
            for (index, tab) in self.editors.group_tabs(group).0.iter().enumerate() {
                // CustomEditorInput inherits isSaving() = false even with a short file auto save delay.
                if tab.text_model().custom_document_dirty || self.editor_shows_dirty(tab) || self.scratchpad_editor(tab) {
                    if exclude_dirty {
                        count -= 1;
                    }
                    continue;
                }
                if !tab.sticky && Some(tab.model_id) != exclude {
                    closable.push((tab.last_active, group, index));
                }
            }
        }
        if count <= limit || closable.is_empty() {
            return false;
        }
        closable.sort_unstable();
        closable.truncate(count - limit);
        let selected: Vec<(u32, u32)> = closable.iter().map(|&(_, group, index)| (group, self.editors.group_tabs(group).0[index].model_id)).collect();
        let confirming = self.terminals_to_confirm(&selected);
        if !confirming.is_empty() {
            // terminalEditorInput.ts `showConfirm` / `confirm`: killing a terminal with running child processes
            // asks before its editor closes, so the editor limit's close continues after the dialog.
            let message = crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalEditorInput#confirmDirtyTerminal.message"), "Do you want to terminate running processes?").into_owned();
            let detail = if confirming.len() > 1 {
                let mut detail = confirming.join("\n");
                detail.push_str("\n\n");
                detail.push_str(&crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalEditorInput#confirmDirtyTerminals.detail"), "Closing will terminate the running processes in the terminals."));
                detail
            } else {
                crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalEditorInput#confirmDirtyTerminal.detail"), "Closing will terminate the running processes in this terminal.").into_owned()
            };
            let primary = crate::nls::localize_key(Some("vs/workbench/contrib/terminal/browser/terminalEditorInput#confirmDirtyTerminal.button"), "&&Terminate").into_owned();
            let cancel = crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel").into_owned();
            let main_window = self.auxiliary_windows.main_window;
            cx.spawn(async move |workbench, cx| {
                let answer = main_window.and_then(|window| {
                    window.update(cx, |_, window, cx| show_message_box(window, InTests::Confirm, PromptLevel::Warning, &message, Some(&detail), &[&primary, &cancel], None, cx)).ok()
                });
                let confirmed = match answer {
                    Some(answer) => matches!(answer.await, Ok((0, _))),
                    None => true,
                };
                if confirmed {
                    let _ = workbench.update(cx, |workbench, cx| {
                        workbench.close_trimmed_tabs(&selected);
                        workbench.editors_changed(cx);
                    });
                }
            })
            .detach();
            return false;
        }
        self.close_trimmed_tabs(&selected);
        true
    }

    /// `TerminalEditorInput.showConfirm`: only `editor` and `always` confirm, and only when the instance has
    /// running child processes.
    fn terminals_to_confirm(&self, selected: &[(u32, u32)]) -> Vec<String> {
        if !matches!(self.setting("terminal.integrated.confirmOnKill").as_str(), Some("editor" | "always")) {
            return Vec::new();
        }
        selected
            .iter()
            .filter_map(|&(group, model_id)| {
                let tab = self.editors.group_tabs(group).0.iter().find(|tab| tab.model_id == model_id)?;
                let id = terminal_editor_id(tab)?;
                let instance = self.terminal_view.instance(id)?;
                instance.has_child_processes().then(|| instance.title())
            })
            .collect()
    }

    fn close_trimmed_tabs(&mut self, selected: &[(u32, u32)]) {
        let mut groups: Vec<u32> = selected.iter().map(|&(group, _)| group).collect();
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            let entries = self.editors.group_tabs(group).0;
            let mut indices: Vec<usize> = selected
                .iter()
                .filter(|&&(selected_group, _)| selected_group == group)
                .filter_map(|&(_, model_id)| entries.iter().position(|tab| tab.model_id == model_id))
                .collect();
            // Close in descending index order within each group, preserving focus.
            indices.sort_unstable_by_key(|&index| Reverse(index));
            indices.dedup();
            // Closing the owner removes its secondary group. Never ask with_group to restore that group.
            if self.editors.is_side_group(self.editors.id)
                && indices.iter().any(|&index| self.editors.side_by_sides.get(&entries[index].model_id) == Some(&self.editors.id))
            {
                self.leave_side_group();
            }
            self.with_group(group, |workbench| {
                for index in indices {
                    workbench.editors.close(index);
                }
            });
            if std::mem::take(&mut self.editors.closed_last_editor) {
                self.close_group_if_empty(group);
            }
        }
    }

    fn scratchpad_editor(&self, tab: &OpenEditor) -> bool {
        let document = tab.document();
        document.scheme == crate::notebook::NOTEBOOK_EDITOR_SCHEME && self.host.notebooks.model(&document.path.to_string_lossy()).is_some_and(|model| model.scratchpad)
    }
}
