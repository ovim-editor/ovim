use crate::ai::codex_auth::{self, AuthEvent, LoginMethod};
use crate::{KeyCode, KeyEvent};

use super::ai_state::{
    CodexAuthDialog, CodexAuthDialogPhase, CodexAuthDialogSummary, CodexAuthResume,
    PendingCodexAuth,
};
use super::Editor;

fn is_ssh_session() -> bool {
    is_ssh_session_with(|name| std::env::var_os(name))
}

fn is_ssh_session_with(mut value: impl FnMut(&str) -> Option<std::ffi::OsString>) -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .into_iter()
        .any(|name| value(name).is_some_and(|value| !value.is_empty()))
}

impl Editor {
    pub fn codex_auth_dialog_summary(&self) -> Option<CodexAuthDialogSummary> {
        let dialog = self.ai_state.codex_auth_dialog.as_ref()?;
        Some(CodexAuthDialogSummary {
            phase: dialog.phase.clone(),
            detail: dialog.detail.clone(),
            authorize_url: dialog.authorize_url.clone(),
            user_code: dialog.user_code.clone(),
        })
    }

    pub fn has_codex_auth_dialog(&self) -> bool {
        self.ai_state.codex_auth_dialog.is_some()
    }

    pub fn take_pending_external_url(&mut self) -> Option<String> {
        self.ai_state.pending_external_url.take()
    }

    pub(crate) fn maybe_prompt_codex_auth_on_chat_open(&mut self) {
        // The provider may still change; sign in only once it is chosen.
        if self.has_provider_choice_dialog() {
            return;
        }
        let profile_name = self.ai_chat_effective_profile();
        self.ensure_codex_auth_for_profile(&profile_name, CodexAuthResume::None);
    }

    pub(crate) fn ensure_codex_auth_for_chat_submit(&mut self) -> bool {
        let profile_name = self.ai_chat_effective_profile();
        self.ensure_codex_auth_for_profile(&profile_name, CodexAuthResume::SubmitChat)
    }

    fn ensure_codex_auth_for_profile(
        &mut self,
        profile_name: &str,
        resume: CodexAuthResume,
    ) -> bool {
        let uses_codex = self
            .ai_state
            .config
            .resolve_profile(profile_name)
            .is_some_and(|profile| profile.provider.uses_codex_app_server());
        if !uses_codex {
            return true;
        }

        if let Some(dialog) = self.ai_state.codex_auth_dialog.as_mut() {
            if !matches!(resume, CodexAuthResume::None) {
                dialog.resume = resume;
            }
            return false;
        }

        if self.ai_state.codex_account_ready && matches!(resume, CodexAuthResume::SubmitChat) {
            return true;
        }

        self.ai_state.codex_account_ready = false;
        self.ai_state.codex_auth_dialog = Some(CodexAuthDialog {
            phase: CodexAuthDialogPhase::CheckingAccount,
            detail: None,
            authorize_url: None,
            user_code: None,
            resume,
        });
        if cfg!(test) {
            // Unit tests must never start the user's Codex CLI.
            self.handle_codex_auth_event(AuthEvent::Checked(Ok(false)));
        } else {
            self.spawn_codex_auth(None);
        }
        false
    }

