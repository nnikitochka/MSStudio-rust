//! Обработка одного кадра: приоритет окон и владельца ввода, затем видимые инструменты.
#[cfg(test)]
use super::test_support;
use super::{
    Action, Context, Effect, Instant, Key, PanelId, Studio, Ui, UiBuilder, WorkbenchLayout,
    WorkbenchModel, configuration, dialog_geometry, editor, file_drop, island, naming, project,
    settings, terminal, widgets,
};

/// Непосредственный ввод панелей, который не вмещается в Copy Action.
#[derive(Default)]
struct WorkbenchInputs {
    log_queries: Vec<crate::presentation::LogQueryEdit>,
    configuration_secrets: Vec<crate::presentation::ConfigurationSecretInput>,
    resource_query: Option<String>,
    color_actions: Vec<msstudio_app::color_workbench::Action>,
}

impl Studio {
    pub(super) fn workbench(&mut self, ui: &mut Ui) {
        if !self.presentation.plugin_board_open() {
            self.plugin_board_view.get_mut().clear();
        } else if !self.presentation.plugin_board_active() {
            self.plugin_board_view.get_mut().suspend();
        }
        if !self.presentation.colors_visible() {
            self.color_workbench_font.clear();
        }
        // logic уже привязал входящие drop к последнему показанному дереву.
        // Следующий снимок записывает только доступная для ввода панель.
        file_drop::DropView::clear(ui.ctx());
        self.poll_session(ui.ctx());
        super::keymap::publish(ui.ctx(), self.presentation.keymap());
        let bindings = super::keymap::active(ui.ctx());
        let settings_open = self.presentation.settings_model().is_some();
        let capturing = settings::take_keymap_capture(ui.ctx(), settings_open);
        let visible_geometry = if !self.session_loaded
            || self.pending_edit_exit.is_some()
            || self.terminal.confirm.is_some()
            || self.terminal.closing_window
            || self.color_preview.progress.opened()
            || self.server_preflight.has_conflict()
            || self.presentation.name_model().is_some()
        {
            None
        } else {
            self.presentation.visible_dialog_window_kind()
        };
        dialog_geometry::sync_owner(ui.ctx(), visible_geometry);
        if !self.session_loaded
            || self.pending_edit_exit.is_some()
            || self.terminal.confirm.is_some()
            || self.terminal.closing_window
            || self.color_preview.progress.opened()
        {
            self.presentation.dismiss_configuration_context();
        }
        if !self.session_loaded {
            let model = self.presentation.model();
            let layout = WorkbenchLayout::new(ui.max_rect(), &model);
            self.draw_frozen_workbench(ui, &layout, &model);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            self.project_status(ui, (Key::SessionLoading, false), &mut Vec::new());
            return;
        }
        self.reconcile_server_preflight(ui.ctx());
        if self.server_preflight.has_conflict() {
            dialog_geometry::sync_owner(ui.ctx(), None);
            self.presentation.dismiss_configuration_context();
            self.terminal.keyboard(ui.ctx(), false, true);
            self.presentation.end_editor_typing();
            let model = self.presentation.model();
            let layout = WorkbenchLayout::new(ui.max_rect(), &model);
            self.draw_frozen_workbench(ui, &layout, &model);
            self.server_preflight_modal(ui);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        // Подробности загрузки владеют вводом, пока открыты. Настройки
        // сохраняют черновик, редактор и терминал не получают клавиши модали.
        if self.color_preview.progress.opened()
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
        {
            if self.download_status.docked() {
                self.hide_download_progress(ui.ctx());
            }
            self.terminal.keyboard(ui.ctx(), false, true);
            self.presentation.end_editor_typing();
            let model = self.presentation.model();
            let layout = WorkbenchLayout::new(ui.max_rect(), &model);
            self.draw_frozen_workbench(ui, &layout, &model);
            self.font_progress_dialog(ui);
            return;
        }
        // Zoom is a global appearance action, including while Settings is
        // open. Don't steal shell shortcuts or a captured drag/popup.
        if !capturing
            && !dialog_geometry::active_owner(ui.ctx())
            && !self.presentation.console_focus()
            && !project::drag::captured(ui.ctx())
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            && let Some(scale) =
                super::keymap::take_interface_scale(ui.ctx(), self.presentation.appearance().scale)
        {
            let effect = self.presentation.change_interface_scale(scale);
            self.apply_effect(ui.ctx(), effect);
        }
        // egui commits zoom at the next pass. Reconcile only an actual
        // mismatch while painting, never poll or persist a second zoom value.
        let appearance = self.presentation.appearance();
        if ui.ctx().zoom_factor() != f32::from(appearance.scale.percent()) / 100. {
            widgets::apply_appearance(ui.ctx(), appearance);
        }
        if self.presentation.poll_search() {
            ui.ctx().request_repaint();
        }
        self.poll_project(ui.ctx());
        if let Some(hint) = self.presentation.take_successful_hocon_usage_hint() {
            editor::code_vision_popup::navigated(ui.ctx(), hint);
        }
        if !project::drag::captured(ui.ctx()) {
            let effect = self.presentation.request_active_deferred();
            self.apply_effect(ui.ctx(), effect);
            let effect = self.presentation.request_active_image();
            self.apply_effect(ui.ctx(), effect);
            let effect = self.presentation.request_active_large_text();
            self.apply_effect(ui.ctx(), effect);
            if self.pending_edit_exit.is_none()
                && self.terminal.confirm.is_none()
                && !self.terminal.closing_window
            {
                let effect = self.presentation.request_configuration();
                self.apply_effect(ui.ctx(), effect);
            }
        }
        // Настройки открываются до обработки ввода редактором или PTY.
        if !capturing
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !project::drag::captured(ui.ctx())
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            && self.presentation.can_open_settings()
            && ui.ctx().input_mut(|input| {
                bindings.consume(msstudio::keymap::ActionId::OpenSettings, input)
            })
        {
            self.apply_actions(ui.ctx(), vec![Action::OpenSettings]);
        }
        self.sync_console_group(ui.ctx());
        let terminal_owner = self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && self.presentation.console_focus()
            && !ui.ctx().input(|i| i.viewport().minimized.unwrap_or(false))
            && !project::drag::captured(ui.ctx());
        if !terminal_owner {
            self.terminal.keyboard(ui.ctx(), false, true);
        }
        let can_open_search = !capturing && !terminal_owner
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !project::drag::captured(ui.ctx())
            && self.presentation.can_open_search()
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            // Незавершённой композицией управляет сам текущий редактор.
            // Не ждём отдельного native Commit после отмены Esc/щелчком.
            && !self.presentation.editor_input_target().is_some_and(|(target, editable)| {
                editable && editor::surface::composition_active(
                    ui.ctx(),
                    editor::surface::widget_id(target.epoch, target.id, target.generation),
                )
            });
        let search = msstudio::keymap::ActionId::SearchEverywhere;
        let double_shift = self.double_shift.detect(
            ui.ctx(),
            can_open_search && bindings.has_double_shift(search),
        );
        if double_shift
            || can_open_search && ui.ctx().input_mut(|input| bindings.consume(search, input))
        {
            self.apply_actions(ui.ctx(), vec![Action::OpenSearch]);
        }
        let file_shortcuts = self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !project::drag::captured(ui.ctx())
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            && self.presentation.file_keyboard_focus();
        let cut = project::clipboard::take_cut(ui.ctx(), file_shortcuts);
        if cut && let Some(action) = self.presentation.tree_cut_action() {
            self.apply_actions(ui.ctx(), vec![action]);
        }
        let rename = project::clipboard::take_rename_key(ui.ctx(), file_shortcuts);
        let (absolute, delete) = project::clipboard::take_context_keys(ui.ctx(), file_shortcuts);
        let (copy, paste, undo) = project::clipboard::take(ui.ctx(), file_shortcuts);
        if copy || paste || undo {
            let mut actions = self.presentation.tree_clipboard_actions(copy, paste);
            if undo {
                actions.push(Action::UndoTreeFile);
            }
            self.apply_actions(ui.ctx(), actions);
        }
        if absolute || delete {
            self.apply_actions(
                ui.ctx(),
                self.presentation.tree_context_shortcuts(absolute, delete),
            );
        }
        if rename && let Some(action) = self.presentation.rename_shortcut() {
            self.apply_actions(ui.ctx(), vec![action]);
        }
        self.completion_input(ui.ctx());
        let target = (!project::drag::captured(ui.ctx())
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window)
            .then(|| self.presentation.editor_input_target())
            .flatten();
        if self.pending_edit_exit.is_some()
            || !target
                .as_ref()
                .is_some_and(|(target, _)| editor::surface::typing_has_owner(ui.ctx(), target))
        {
            // Потеря владельца (включая окно/поиск/диалог) завершает
            // серию автопар без изменения текста и истории.
            self.presentation.end_editor_typing();
        }
        if self.pending_edit_exit.is_none()
            && let Some((target, true)) = target
            && let Some(input) = editor::surface::take_prepaint_input(ui.ctx(), target)
            && self.apply_editor_batch(ui.ctx(), input)
        {
            // Текст уже попадёт в этот кадр. Следующий вызов logic
            // нужен для штатного планирования автосохранения.
            ui.ctx().request_repaint();
        }

        let model = self.presentation.model();
        let secret_owner = model.configuration.as_ref().and_then(|panel| {
            panel.fields.iter().find_map(|field| {
                field.secret.as_ref()?.draft.as_ref()?;
                Some((field.target?, field.index))
            })
        });
        configuration::cleanup_configuration_secret(ui.ctx(), secret_owner);

        let layout = WorkbenchLayout::new(ui.max_rect(), &model);
        self.release_editor_widgets(ui.ctx(), &model);
        project::release_tree_width(ui.ctx(), model.editor.epoch);
        project::release_plugins_width(ui.ctx(), model.editor.epoch, model.plugins.is_some());
        self.image_texture.sync(
            ui.ctx(),
            model.editor.epoch,
            model.editor.image.as_ref(),
            |file| model.editor.tabs.iter().any(|tab| tab.id == file),
        );
        let mut actions = Vec::new();
        if self.pending_edit_exit.is_some() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.edit_exit_modal(ui);
            return;
        }
        if self.terminal.confirm.is_some() || self.terminal.closing_window {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.terminal.modal(ui, self.localization);
            return;
        }
        if let Some(naming) = self.presentation.name_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            for action in self.name_modal(ui, naming) {
                let effect = self.presentation.dispatch_name(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        naming::clear_name_focus(ui.ctx());
        if let Some(settings) = self.presentation.settings_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            for action in self.settings_modal(ui, settings) {
                let effect = self.presentation.dispatch_settings(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(settings) = self.presentation.run_settings_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            let kind = if settings.download.is_some() {
                msstudio::session::DialogWindowKind::JavaDownload
            } else {
                msstudio::session::DialogWindowKind::RunSettings
            };
            let result = self.run_settings_modal(ui, settings);
            if let Some(geometry) = result.geometry {
                let effect = self.presentation.set_dialog_window_geometry(kind, geometry);
                self.apply_effect(ui.ctx(), effect);
            }
            for action in result.actions {
                let effect = self.presentation.dispatch_run_settings(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(materials) = self.presentation.material_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            let result = self.material_modal(ui, materials);
            if let Some(geometry) = result.geometry {
                let effect = self.presentation.set_dialog_window_geometry(
                    msstudio::session::DialogWindowKind::Materials,
                    geometry,
                );
                self.apply_effect(ui.ctx(), effect);
            }
            for action in result.actions {
                let effect = self.presentation.dispatch_material(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(projects) = self.presentation.project_manager_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            let result = self.project_manager(ui, projects);
            if let Some(geometry) = result.geometry {
                let effect = self.presentation.set_dialog_window_geometry(
                    msstudio::session::DialogWindowKind::Projects,
                    geometry,
                );
                self.apply_effect(ui.ctx(), effect);
            }
            for action in result.actions {
                self.apply_project_action(ui.ctx(), action);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(progress) = self
            .presentation
            .undo_progress()
            .or_else(|| self.presentation.batch_progress())
            .or_else(|| self.presentation.move_progress())
            .or_else(|| self.presentation.delete_progress())
        {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.project_status(ui, (progress, false), &mut Vec::new());
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(batch) = self.presentation.batch_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.batch_modal(ui, batch);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(undo_dialog) = self.presentation.undo_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.undo_modal(ui, undo_dialog);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(uncertain) = self.presentation.undo_uncertain_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.undo_uncertain_modal(ui, uncertain);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(move_dialog) = self.presentation.move_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.move_modal(ui, move_dialog);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(uncertain) = self.presentation.move_uncertain_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.move_uncertain_modal(ui, uncertain);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(large) = self.presentation.large_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.large_text_modal(ui, large);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(model_delete) = self.presentation.delete_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.delete_modal(ui, model_delete);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(uncertain) = self.presentation.delete_uncertain_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.delete_uncertain_modal(ui, uncertain);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(import) = self.presentation.import_conflict_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.import_conflict_modal(ui, import);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(search) = self.presentation.search_model() {
            // Рисуем прежний фон как есть, но без hit-test, drag и контекстных меню.
            self.draw_frozen_workbench(ui, &layout, &model);
            let actions = self.search_popup(ui, layout.window, search);
            for action in actions {
                let effect = self.presentation.dispatch_search(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }

        if !project::drag::captured(ui.ctx()) {
            self.shortcuts(ui.ctx(), &model, &mut actions);
        }
        // В первом кадре Ctrl+Tab уже блокируем фон, даже пока команда
        // открытия Switcher ещё не дошла до модели. Нельзя лишь отбросить
        // Action после отрисовки: интерактивные поля и прокрутка уже меняют своё состояние.
        if model.switcher.is_some()
            || actions
                .iter()
                .any(|action| matches!(action, Action::ShowSwitcher(_)))
        {
            self.draw_frozen_workbench(ui, &layout, &model);
            if let Some(switcher) = &model.switcher {
                self.switcher_popup(ui, layout.window, switcher, &mut actions);
            } else {
                // В пакет создания Switcher не должны попасть другие команды фона.
                actions.retain(|action| matches!(action, Action::ShowSwitcher(_)));
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            self.apply_actions(ui.ctx(), actions);
            return;
        }
        let popup_was_open = eframe::egui::Popup::is_any_open(ui.ctx());
        let mut inputs = WorkbenchInputs::default();
        let update = self.draw_workbench(ui, &layout, &model, &mut actions, &mut inputs);
        let has_other_tabs = model.editor.tabs.len() > 1 || model.editor.plugin_board.is_some();
        let main_menu_open = model.menu.is_some();
        // Новый документ может применить правку в исходном буфере, когда
        // временный снимок отрисованного кадра уже освобождён.
        drop(model);
        if let Some(edit) = update {
            let repaint = match edit {
                Ok(input)
                    if main_menu_open
                        || self.terminal.blocks_editor_input()
                        || editor::surface::loses_input_owner(
                            &actions,
                            input.id,
                            has_other_tabs,
                        ) =>
                {
                    self.presentation.end_editor_typing();
                    if input.commands.iter().any(|command| {
                        matches!(
                            command,
                            crate::presentation::EditorInput::DeleteSurrounding { .. }
                        )
                    }) {
                        let owner =
                            editor::surface::widget_id(input.epoch, input.id, input.generation);
                        editor::surface::invalidate_composition(ui.ctx(), owner);
                    }
                    if editor::surface::has_document_input(&input) {
                        self.presentation
                            .session_notice(Key::EditorInputInterrupted);
                        true
                    } else {
                        false
                    }
                }
                Ok(input) => self.apply_editor_batch(ui.ctx(), input),
                Err(reason) => {
                    self.presentation.session_notice(reason);
                    true
                }
            };
            if repaint {
                ui.ctx().request_repaint();
            }
        }
        self.panel_dividers(ui, &layout, &mut actions);
        self.resize_window(ui, layout.window);
        if let Some(status) = self.presentation.project_status() {
            self.project_status(ui, status, &mut actions);
        }
        if project::drag::captured(ui.ctx()) {
            actions.retain(|action| {
                matches!(
                    action,
                    Action::PrepareMove(_)
                        | Action::MoveTreeBatch(_)
                        | Action::ExpandTreeDropFolder(_)
                        | Action::ExpandBatchDropFolder(_)
                        | Action::SetTreeScroll(..)
                        | Action::SetPluginsScroll(..)
                )
            });
        }
        let passive_action = |action: &Action| {
            matches!(
                action,
                Action::SetEditorScroll(..)
                    | Action::SetTreeScroll(..)
                    | Action::SetPluginsScroll(..)
            )
        };
        let terminal_ambiguity = ui.ctx().input(|i| {
            i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    eframe::egui::Event::PointerButton { .. }
                        | eframe::egui::Event::WindowFocused(false)
                )
            })
        }) || actions.iter().any(|a| {
            !matches!(a, Action::FocusPanel(panel) if Some(*panel) == self.presentation.console_panel())
                && !passive_action(a)
        });
        let console = self.presentation.console_panel();
        let focuses_console =
            |a: &Action| matches!(a, Action::FocusPanel(panel) if Some(*panel) == console);
        let terminal_action_safe = actions
            .iter()
            .all(|a| focuses_console(a) || passive_action(a));
        let frame_owner = if main_menu_open {
            terminal::FrameOwner::None
        } else if terminal_owner {
            terminal::FrameOwner::Active
        } else if terminal_action_safe && actions.iter().any(focuses_console) {
            terminal::FrameOwner::TakingFocus
        } else {
            terminal::FrameOwner::None
        };
        self.terminal.keyboard_after_draw(
            ui.ctx(),
            frame_owner,
            terminal_ambiguity || self.terminal.changes_owner(),
            popup_was_open,
        );
        // A tab click can coexist with the pointer batch, but not a competing
        // panel/window action. Keep the owner switch and the following input
        // tied to an explicit, stable tab id.
        if let Some(request) = self.terminal.take_request()
            && terminal_action_safe
            && let Some(panel) = console
        {
            match request {
                terminal::Request::NewTab if panel == PanelId::Terminal => {
                    if self.start_terminal(ui.ctx()) {
                        actions.push(Action::FocusPanel(PanelId::Terminal));
                    }
                }
                terminal::Request::Select(id) => {
                    if self.terminal.select_tab(ui.ctx(), id) {
                        actions.push(Action::FocusPanel(panel));
                    }
                }
                terminal::Request::Close(id) => self.terminal.request_close(id, ui.ctx()),
                terminal::Request::Copy(id) if self.terminal.owns(id) => {
                    self.terminal.copy(ui.ctx())
                }
                terminal::Request::Paste(id) if self.terminal.owns(id) => {
                    self.terminal.paste();
                }
                terminal::Request::OpenLink(id) if terminal_owner => {
                    self.terminal.open_link(ui.ctx(), id)
                }
                _ => {}
            }
        }
        if !project::drag::captured(ui.ctx()) {
            for edit in inputs.log_queries {
                if self.presentation.edit_log_query(edit) {
                    ui.ctx().request_repaint();
                }
            }
        }
        self.apply_actions(ui.ctx(), actions);
        if !project::drag::captured(ui.ctx())
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !self.server_preflight.has_conflict()
            && !self.color_preview.progress.opened()
        {
            for edit in inputs.configuration_secrets {
                let effect = self.presentation.dispatch_configuration_secret(edit);
                self.apply_effect(ui.ctx(), effect);
            }
        } else {
            self.presentation.dismiss_configuration_context();
        }
        if !project::drag::captured(ui.ctx())
            && let Some(query) = inputs.resource_query
        {
            let effect = self.presentation.set_resource_query(query);
            self.apply_effect(ui.ctx(), effect);
        }
        for action in inputs.color_actions {
            let effect = self.presentation.dispatch_colors(action);
            self.apply_effect(ui.ctx(), effect);
        }
        self.draw_completion(ui.ctx());
    }

    pub(super) fn apply_editor_batch(
        &mut self,
        context: &Context,
        input: crate::presentation::EditorBatch,
    ) -> bool {
        // Find продвигается только после принятой правки, не после
        // отклонённого или устаревшего намерения UI.
        let owner = editor::surface::widget_id(input.epoch, input.id, input.generation);
        let surrounding = input.commands.iter().any(|command| {
            matches!(
                command,
                crate::presentation::EditorInput::DeleteSurrounding { .. }
            )
        });
        let completion_typing = input.commands.iter().any(|command| {
            matches!(
                command,
                crate::presentation::EditorInput::Type(_)
                    | crate::presentation::EditorInput::Backspace
                    | crate::presentation::EditorInput::ImeCommit(_)
            )
        });
        let completion_guard = self.completion_before_edit(&input);
        let (feedback, navigation) = self
            .presentation
            .apply_editor_batch_with_navigation(input, Instant::now());
        let navigated = !matches!(navigation, Effect::None);
        if navigated {
            self.apply_effect(context, navigation);
        }
        if let Some(guard) = completion_guard {
            if feedback.error.is_none() {
                self.completion_after_edit(guard);
            } else {
                self.completion.close();
            }
        }
        if completion_typing && feedback.text_changed && feedback.error.is_none() && !navigated {
            self.automatic_completion_after_edit();
        }
        if surrounding {
            if !feedback.surrounding_applied || feedback.error.is_some() {
                editor::surface::invalidate_composition(context, owner);
            } else if let Some((target, true)) = self.presentation.editor_input_target()
                && editor::surface::widget_id(target.epoch, target.id, target.generation) == owner
            {
                editor::surface::advance_composition(context, owner, target.revision);
            }
        }
        if feedback.error.is_none()
            && let Some(byte) = feedback.find_resume
        {
            editor::find::resume(context, owner, byte);
        }
        if let Some(text) = feedback.clipboard {
            context.copy_text(text);
        }
        if let Some(text) = feedback.primary {
            context.send_cmd(eframe::egui::OutputCommand::TextSelectionSettled(text));
        }
        if let Some(address) = feedback.link {
            context.open_url(eframe::egui::OpenUrl::new_tab(address));
        }
        if let Some(revision) = feedback.scroll_revision {
            editor::surface::vertical::remember_page(
                context,
                owner,
                feedback.scroll_rows,
                revision,
            );
        }
        navigated || feedback.changed || feedback.error.is_some()
    }

    fn draw_frozen_workbench(&self, ui: &mut Ui, layout: &WorkbenchLayout, model: &WorkbenchModel) {
        ui.scope_builder(UiBuilder::new().disabled(), |ui| {
            ui.set_opacity(1.);
            configuration::cleanup_configuration_secret(ui.ctx(), None);
            let _ = self.draw_workbench(
                ui,
                layout,
                model,
                &mut Vec::new(),
                &mut WorkbenchInputs::default(),
            );
        });
    }

    fn draw_workbench(
        &self,
        ui: &mut Ui,
        layout: &WorkbenchLayout,
        model: &WorkbenchModel,
        actions: &mut Vec<Action>,
        inputs: &mut WorkbenchInputs,
    ) -> Option<editor::DocumentUpdate> {
        #[cfg(test)]
        {
            for (id, rect) in [
                ("workbench.toolbar", Some(layout.toolbar)),
                ("workbench.left-rail", Some(layout.left_rail)),
                ("workbench.right-rail", Some(layout.right_rail)),
                ("workbench.project", layout.project),
                ("workbench.configuration", layout.configuration),
                ("workbench.resources", layout.resources),
                ("workbench.logs", layout.logs),
                ("workbench.editor", Some(layout.editor)),
                ("workbench.terminal", layout.terminal),
                ("workbench.colors", layout.colors),
                ("workbench.status", Some(layout.status)),
            ] {
                if let Some(rect) = rect
                    && rect.is_positive()
                {
                    test_support::ui_lab::observe::region(ui, id, rect);
                }
            }
        }
        self.toolbar(ui, layout.toolbar, &model.toolbar, actions);
        self.rails(
            ui,
            layout.left_rail,
            layout.right_rail,
            &model.rails,
            actions,
        );
        for rect in layout.island_surfaces() {
            island(ui, rect, self.palette);
        }
        if let (Some(rect), Some(panel)) = (layout.project, &model.project) {
            self.project_panel(ui, rect, panel, actions);
        } else if let (Some(rect), Some(panel)) = (layout.project, &model.plugins) {
            self.plugins_panel(ui, rect, panel, actions);
        } else {
            project::drag::cancel(ui.ctx());
        }
        if let (Some(rect), Some(panel)) = (layout.configuration, &model.configuration) {
            self.configuration_panel(ui, rect, panel, actions, &mut inputs.configuration_secrets);
        }
        if let (Some(rect), Some(panel)) = (layout.resources, &model.resources) {
            self.resource_browser_panel(ui, rect, panel, actions, &mut inputs.resource_query);
        }
        if let (Some(rect), Some(panel)) = (layout.logs, &model.logs) {
            self.logs_panel(ui, rect, panel, actions, &mut inputs.log_queries);
        }
        if let (Some(rect), Some(panel)) = (layout.notifications, &model.notifications) {
            self.notifications_panel(ui, rect, panel, actions);
        }
        let update = if project::drag::captured(ui.ctx()) {
            ui.scope_builder(UiBuilder::new().disabled(), |ui| {
                ui.set_opacity(1.);
                let _ = self.editor(ui, layout.editor, &model.editor, &mut Vec::new());
            });
            None
        } else {
            self.editor(ui, layout.editor, &model.editor, actions)
        };
        if let (Some(rect), Some(panel)) = (layout.colors, &model.colors) {
            self.colors_panel(ui, rect, panel, actions, &mut inputs.color_actions);
        }
        if let (Some(rect), Some(panel)) = (layout.terminal, &model.terminal) {
            self.console(ui, rect, panel, actions);
        }
        if let (Some(rect), Some(panel)) = (layout.server, &model.server) {
            self.server_panel(ui, rect, panel, model.server_console_ratio, actions);
        }
        // Если ещё предстоит применить текстовую правку, модель содержит
        // прежнюю версию. Простое движение каретки/выделение не делает
        // анализ устаревшим; незавершённый IME-ввод не валидирован.
        let syntax_current = update.as_ref().is_none_or(|update| {
            update.as_ref().map_or(true, |batch| {
                batch
                    .commands
                    .iter()
                    .all(crate::presentation::EditorInput::permitted_read_only)
            })
        }) && model.editor.document.as_ref().is_none_or(|document| {
            let owner =
                editor::surface::widget_id(document.epoch, document.id, document.generation);
            !editor::surface::composition_active(ui.ctx(), owner)
        });
        if let (Some(rect), Some(panel)) = (layout.problems, &model.problems) {
            self.problems_panel(ui, rect, panel, syntax_current, actions);
        }
        self.status_bar(ui, layout.status, &model.status, actions);
        if let Some(menu) = &model.menu {
            self.main_menu(ui, layout.toolbar.left_bottom(), menu, actions);
        }
        update
    }

    fn release_editor_widgets(&mut self, context: &Context, model: &WorkbenchModel) {
        let current: Vec<_> = model
            .editor
            .tabs
            .iter()
            .filter(|tab| tab.generation != 0)
            .map(|tab| editor::surface::widget_id(model.editor.epoch, tab.id, tab.generation))
            .collect();
        let active = model
            .editor
            .document
            .as_ref()
            .map(|doc| editor::surface::widget_id(doc.epoch, doc.id, doc.generation));
        editor::links::retain_press(context, active);
        context.data_mut(|data| {
            editor::surface::release_inactive(data, active);
            for id in self
                .live_editor_widgets
                .iter()
                .filter(|id| !current.contains(id))
            {
                editor::surface::release_widget(data, *id);
            }
        });
        self.live_editor_widgets = current;
    }
}
