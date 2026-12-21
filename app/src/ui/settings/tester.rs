//! Updates and Report a Bug, in the Gravecord group of the settings sidebar. Not part of the pinned client (its updater
//! has no page: the title bar button is all it shows), so there is no capture to match: the pages are built from the
//! settings layer's own pieces (headings, rows, radio dots, buttons, tokens) so they read as part of it.
//!
//! Updates shows what `crate::updater` is doing, which the official client keeps silent about: the version, a check
//! running or failed, the download's progress, Restart to Update once it is verified, and the channel (Stable, or
//! Nightly for every tester build). Report a Bug names the log files and who to send them to.

use super::i18n::{is_ru, tr};
use super::render::radio_dot;
use super::{ButtonKind, button, color, divider};
use crate::ui::{Root, motion};
use crate::updater::{self, Channel, State};
use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, InteractiveElement as _, MouseButton,
    SharedString, StatefulInteractiveElement as _, div, prelude::*, px, rgba,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often Settings > Shadowcord refreshes the process's private working set while visible.
const MEMORY_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// Where testers open an issue: the update repository's new-issue page (`updater::repository`).
pub(crate) fn issues_url() -> String {
    format!("{}/issues/new", updater::repository().trim_end_matches('/'))
}

/// The repository's releases page ("All releases").
pub(crate) fn releases_url() -> String {
    format!("{}/releases", updater::repository().trim_end_matches('/'))
}

/// Live private working set sample and its cancellable 2-second refresh task.
#[derive(Default)]
pub(in crate::ui) struct MemoryMonitor {
    pub(in crate::ui) bytes: Option<u64>,
    task: Option<gpui::Task<()>>,
}

impl MemoryMonitor {
    /// Drops any running refresh task immediately so no timer remains after leaving the page or hiding the window.
    pub(in crate::ui) fn stop(&mut self) {
        self.task = None;
    }
}

/// Formats private working set bytes as rounded MiB ("214 MB"), matching Task Manager's MB units.
pub(crate) fn format_memory_mb(bytes: u64) -> String {
    let mb = bytes.saturating_add(1 << 19) >> 20;
    format!("{mb} MB")
}

/// Where testers can contact the maintainer with bug reports and logs in Telegram.
pub(crate) const TELEGRAM_URL: &str = "https://t.me/shadxwbxrn244";
/// Maintainer's Discord username for bug reports and logs.
pub(crate) const DISCORD_HANDLE: &str = "shadxwbxrn244";

fn heading(text: &'static str) -> AnyElement {
    div()
        .pb(px(20.))
        .text_size(px(24.))
        .line_height(px(32.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-strong"))
        .child(text)
        .into_any_element()
}

fn label(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-strong"))
        .child(text.into())
}

fn subtle(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(px(18.))
        .text_color(color("--text-subtle"))
        .child(text.into())
}

/// A row: label and description on the left, the controls at the end.
fn row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    controls: Vec<AnyElement>,
) -> AnyElement {
    let description: SharedString = description.into();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label(title))
                .when(!description.is_empty(), |this| {
                    this.child(subtle(description))
                }),
        )
        .child(div().flex_none().flex().gap(px(8.)).children(controls))
        .into_any_element()
}

fn pressable(id: &'static str, text: &'static str, kind: ButtonKind) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("{id}-press")))
        .flex_none()
        .child(button(id, text, kind))
}

/// The tester build's tag beside the version.
fn tag(text: &'static str) -> AnyElement {
    div()
        .px(px(6.))
        .h(px(18.))
        .rounded(px(4.))
        .bg(color("--background-brand"))
        .flex()
        .items_center()
        .text_size(px(12.))
        .font_weight(FontWeight(600.))
        .text_color(gpui::white())
        .child(text)
        .into_any_element()
}

/// "Last checked at 18:30" in local time.
fn checked_at(seconds: u64) -> String {
    use chrono::TimeZone as _;
    chrono::Local
        .timestamp_opt(seconds as i64, 0)
        .single()
        .map(|time| {
            let hhmm = time.format("%H:%M");
            if is_ru() {
                format!("Последняя проверка в {hhmm}.")
            } else {
                format!("Last checked at {hhmm}.")
            }
        })
        .unwrap_or_default()
}