    fn spawn_codex_auth(&mut self, method: Option<LoginMethod>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.show_codex_auth_error("Codex sign-in needs an active background runtime.".into());
            return;
        };
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let task = runtime.spawn(async move {
            let outcome = match method {
                Some(method) => AuthEvent::Completed(codex_auth::login(method, &sender).await),
                None => AuthEvent::Checked(codex_auth::check_account().await),
            };
            let _ = sender.send(outcome);
        });
        self.ai_state.pending_codex_auth = Some(PendingCodexAuth { receiver, task });
    }

    fn start_codex_login(&mut self, method: LoginMethod) {
        if let Some(dialog) = self.ai_state.codex_auth_dialog.as_mut() {
            dialog.phase = match method {
                LoginMethod::Browser => CodexAuthDialogPhase::StartingBrowser,
                LoginMethod::DeviceCode => CodexAuthDialogPhase::PreparingDeviceCode,
            };
            dialog.detail = None;
            dialog.authorize_url = None;
            dialog.user_code = None;
        }
        self.spawn_codex_auth(Some(method));
    }

    pub(crate) fn handle_codex_auth_key(&mut self, key: KeyEvent) {
        let phase = self
            .ai_state
            .codex_auth_dialog
            .as_ref()
            .map(|dialog| dialog.phase.clone());
        match (phase, key.code) {
            (_, KeyCode::Esc) => {
                self.ai_state.pending_codex_auth = None;
                self.ai_state.codex_auth_dialog = None;
                self.ai_state.pending_external_url = None;
                self.set_status_message(
                    "Codex sign-in dismissed; your draft and selection were preserved",
                );
            }
            (Some(CodexAuthDialogPhase::Offer | CodexAuthDialogPhase::Error), KeyCode::Enter) => {
                let method = if is_ssh_session() {
                    LoginMethod::DeviceCode
                } else {
                    LoginMethod::Browser
                };
                self.start_codex_login(method);
            }
            (
                Some(CodexAuthDialogPhase::Offer | CodexAuthDialogPhase::Error),
                KeyCode::Char('d' | 'D'),
            ) => {
                self.start_codex_login(LoginMethod::DeviceCode);
            }
            (
                Some(CodexAuthDialogPhase::Offer | CodexAuthDialogPhase::Error),
                KeyCode::Char('b' | 'B'),
            ) => {
                self.start_codex_login(LoginMethod::Browser);
            }
            (Some(CodexAuthDialogPhase::WaitingForBrowser), KeyCode::Char('o' | 'O')) => {
                self.ai_state.pending_external_url = self
                    .ai_state
                    .codex_auth_dialog
                    .as_ref()
                    .and_then(|dialog| dialog.authorize_url.clone());
            }
            _ => {}
        }
    }

    pub fn poll_pending_codex_auth(&mut self) -> bool {
        use tokio::sync::mpsc::error::TryRecvError;

        let Some(pending) = self.ai_state.pending_codex_auth.as_mut() else {
            return false;
        };
        match pending.receiver.try_recv() {
            Ok(event) => self.handle_codex_auth_event(event),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.ai_state.pending_codex_auth = None;
                self.show_codex_auth_error("Codex sign-in task stopped unexpectedly.".into());
            }
        }
        true
    }

    fn handle_codex_auth_event(&mut self, event: AuthEvent) {
        if !matches!(&event, AuthEvent::Prompt(_)) {
            self.ai_state.pending_codex_auth = None;
        }

        match event {
            AuthEvent::Prompt(prompt) => {
                if let Some(dialog) = self.ai_state.codex_auth_dialog.as_mut() {
                    dialog.phase = if prompt.user_code.is_some() {
                        CodexAuthDialogPhase::WaitingForDeviceCode
                    } else {
                        self.ai_state.pending_external_url = Some(prompt.url.clone());
                        CodexAuthDialogPhase::WaitingForBrowser
                    };
                    dialog.authorize_url = Some(prompt.url);
                    dialog.user_code = prompt.user_code;
                }
            }
            AuthEvent::Checked(Ok(false)) => {
                if let Some(dialog) = self.ai_state.codex_auth_dialog.as_mut() {
                    dialog.phase = CodexAuthDialogPhase::Offer;
                    dialog.detail = Some(
                        "Sign in with the installed Codex CLI to use your ChatGPT plan.".into(),
                    );
                }
            }
            AuthEvent::Checked(Ok(true)) | AuthEvent::Completed(Ok(())) => {
                if matches!(event, AuthEvent::Completed(_)) {
                    self.set_status_message("Signed in to Codex");
                }
                self.ai_state.codex_account_ready = true;
                let resume = self
                    .ai_state
                    .codex_auth_dialog
                    .take()
                    .map(|dialog| dialog.resume)
                    .unwrap_or(CodexAuthResume::None);
                self.resume_after_codex_auth(resume);
            }
            AuthEvent::Checked(Err(error)) | AuthEvent::Completed(Err(error)) => {
                self.show_codex_auth_error(error.to_string());
            }
        }
    }

    fn show_codex_auth_error(&mut self, detail: String) {
        self.ai_state.pending_external_url = None;
        if let Some(dialog) = self.ai_state.codex_auth_dialog.as_mut() {
            dialog.phase = CodexAuthDialogPhase::Error;
            dialog.detail = Some(detail);
            dialog.authorize_url = None;
            dialog.user_code = None;
        }
    }

    fn resume_after_codex_auth(&mut self, resume: CodexAuthResume) {
        match resume {
            CodexAuthResume::None => {}
            CodexAuthResume::SubmitChat => {
                if let Err(error) = self.submit_ai_chat_message() {
                    self.set_status_message(format!("Could not resume the chat message: {error}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::chat_types::ChatOpts;
    use crate::mode::Mode;
    use crate::Modifiers;

    fn codex_editor() -> Editor {
        let mut editor = Editor::default();
        let profile = editor.ai_state.active_profile.clone();
        editor
            .ai_state
            .config
            .profiles
            .get_mut(&profile)
            .expect("default profile")
            .provider = crate::ai::AiProviderKind::Codex;
        editor
    }

    #[test]
    fn escape_dismisses_dialog_without_touching_drafts() {
        let mut editor = Editor::default();
        editor.open_ai_chat(ChatOpts::default()).expect("open chat");
        editor.ai_state.chat.as_mut().expect("chat").input = "rewrite this".into();
        editor.ai_state.codex_auth_dialog = Some(CodexAuthDialog {
            phase: CodexAuthDialogPhase::Offer,
            detail: None,
            authorize_url: None,
            user_code: None,
            resume: CodexAuthResume::None,
        });
        editor.handle_codex_auth_key(KeyEvent {
            code: KeyCode::Esc,
            modifiers: Modifiers::NONE,
        });
        assert!(!editor.has_codex_auth_dialog());
        assert_eq!(
            editor.ai_state.chat.as_ref().expect("chat").input,
            "rewrite this"
        );
    }

    #[test]
    fn reopen_queues_the_same_authorization_url() {
        let mut editor = Editor::default();
        editor.ai_state.codex_auth_dialog = Some(CodexAuthDialog {
            phase: CodexAuthDialogPhase::WaitingForBrowser,
            detail: None,
            authorize_url: Some("https://example.test/login".into()),
            user_code: None,
            resume: CodexAuthResume::None,
        });
        editor.handle_codex_auth_key(KeyEvent {
            code: KeyCode::Char('o'),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(
            editor.take_pending_external_url().as_deref(),
            Some("https://example.test/login")
        );
    }

    #[test]
    fn opening_codex_chat_prompts_contextually() {
        let mut editor = codex_editor();
        editor.open_ai_chat(ChatOpts::default()).unwrap();
        assert_eq!(editor.mode(), Mode::AiChat);
        assert_eq!(
            editor.codex_auth_dialog_summary().unwrap().phase,
            CodexAuthDialogPhase::Offer
        );
    }

    #[test]
    fn chat_submit_is_guarded_before_consuming_the_draft_or_allocating_a_turn() {
        let mut editor = codex_editor();
        editor.open_ai_chat(ChatOpts::default()).unwrap();
        let chat = editor.ai_state.chat.as_mut().unwrap();
        chat.input = "inspect this project".into();
        chat.input_cursor = chat.input.len();

        editor.submit_ai_chat_message().unwrap();

        let chat = editor.ai_state.chat.as_ref().unwrap();
        assert_eq!(chat.input, "inspect this project");
        assert!(chat.runtime_turn.is_none());
        assert!(chat.pending_job.is_none());
        assert!(matches!(
            editor
                .ai_state
                .codex_auth_dialog
                .as_ref()
                .map(|dialog| &dialog.resume),
            Some(CodexAuthResume::SubmitChat)
        ));
    }

    #[test]
    fn existing_codex_account_skips_the_login_offer() {
        let mut editor = codex_editor();
        editor.open_ai_chat(ChatOpts::default()).unwrap();
        editor.handle_codex_auth_event(AuthEvent::Checked(Ok(true)));

        assert!(!editor.has_codex_auth_dialog());
        assert!(editor.ensure_codex_auth_for_chat_submit());
    }

    #[test]
    fn managed_browser_prompt_queues_the_codex_link() {
        let mut editor = codex_editor();
        editor.open_ai_chat(ChatOpts::default()).unwrap();

        editor.handle_codex_auth_event(AuthEvent::Prompt(codex_auth::LoginPrompt {
            url: "https://example.test/login".into(),
            user_code: None,
        }));

        let summary = editor.codex_auth_dialog_summary().unwrap();
        assert_eq!(summary.phase, CodexAuthDialogPhase::WaitingForBrowser);
        assert_eq!(editor.take_pending_external_url(), summary.authorize_url);
    }

    #[test]
    fn auth_dialog_captures_mode_keys_globally() {
        let mut editor = codex_editor();
        editor.open_ai_chat(ChatOpts::default()).unwrap();
        editor.set_mode(Mode::Normal);

        crate::editor::InputHandler::handle_key_event(
            &mut editor,
            KeyEvent {
                code: KeyCode::Char('i'),
                modifiers: Modifiers::NONE,
            },
        )
        .unwrap();

        assert_eq!(editor.mode(), Mode::Normal);
        assert!(editor.has_codex_auth_dialog());
    }

    #[test]
    fn ssh_detection_accepts_any_nonempty_ssh_marker() {
        let detected =
            is_ssh_session_with(|name| (name == "SSH_CONNECTION").then(|| "client server".into()));
        assert!(detected);
        assert!(!is_ssh_session_with(|_| None));
        assert!(!is_ssh_session_with(|_| Some("".into())));
    }

    #[test]
    fn dialog_summary_exposes_device_code_without_internal_polling_state() {
        let mut editor = Editor::default();
        editor.ai_state.codex_auth_dialog = Some(CodexAuthDialog {
            phase: CodexAuthDialogPhase::WaitingForDeviceCode,
            detail: None,
            authorize_url: Some("https://auth.example/device".into()),
            user_code: Some("ABCD-EFGH".into()),
            resume: CodexAuthResume::None,
        });

        let summary = editor.codex_auth_dialog_summary().unwrap();
        assert_eq!(
            summary.authorize_url.as_deref(),
            Some("https://auth.example/device")
        );
        assert_eq!(summary.user_code.as_deref(), Some("ABCD-EFGH"));
    }
}
