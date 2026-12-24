use super::{App, NameTarget};
use gpui_kit::Window;
use gpui_kit::prelude::*;

impl App {
    pub(in crate::app::file_operations) fn edit_pattern(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = NameTarget::Pattern {
            submit: cx.focus_handle(),
            cancel: cx.focus_handle(),
        };
        self.edit_file_name(target, "*.jpg", window, cx);
    }

    pub(super) fn cycle_pattern_focus(
        &self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.file_name_editor else {
            return;
        };
        let NameTarget::Pattern { submit, cancel } = &editor.target else {
            return;
        };
        // 从输入框正向优先到主操作，反向优先到取消。
        let (first, second) = if reverse {
            (cancel, submit)
        } else {
            (submit, cancel)
        };
        if first.is_focused(window) {
            window.focus(second, cx);
        } else if second.is_focused(window) {
            editor.input.update(cx, |input, cx| input.focus(window, cx));
        } else {
            window.focus(first, cx);
        }
        cx.stop_propagation();
    }

    pub(super) fn submit_pattern(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.file_name_editor else {
            return;
        };
        let pattern = editor.input.read(cx).value();
        let matcher = globset::Glob::new(&pattern)
            .and_then(|glob| globset::GlobSetBuilder::new().add(glob).build());
        match matcher {
            Ok(matcher) if !pattern.is_empty() => {
                self.pane_mut()
                    .browser
                    .select_matching(|entry, _| matcher.is_match(&entry.name));
                self.close_file_name(window, cx);
            }
            _ => self.set_editor_error(
                Some(tr!("file.enter_a_valid_pattern_e_g").into()),
                window,
                cx,
            ),
        }
    }
}