/// The status line of the Updates page: its title and description, from the updater's state and status.
pub(crate) fn status_text(state: &State, status: &updater::Status) -> (String, String) {
    let checked = status.last_checked.map(checked_at).unwrap_or_default();
    let ru = is_ru();
    match state {
        State::Ready { version } => {
            let desc = if let Some((done, total)) = status.progress {
                let pct = done.saturating_mul(100) / total.max(1);
                let mb = total as f64 / 1_000_000.;
                if ru {
                    format!(
                        "Загрузка новой версии ({pct}% из {mb:.1} МБ). Перезапустите клиент для установки {version}."
                    )
                } else {
                    format!(
                        "Downloading newer version ({pct}% of {mb:.1} MB). Restart to install {version}."
                    )
                }
            } else if status.checking {
                tr(
                    "Checking for a newer update... Restart to install this version.",
                    "Проверка более нового обновления... Перезапустите клиент, чтобы установить эту версию.",
                )
                .to_owned()
            } else if let Some(error) = &status.error {
                let error = updater::format_status_error(error, ru);
                if ru {
                    format!("Перезапустите клиент для установки. Ошибка последней проверки: {error}. {checked}")
                } else {
                    format!("Restart to install it. Last check failed: {error}. {checked}")
                }
                .trim()
                .to_owned()
            } else if status.last_checked.is_some() {
                if ru {
                    format!("Перезапустите клиент для установки. Shadowcord откроется снова автоматически. {checked}")
                } else {
                    format!("Restart to install it. Shadowcord opens again on its own. {checked}")
                }
            } else {
                tr(
                    "Restart to install it. Shadowcord opens again on its own.",
                    "Перезапустите клиент для установки. Shadowcord откроется снова автоматически.",
                )
                .to_owned()
            };
            let title = if ru {
                format!("Версия {version} готова")
            } else {
                format!("Version {version} is ready")
            };
            (title, desc)
        }
        State::Downloading { version } => {
            let progress = status.progress.map_or(String::new(), |(done, total)| {
                let pct = done.saturating_mul(100) / total.max(1);
                let mb = total as f64 / 1_000_000.;
                if ru {
                    format!(" {pct}% из {mb:.1} МБ.")
                } else {
                    format!(" {pct}% of {mb:.1} MB.")
                }
            });
            let title = if ru {
                format!("Загрузка версии {version}")
            } else {
                format!("Downloading version {version}")
            };
            let desc = format!(
                "{}{progress}",
                tr(
                    "Checked and verified before it can be installed.",
                    "Проверяется подпись перед установкой."
                )
            );
            (title, desc)
        }
        State::NotAvailable if status.checking => (
            tr("Checking for updates", "Проверка обновлений").to_owned(),
            String::new(),
        ),
        State::NotAvailable if status.not_installed && cfg!(target_os = "linux") => (
            tr("Updates need the AppImage", "Для обновлений нужен AppImage").to_owned(),
            tr(
                "This copy was not started from the AppImage, so it is updated by the package or archive it came from.",
                "Эта копия запущена не из AppImage, поэтому она обновляется через пакет или архив.",
            )
            .to_owned(),
        ),
        State::NotAvailable if status.not_installed => (
            tr(
                "Updates need the installed app",
                "Для обновлений нужна установленная версия",
            )
            .to_owned(),
            tr(
                "This copy was not started from an install (shadowcord-setup.exe), so it cannot replace itself.",
                "Эта копия не установлена через shadowcord-setup.exe (portable), поэтому не может обновиться автоматически.",
            )
            .to_owned(),
        ),
        State::NotAvailable => match &status.error {
            Some(error) => {
                let error = updater::format_status_error(error, ru);
                (
                    tr("The last check failed", "Последняя проверка не удалась").to_owned(),
                    format!("{error}. {checked}").trim().to_owned(),
                )
            }
            None if status.last_checked.is_some() => (
                tr("Shadowcord is up to date", "Установлена актуальная версия Shadowcord")
                    .to_owned(),
                checked,
            ),
            None => (
                tr(
                    "Updates are checked every hour",
                    "Обновления проверяются каждый час",
                )
                .to_owned(),
                String::new(),
            ),
        },
    }
}

