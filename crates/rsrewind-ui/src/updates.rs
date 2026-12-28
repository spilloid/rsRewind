//! Explicit, user-assisted update checks through the OS browser.

use iced::futures::channel::oneshot;
use iced::widget::{button, column, text};
use iced::{Element, Task};
use std::process::{Command, Stdio};

const RELEASES: &str = "https://github.com/spilloid/rsRewind/releases";

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Check,
    Opened(Result<(), String>),
}

#[derive(Default)]
pub(crate) struct Updates {
    checking: bool,
    status: Option<String>,
}

impl Updates {
    pub(crate) fn view(&self) -> Element<'_, Message> {
        let check = button(if self.checking {
            "Opening…"
        } else {
            "Check now"
        });
        let check = if self.checking {
            check
        } else {
            check.on_press(Message::Check)
        };
        let mut body = column![
            text("Updates").size(20),
            text(format!("Current version {}", env!("CARGO_PKG_VERSION"))),
            text("Manual checks"),
            text("Check now opens the official GitHub releases and notes in your browser. GitHub receives normal browser connection information."),
            check,
            text("Background checks and automatic installation require a signed desktop update feed."),
            text("Choose the package for your system and existing installation. If a package manager installed rsRewind, use it to update."),
        ].spacing(10);
        if let Some(status) = &self.status {
            body = body.push(text(status.clone()));
        }
        body.into()
    }

    pub(crate) fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Check if !self.checking => {
                self.checking = true;
                self.status = None;
                let (tx, rx) = oneshot::channel();
                let spawned = std::thread::Builder::new()
                    .name("rsrewind-open-releases".into())
                    .spawn(move || {
                        let _ = tx.send(open_releases());
                    });
                if let Err(error) = spawned {
                    self.checking = false;
                    self.status = Some(format!("Couldn't open the release page. {error}"));
                    return Task::none();
                }
                Task::perform(
                    async move {
                        rx.await
                            .unwrap_or_else(|_| Err("Couldn't open the release page.".into()))
                    },
                    Message::Opened,
                )
            }
            Message::Check => Task::none(),
            Message::Opened(result) => {
                self.checking = false;
                self.status = Some(
                    result
                        .err()
                        .unwrap_or_else(|| "Release page sent to your browser.".into()),
                );
                Task::none()
            }
        }
    }
}

fn open_releases() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let launcher = "/usr/bin/open";
    #[cfg(target_os = "linux")]
    let launcher = "xdg-open";
    #[cfg(windows)]
    let launcher = "explorer.exe";

    let status = Command::new(launcher)
        .arg(RELEASES)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| format!("Couldn't open {RELEASES}. {error}"))?;
    // Explorer can forward to the running shell and exit with code 1.
    if cfg!(windows) || status.success() {
        Ok(())
    } else {
        Err(format!(
            "Couldn't open {RELEASES}. Try the address in your browser."
        ))
    }
}