/// The log files a bug report needs, as (title, description, path, whether it is a folder).
pub(crate) fn report_files() -> Vec<(&'static str, &'static str, PathBuf, bool)> {
    let Some(data) = crate::storage::data_dir() else {
        return Vec::new();
    };
    vec![
        (
            tr("App logs", "Логи приложения"),
            tr(
                "What the app did, one file per start (the newest five are kept).",
                "Журнал работы приложения: один файл на запуск (хранятся 5 последних).",
            ),
            crate::logging::tester_folder().unwrap_or_else(|| data.join("logs")),
            true,
        ),
        (
            tr("Crash log", "Лог сбоев"),
            tr(
                "Written when the app closes on an error.",
                "Записывается при аварийном завершении работы.",
            ),
            data.join("panic.log"),
            false,
        ),
        (
            tr("Voice logs", "Логи голоса"),
            tr(
                "Written while Debug Logging is on in Voice & Video > Advanced.",
                "Записываются, когда в разделе «Голос и видео > Расширенные» включён журнал отладки.",
            ),
            data.join("voice"),
            true,
        ),
    ]
}

/// Shows a file in Explorer (a folder opens; a file is selected in its folder). A capture run only logs it.
fn reveal(path: &Path, cx: &mut gpui::App) {
    if crate::storage::is_capture_run() {
        tracing::info!("report a bug: reveal (capture no-op)");
        return;
    }
    if path.is_dir() {
        cx.open_with_system(path);
    } else {
        cx.reveal_path(path);
    }
}

impl Root {
    /// Whether the Shadowcord overview page (`Page::Mods`) is open and the window is visible so memory refreshes.
    pub(in crate::ui) fn shadowcord_memory_active(&self, window_visible: bool) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|open| open.page == super::Page::Mods)
            && window_visible
    }

    /// Starts or cancels the 2-second private working set refresh task based on page and window visibility.
    pub(in crate::ui) fn sync_shadowcord_memory_timer(
        &mut self,
        window_visible: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync_soft_cap_watcher(cx);
        if !self.shadowcord_memory_active(window_visible) {
            self.settings_extra.memory.stop();
            return;
        }
        if self.settings_extra.memory.task.is_some() {
            return;
        }
        let sample = crate::mem_report::private_working_set();
        self.settings_extra.memory.bytes = sample;
        if sample.is_none() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(MEMORY_REFRESH_INTERVAL)
                    .await;
                let next = crate::mem_report::private_working_set();
                let keep = this
                    .update(cx, |this, cx| {
                        if !this.shadowcord_memory_active(motion::window_visible()) {
                            this.settings_extra.memory.stop();
                            return false;
                        }
                        let prev_text = this.settings_extra.memory.bytes.map(format_memory_mb);
                        let next_text = next.map(format_memory_mb);
                        this.settings_extra.memory.bytes = next;
                        if prev_text != next_text {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
        self.settings_extra.memory.task = Some(task);
    }

    pub(super) fn updates_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let state = updater::state();
        let status = updater::status();
        let (title, description) = status_text(&state, &status);
        let check = |cx: &mut Context<Self>| {
            pressable(
                "updates-check",
                tr("Check for Updates", "Проверить обновления"),
                ButtonKind::Secondary,
            )
                .when(status.checking, |this| this.opacity(0.5))
                .on_click(cx.listener(|_, _, _, cx| {
                    updater::request_check();
                    cx.notify();
                }))
                .into_any_element()
        };
        // A ready update keeps the check beside the restart: it can still be replaced by a newer one.
        let actions = match state {
            State::Ready { .. } => vec![
                pressable(
                    "updates-restart",
                    tr("Restart to Update", "Перезапустить для обновления"),
                    ButtonKind::Primary,
                )
                    .on_click(cx.listener(|this, _, _, cx| this.update_clicked(cx)))
                    .into_any_element(),
                check(cx),
            ],
            State::Downloading { .. } => vec![div().into_any_element()],
            State::NotAvailable => vec![check(cx)],
        };
        let version = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(label(format!(
                "{} {}",
                tr("Version", "Версия"),
                updater::current_version()
            )))
            .when(updater::tester_build(), |this| {
                this.child(tag(tr("TESTER", "ТЕСТ")))
            })
            .into_any_element();
        let channel = updater::channel();
        let choice =
            |id: &'static str, choice: Channel, name: &'static str, about: &'static str| {
                div()
                    .id(id)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(color("--background-mod-subtle"))
                    .hover(|this| this.bg(color("--background-mod-normal")))
                    .child(radio_dot(channel == choice))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(label(name))
                            .child(subtle(about)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if updater::channel() != choice {
                            if choice == Channel::Nightly {
                                this.confirm_nightly_switch = true;
                            } else {
                                updater::set_channel(choice);
                            }
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            };
        let repo = updater::repository().trim_start_matches("https://");
        let feed = if is_ru() {
            let pkg = if cfg!(target_os = "linux") {
                "AppImage"
            } else {
                "установщик"
            };
            format!(
                "Обновления загружаются из релизов {repo}; устанавливается только {pkg}, подписанный ключом релиза."
            )
        } else {
            format!(
                "Updates come from the releases of {repo}, and only {} signed with the release key is installed.",
                if cfg!(target_os = "linux") {
                    "an AppImage"
                } else {
                    "a setup"
                }
            )
        };
        let mut sections = vec![
            heading(tr("Updates", "Обновления")),
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(version)
                .child(row(title, description, actions))
                .into_any_element(),
        ];

        let current = updater::current_version();
        if let Some((notes_heading, bullets)) =
            updater::notes::notes_for_display(&current, &state, status.release_notes.as_ref())
        {
            let localized_heading = if is_ru() {
                if notes_heading == "New in this version" {
                    "Новое в этой версии".to_owned()
                } else if let Some(next) = notes_heading.strip_prefix("New in ") {
                    format!("Новое в {next}")
                } else {
                    notes_heading
                }
            } else {
                notes_heading
            };
            let all_releases = div()
                .id("updates-all-releases")
                .flex_none()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-link"))
                .when(self.underline_links(), |link| link.underline())
                .hover(|s| s.underline())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_open_url(&releases_url(), cx);
                }))
                .child(tr("All releases", "Все релизы"));

            sections.push(divider());
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .line_height(px(24.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-strong"))
                                    .child(localized_heading),
                            )
                            .child(all_releases),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .children(bullets.into_iter().map(|item| {
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(10.))
                                    .pl(px(4.))
                                    .child(
                                        div()
                                            .mt(px(7.))
                                            .size(px(5.))
                                            .rounded_full()
                                            .flex_none()
                                            .bg(color("--text-subtle")),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_size(px(14.))
                                            .line_height(px(20.))
                                            .text_color(color("--text-default"))
                                            .child(SharedString::from(item)),
                                    )
                            })),
                    )
                    .into_any_element(),
            );
        }

        sections.extend([
            divider(),
            heading(tr("Channel", "Канал обновлений")),
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(choice(
                    "updates-channel-stable",
                    Channel::Stable,
                    tr("Stable", "Стабильный"),
                    tr("The releases everyone gets.", "Основные релизы для всех пользователей."),
                ))
                .child(choice(
                    "updates-channel-nightly",
                    Channel::Nightly,
                    tr("Nightly", "Ночной (Nightly)"),
                    tr(
                        "Every tester build as soon as it is published. Newer, and with newer bugs: send them in from Report a Bug.",
                        "Тестовые сборки сразу после публикации. Свежее, но возможны новые ошибки — отправляйте их через «Сообщить об ошибке».",
                    ),
                ))
                .child(div().pt(px(8.)).child(subtle(feed)))
                .into_any_element(),
        ]);
        sections
    }

    pub(super) fn report_bug_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let logging = crate::logging::tester_folder().is_some();
        let intro = div()
            .p(px(16.))
            .rounded(px(8.))
            .bg(color("--background-mod-subtle"))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(label(tr("Something went wrong?", "Что-то пошло не так?")))
            .child(subtle(if is_ru() {
                "Откройте тикет на GitHub Issues (достаточно бесплатного аккаунта) и приложите файлы ниже, либо отправьте их в Telegram (t.me/shadxwbxrn244) или в Discord (shadxwbxrn244). Опишите, что вы делали и что произошло; скриншот или видео тоже помогут. В логах нет паролей или токенов."
            } else {
                "Open an issue on GitHub Issues (a free GitHub account is enough) and attach the files below, or send them on Telegram (t.me/shadxwbxrn244) or Discord (shadxwbxrn244). Say what you did and what happened; a screenshot or video helps too. The logs say what the app did; they hold no password or token."
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .pt(px(4.))
                    .child(
                        pressable(
                            "report-open-issues",
                            tr("Open GitHub Issues", "Открыть GitHub Issues"),
                            ButtonKind::Primary,
                        ).on_click(
                            cx.listener(|_, _, _, cx| {
                                if crate::storage::is_capture_run() {
                                    tracing::info!("report a bug: issues (capture no-op)");
                                } else {
                                    cx.open_url(&issues_url());
                                }
                            }),
                        ),
                    )
                    .child(
                        pressable(
                            "report-open-telegram",
                            tr("Open Telegram", "Открыть Telegram"),
                            ButtonKind::Secondary,
                        )
                            .on_click(cx.listener(|_, _, _, cx| {
                                if crate::storage::is_capture_run() {
                                    tracing::info!("report a bug: telegram (capture no-op)");
                                } else {
                                    cx.open_url(TELEGRAM_URL);
                                }
                            })),
                    )
                    .child(
                        pressable(
                            "report-copy-discord",
                            tr("Copy Discord", "Копировать Discord"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                DISCORD_HANDLE.to_owned(),
                            ));
                            this.put_app_toast(
                                tr(
                                    "Copied Discord: shadxwbxrn244",
                                    "Discord скопирован: shadxwbxrn244",
                                )
                                .to_owned(),
                                true,
                                cx,
                            );
                        })),
                    ),
            )
            .into_any_element();
        // The whole version and commit: a report has to say which build it is about.
        let build = format!(
            "{} ({})",
            updater::current_version(),
            crate::provenance::short()
        );
        let copied = build.clone();
        let version = row(
            tr("Version", "Версия"),
            build,
            vec![
                pressable(
                    "report-copy-version",
                    tr("Copy", "Копировать"),
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    this.put_app_toast(
                        tr("Copied!", "Скопировано!").to_owned(),
                        true,
                        cx,
                    );
                }))
                .into_any_element(),
            ],
        );
        let files: Vec<AnyElement> = report_files()
            .into_iter()
            .enumerate()
            .map(|(index, (title, about, path, _))| {
                let shown = path.display().to_string();
                let (open, copy) = (path.clone(), shown.clone());
                let id = |name: &str| SharedString::from(format!("report-{name}-{index}"));
                let description = if index == 0 && !logging {
                    tr(
                        "Off: only tester builds keep one. Turn it on below, then do what went wrong again.",
                        "Отключено: в обычных сборках логи не сохраняются. Включите тумблер ниже и воспроизведите проблему.",
                    )
                    .to_owned()
                } else {
                    format!("{about}\n{shown}")
                };
                row(
                    title,
                    description,
                    vec![
                        div()
                            .id(id("open"))
                            .child(button(
                                id("open-button"),
                                tr("Open Folder", "Открыть папку"),
                                ButtonKind::Secondary,
                            ))
                            .on_click(cx.listener(move |_, _, _, cx| reveal(&open, cx)))
                            .into_any_element(),
                        div()
                            .id(id("copy"))
                            .child(button(
                                id("copy-button"),
                                tr("Copy Path", "Копировать путь"),
                                ButtonKind::Secondary,
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                this.put_app_toast(
                                    tr("Copied!", "Скопировано!").to_owned(),
                                    true,
                                    cx,
                                );
                            }))
                            .into_any_element(),
                    ],
                )
            })
            .collect();
        let keep = (!updater::tester_build()).then(|| {
            row(
                tr("Keep a log file", "Сохранять файл логов"),
                tr(
                    "Tester builds always keep one. Here it starts now and on every start until it is turned off.",
                    "В тестовых сборках запись включена всегда. Здесь запись включится сразу и будет работать при каждом запуске, пока вы её не отключите.",
                ),
                vec![
                    super::render::plain_switch(
                        "report-keep-log".into(),
                        logging,
                        |_, on| set_keep_log(on),
                        cx,
                    )
                    .into_any_element(),
                ],
            )
        });
        vec![
            heading(tr("Report a Bug", "Сообщить об ошибке")),
            intro,
            div().h(px(24.)).into_any_element(),
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(version)
                .children(files)
                .children(keep)
                .into_any_element(),
        ]
    }

    pub(in crate::ui) fn dismiss_first_run_tips(&mut self) -> bool {
        if !self.first_run_tips_open {
            return false;
        }
        self.first_run_tips_open = false;
        crate::storage::set("shadowcordFirstRunTipsSeen", serde_json::json!(true));
        true
    }

    pub(in crate::ui) fn first_run_tips_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.first_run_tips_open {
            return None;
        }
        let card = div()
            .id("first-run-tips-card")
            .occlude()
            .w(px(480.))
            .max_w_full()
            .rounded(px(12.))
            .bg(color("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .shadow(vec![crate::ui::shadow_high()])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(label(tr("Set up Shadowcord", "Настроить Shadowcord")))
                    .child(subtle(tr(
                        "Choose whether to keep top channel tabs and clip recording enabled. Both can be changed anytime in Settings.",
                        "Выберите, оставить ли верхние вкладки каналов и фоновую запись клипов включёнными. Оба параметра можно изменить позже в Настройках.",
                    )))
                    .child(row(
                        tr("Tabs on top", "Вкладки сверху"),
                        tr(
                            "Channel and chat tabs along the top of the window. Disabling simplifies the layout and saves memory.",
                            "Панель вкладок каналов и чатов сверху окна. Выключение упрощает интерфейс и экономит память.",
                        ),
                        vec![
                            super::render::plain_switch(
                                "first-run-tabs".into(),
                                self.first_run_tabs,
                                |this, on| {
                                    this.first_run_tabs = on;
                                },
                                cx,
                            )
                            .into_any_element(),
                        ],
                    ))
                    .child(row(
                        tr("Clip recording", "Запись клипов"),
                        tr(
                            "Rolling capture buffer for game and stream clips. Keep off if you don't save clips.",
                            "Кольцевой буфер записи клипов для игр и стримов. Если вы не пользуетесь клипами, лучше выключить.",
                        ),
                        vec![
                            super::render::plain_switch(
                                "first-run-clips".into(),
                                self.first_run_clips,
                                |this, on| {
                                    this.first_run_clips = on;
                                },
                                cx,
                            )
                            .into_any_element(),
                        ],
                    )),
            )
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .bg(color("--background-base-lower"))
                    .rounded_b(px(12.))
                    .border_t_1()
                    .border_color(color("--border-subtle"))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        pressable(
                            "first-run-tips-disable-both",
                            tr("Disable both", "Отключить оба"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.first_run_tabs = false;
                            this.first_run_clips = false;
                            this.set_desktop_tabs_enabled(false, cx);
                            if this.clips.clips_enabled() {
                                this.clips.set_clips_enabled(false);
                            }
                            this.dismiss_first_run_tips();
                            cx.notify();
                        })),
                    )
                    .child(
                        pressable(
                            "first-run-tips-later",
                            tr("Later", "Позже"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_first_run_tips();
                            cx.notify();
                        })),
                    )
                    .child(
                        pressable(
                            "first-run-tips-save",
                            tr("Save", "Сохранить"),
                            ButtonKind::Primary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_desktop_tabs_enabled(this.first_run_tabs, cx);
                            if this.first_run_clips != this.clips.clips_enabled() {
                                this.clips.set_clips_enabled(this.first_run_clips);
                            }
                            this.dismiss_first_run_tips();
                            cx.notify();
                        })),
                    ),
            );

        Some(
            div()
                .id("first-run-tips-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba(0x000000b3))
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dismiss_first_run_tips();
                    cx.notify();
                }))
                .child(card)
                .into_any_element(),
        )
    }

    pub(in crate::ui) fn dismiss_nightly_guide(&mut self) -> bool {
        if !self.nightly_guide_open {
            return false;
        }
        self.nightly_guide_open = false;
        crate::storage::set("shadowcordNightlyGuideSeen", serde_json::json!(true));
        true
    }

    pub(in crate::ui) fn nightly_confirm_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.confirm_nightly_switch {
            return None;
        }
        let card = div()
            .id("nightly-confirm-card")
            .occlude()
            .w(px(460.))
            .max_w_full()
            .rounded(px(12.))
            .bg(color("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .shadow(vec![crate::ui::shadow_high()])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(label(tr(
                        "Switch to Nightly builds?",
                        "Перейти на канал Nightly?",
                    )))
                    .child(subtle(tr(
                        "Nightly releases are built directly from the latest code and may contain unfinished features or new bugs. If anything breaks, please attach logs from Settings → Report a Bug (GitHub Issues, Telegram t.me/shadxwbxrn244, or Discord shadxwbxrn244).",
                        "Ночные сборки (Nightly) выходят прямо из свежего кода и могут содержать нестабильные изменения или новые ошибки. Если что-то пойдёт не так, приложите логи из раздела «Настройки → Сообщить об ошибке» (GitHub Issues, Telegram t.me/shadxwbxrn244 или Discord shadxwbxrn244).",
                    ))),
            )
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .bg(color("--background-base-lower"))
                    .rounded_b(px(12.))
                    .border_t_1()
                    .border_color(color("--border-subtle"))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        pressable(
                            "nightly-confirm-cancel",
                            tr("Cancel", "Отмена"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_nightly_switch = false;
                            cx.notify();
                        })),
                    )
                    .child(
                        pressable(
                            "nightly-confirm-accept",
                            tr("Switch to Nightly", "Перейти на Nightly"),
                            ButtonKind::Primary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_nightly_switch = false;
                            updater::set_channel(Channel::Nightly);
                            cx.notify();
                        })),
                    ),
            );

        Some(
            gpui::deferred(
                div()
                    .id("nightly-confirm-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x000000b3))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_nightly_switch = false;
                        cx.notify();
                    }))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    pub(in crate::ui) fn nightly_guide_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.nightly_guide_open {
            return None;
        }
        let card = div()
            .id("nightly-guide-card")
            .occlude()
            .w(px(480.))
            .max_w_full()
            .rounded(px(12.))
            .bg(color("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .shadow(vec![crate::ui::shadow_high()])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(label(tr(
                        "Welcome to Shadowcord Nightly",
                        "Добро пожаловать в Shadowcord Nightly",
                    )))
                    .child(subtle(tr(
                        "You are running a Nightly test build. If you hit a bug or crash, your diagnostic logs are saved automatically.",
                        "Вы запустили тестовую сборку Nightly. Если столкнётесь с ошибкой или вылетом, диагностические логи уже сохраняются автоматически.",
                    )))
                    .child(subtle(tr(
                        "Where to find logs: open Settings → Report a Bug. There you can open the app logs, crash log (panic.log), and voice logs folders or copy their paths.",
                        "Где найти логи: откройте «Настройки → Сообщить об ошибке». Там есть кнопки для открытия папок с логами приложения, сбоев (panic.log) и голоса, а также копирования путей.",
                    )))
                    .child(subtle(tr(
                        "How to send: attach the log files in GitHub Issues or send them to Telegram (t.me/shadxwbxrn244) or Discord (shadxwbxrn244). No passwords or tokens are logged.",
                        "Как отправить: приложите файлы логов в GitHub Issues или отправьте в Telegram (t.me/shadxwbxrn244) или Discord (shadxwbxrn244). Пароли и токены в логи не попадают.",
                    ))),
            )
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .bg(color("--background-base-lower"))
                    .rounded_b(px(12.))
                    .border_t_1()
                    .border_color(color("--border-subtle"))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        pressable(
                            "nightly-guide-report",
                            tr("Open Report a Bug", "Открыть «Сообщить об ошибке»"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_nightly_guide();
                            this.open_settings_page("report-a-bug", cx);
                        })),
                    )
                    .child(
                        pressable(
                            "nightly-guide-ok",
                            tr("Got it", "Понятно"),
                            ButtonKind::Primary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_nightly_guide();
                            cx.notify();
                        })),
                    ),
            );

        Some(
            gpui::deferred(
                div()
                    .id("nightly-guide-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x000000b3))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismiss_nightly_guide();
                        cx.notify();
                    }))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

fn set_keep_log(on: bool) {
    crate::storage::set("logging.keep", serde_json::json!(on));
    if on {
        if crate::logging::tester_folder().is_none()
            && !crate::storage::is_capture_run()
            && let Some(dir) = crate::storage::data_dir()
        {
            crate::logging::start_tester_file(&dir.join("logs"));
        }
    } else {
        crate::logging::stop_tester_file();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_formatting_uses_rounded_mb() {
        assert_eq!(format_memory_mb(214 * (1 << 20)), "214 MB");
        assert_eq!(format_memory_mb(214 * (1 << 20) + 600_000), "215 MB");
    }
}
