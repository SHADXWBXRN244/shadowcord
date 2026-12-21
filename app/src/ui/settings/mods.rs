//! The Gravecord group of the settings sidebar: the master switch, the Plugins list and Backup & Restore. Not part of
//! the pinned client, so there is no capture to match: the pages are built from the settings layer's own pieces
//! (headings, rows, switches, radio dots, buttons, tokens) so they read as part of it. The plugins are in
//! `crate::plugins`.

use super::client_theme::solid;
use super::{ButtonKind, button, color, divider, mask_icon, render};
use crate::plugins::{self, Def, Kind, ListField, ListFieldKind, Origin, PluginTag, Report};
use crate::ui::{Root, motion, scrollbar};
use gpui::{
    AnyElement, Bounds, Context, FontWeight, ListAlignment, ListOffset, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, ScrollHandle, SharedString, canvas, div, list,
    prelude::*, px, rgba,
};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::OnceLock;

type ListFieldEntry = (gpui::Entity<crate::editor::Editor>, gpui::Subscription);
type ListFieldKey = (&'static str, &'static str, usize, &'static str);
type ListFieldMap = HashMap<ListFieldKey, ListFieldEntry>;

/// Typical height of a collapsed plugin card plus its 8 px vertical gap, used to compute the virtualized scrollbar
/// range across all cards without laying out off-screen cards.
const CARD_HEIGHT_HINT: f32 = 128.;

/// Threshold at or under which filtered search results are measured exactly so short lists hide their scrollbar.
const MEASURE_ALL_LIMIT: usize = 12;

const FIRST_SEEN_STORAGE_KEY: &str = "plugin-first-seen";
const NEW_PLUGIN_WINDOW_SECS: u64 = 60 * 60 * 24 * 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StatusFilter {
    #[default]
    All,
    Favorites,
    Enabled,
    Disabled,
    New,
    Vencord,
    Equicord,
}

impl StatusFilter {
    const ALL: &'static [Self] = &[
        Self::All,
        Self::Favorites,
        Self::Enabled,
        Self::Disabled,
        Self::New,
        Self::Vencord,
        Self::Equicord,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "Show All",
            Self::Favorites => "Show Favorites",
            Self::Enabled => "Show Enabled",
            Self::Disabled => "Show Disabled",
            Self::New => "Show New",
            Self::Vencord => "Show Vencord",
            Self::Equicord => "Show Equicord",
        }
    }

    fn localized_label(self) -> &'static str {
        if !plugins::i18n::is_ru() {
            return self.label();
        }
        match self {
            Self::All => "Показать все",
            Self::Favorites => "Только избранные",
            Self::Enabled => "Только включённые",
            Self::Disabled => "Только выключенные",
            Self::New => "Только новые",
            Self::Vencord => "Только Vencord",
            Self::Equicord => "Только Equicord",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterDropdown {
    Status,
    Tags,
}

fn compute_new_plugins(
    ids: &[&str],
    stored: Option<&BTreeMap<String, u64>>,
    now_secs: u64,
) -> (BTreeMap<String, u64>, HashSet<String>) {
    let mut timestamps = BTreeMap::new();
    let Some(prev) = stored else {
        for &id in ids {
            timestamps.insert(id.to_owned(), now_secs);
        }
        return (timestamps, HashSet::new());
    };
    let mut new_set = HashSet::new();
    for &id in ids {
        let seen_at = prev.get(id).copied().unwrap_or(now_secs);
        timestamps.insert(id.to_owned(), seen_at);
        if seen_at.saturating_add(NEW_PLUGIN_WINDOW_SECS) > now_secs {
            new_set.insert(id.to_owned());
        }
    }
    if new_set.len() == ids.len() {
        new_set.clear();
    }
    (timestamps, new_set)
}

fn built_in_new_plugins() -> &'static HashSet<String> {
    static CACHE: OnceLock<HashSet<String>> = OnceLock::new();
    CACHE.get_or_init(|| {
        if cfg!(test) || crate::storage::is_capture_run() {
            return HashSet::new();
        }
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let ids: Vec<&str> = plugins::DEFS.iter().map(|def| def.id).collect();
        let stored = crate::storage::get(FIRST_SEEN_STORAGE_KEY)
            .and_then(|v| serde_json::from_value::<BTreeMap<String, u64>>(v).ok());
        let (timestamps, new_set) = compute_new_plugins(&ids, stored.as_ref(), now_secs);
        if stored.as_ref() != Some(&timestamps)
            && let Ok(val) = serde_json::to_value(&timestamps)
        {
            crate::storage::set(FIRST_SEEN_STORAGE_KEY, val);
        }
        new_set
    })
}

fn is_plugin_new(id: &str) -> bool {
    super::super::plugin_hooks::new_plugins_manager::is_plugin_new(id)
        || built_in_new_plugins().contains(id)
}

/// Estimated heights for each item in the virtualized Plugins list: item 0 is the top margin + optional master-off
/// banner + search box + filter dropdowns, items `1..=shown.len()` are plugin cards (last card includes 65 px padding).
fn plugin_item_heights(
    shown: &[&'static Def],
    expanded: &HashSet<&'static str>,
    master_on: bool,
    has_selected_tags: bool,
) -> Vec<f32> {
    let header_h = 64.
        + if master_on { 0. } else { 78. }
        + 40.
        + 8.
        + 40.
        + if has_selected_tags { 34. } else { 0. }
        + 24.;
    let mut heights = Vec::with_capacity(1 + shown.len().max(1));
    heights.push(header_h);
    if shown.is_empty() {
        heights.push(90.);
        return heights;
    }
    for (idx, def) in shown.iter().enumerate() {
        let mut h = CARD_HEIGHT_HINT;
        if expanded.contains(def.id) {
            h += 24. + def.settings.len().max(1) as f32 * 76.;
        }
        if idx + 1 == shown.len() {
            h += 57.;
        }
        heights.push(h);
    }
    heights
}

/// The pages' own state, kept while settings is open.
#[derive(Default)]
pub(in crate::ui) struct State {
    /// The Plugins page's search box.
    search: Option<gpui::Entity<crate::editor::Editor>>,
    search_sub: Option<gpui::Subscription>,
    /// The searchable tag filter input inside "Filter by Tags".
    tag_search: Option<gpui::Entity<crate::editor::Editor>>,
    tag_search_sub: Option<gpui::Subscription>,
    status: StatusFilter,
    selected_tags: Vec<PluginTag>,
    open_filter: Option<FilterDropdown>,
    tag_list_scroll: ScrollHandle,
    /// Virtualized list state for the Plugins page so only visible cards are built, laid out, and painted.
    list: Option<ListState>,
    /// Cached filtered plugin list for the current filters.
    cached_query: String,
    cached_status: StatusFilter,
    cached_tags: Vec<PluginTag>,
    cached_shown: Vec<&'static Def>,
    cached_master: Option<bool>,
    cached_rev: u64,
    /// Plugins whose settings are unfolded.
    expanded: HashSet<&'static str>,
    /// The text settings' boxes, by plugin and key, made when their plugin unfolds.
    fields: HashMap<(&'static str, &'static str), gpui::Entity<crate::editor::Editor>>,
    field_subs: Vec<gpui::Subscription>,
    /// Text boxes inside `Kind::List` row editors, by `(plugin_id, setting_key, row_index, field_key)`.
    list_fields: RefCell<ListFieldMap>,
    /// Last stored array seen for each `Kind::List` setting, so external updates rebuild cached boxes.
    list_snapshots: RefCell<HashMap<(&'static str, &'static str), serde_json::Value>>,
    /// What the last import did, or why it failed.
    pub(in crate::ui) outcome: Option<Result<Report, String>>,
    /// Where the last export was written.
    exported: Option<String>,
}

/// The largest backup read (a full Equicord backup measured about 100 KB).
const MAX_BACKUP_BYTES: u64 = 16 * 1024 * 1024;

/// The settings button with a press: the button inside a box that takes the click.
fn pressable(id: &'static str, text: &'static str, kind: ButtonKind) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("{id}-press")))
        .flex_none()
        .child(button(id, text, kind))
}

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

/// A row: label and description on the left, the control at the end.
fn row(title: impl Into<SharedString>, description: &str, control: impl IntoElement) -> AnyElement {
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
                    this.child(subtle(description.to_owned()))
                }),
        )
        .child(control)
        .into_any_element()
}

/// The settings that the plugin search matches: name (including compact/acronym), description, authors, tags, and
/// setting labels, ignoring case (both English and Russian).
fn matches(def: &Def, query: &str) -> bool {
    let query = plugins::i18n::normalize(query.trim());
    if query.is_empty() {
        return true;
    }
    let found = |text: &str| plugins::i18n::normalize(text).contains(&query);
    let found_localized = |text: &str| found(text) || plugins::i18n::tr_ru(text).is_some_and(found);
    let compact: String = query.chars().filter(|c| !c.is_whitespace()).collect();
    let acronym: String = def
        .name
        .chars()
        .filter(|c| c.is_ascii_uppercase())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    found(def.name)
        || (!compact.is_empty() && plugins::i18n::normalize(def.name).contains(&compact))
        || (!compact.is_empty() && acronym.contains(&compact))
        || found_localized(def.description)
        || def.authors.iter().any(|author| found(author))
        || plugins::tags_for(def.id)
            .iter()
            .any(|tag| found(tag.label()) || found(plugins::i18n::tag_ru(*tag)))
        || def
            .settings
            .iter()
            .any(|setting| found_localized(setting.label) || found_localized(setting.description))
}

fn filter_plugins(
    state: &plugins::State,
    query: &str,
    status: StatusFilter,
    selected_tags: &[PluginTag],
    is_new: impl Fn(&str) -> bool,
) -> Vec<&'static Def> {
    let mut out: Vec<&'static Def> = plugins::DEFS
        .iter()
        .filter(|def| match status {
            StatusFilter::All => true,
            StatusFilter::Favorites => state.favorite(def.id),
            StatusFilter::Enabled => state.enabled(def.id),
            StatusFilter::Disabled => !state.enabled(def.id),
            StatusFilter::New => is_new(def.id),
            StatusFilter::Vencord => def.origin == Origin::Vencord,
            StatusFilter::Equicord => def.origin == Origin::Equicord,
        })
        .filter(|def| {
            selected_tags
                .iter()
                .all(|tag| plugins::tags_for(def.id).contains(tag))
        })
        .filter(|def| matches(def, query))
        .collect();
    out.sort_by_key(|def| !state.favorite(def.id));
    out
}

/// The report of an import, in words.
fn report_lines(report: &Report) -> Vec<String> {
    if plugins::i18n::is_ru() {
        let mut lines = vec![format!(
            "Импортировано плагинов: {} (включено: {}).",
            report.ported.len(),
            report.turned_on
        )];
        if !report.kept.is_empty() {
            lines.push(format!(
                "Включённые в копии плагины ({}), которых ещё нет в сборке, сохранены и применятся после их добавления.",
                report.kept.len()
            ));
        }
        if !report.invalid.is_empty() {
            lines.push(format!(
                "Настройки, неподдерживаемые этой версией (оставлены без изменений): {}.",
                report.invalid.join(", ")
            ));
        }
        if let Some(people) = report
            .voice_totals
            .as_ref()
            .and_then(|totals| totals.as_object())
        {
            lines.push(format!(
                "VoiceStats: сохранено время в голосе с {} пользователями.",
                people.len()
            ));
        }
        for skipped in &report.skipped {
            lines.push(format!("Не импортировано: {skipped}."));
        }
        return lines;
    }
    let mut lines = vec![format!(
        "Imported {} plugin{} ({} turned on).",
        report.ported.len(),
        if report.ported.len() == 1 { "" } else { "s" },
        report.turned_on
    )];
    if !report.kept.is_empty() {
        lines.push(format!(
            "{} plugin{} it turns on {} not built in yet. Their settings are kept and apply once {} built in.",
            report.kept.len(),
            if report.kept.len() == 1 { "" } else { "s" },
            if report.kept.len() == 1 { "is" } else { "are" },
            if report.kept.len() == 1 { "it is" } else { "they are" },
        ));
    }
    if !report.invalid.is_empty() {
        lines.push(format!(
            "Settings this version cannot hold, left as they were: {}.",
            report.invalid.join(", ")
        ));
    }
    if let Some(people) = report
        .voice_totals
        .as_ref()
        .and_then(|totals| totals.as_object())
    {
        lines.push(format!(
            "VoiceStats: voice time with {} {}.",
            people.len(),
            if people.len() == 1 {
                "person"
            } else {
                "people"
            }
        ));
    }
    for skipped in &report.skipped {
        lines.push(format!("Not imported: {skipped}."));
    }
    lines
}

/// Reads a backup file and applies it.
fn import_file(path: &std::path::Path) -> Result<Report, String> {
    let ru = plugins::i18n::is_ru();
    let size = std::fs::metadata(path)
        .map_err(|_| {
            if ru {
                "Не удалось прочитать файл."
            } else {
                "The file could not be read."
            }
            .to_owned()
        })?
        .len();
    if size > MAX_BACKUP_BYTES {
        return Err(if ru {
            "Файл слишком велик для резервной копии плагинов."
        } else {
            "The file is too large to be a plugin backup."
        }
        .to_owned());
    }
    let bytes = std::fs::read(path).map_err(|_| {
        if ru {
            "Не удалось прочитать файл."
        } else {
            "The file could not be read."
        }
        .to_owned()
    })?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
        if ru {
            "Файл не является корректным JSON."
        } else {
            "The file is not JSON."
        }
        .to_owned()
    })?;
    let mut outcome = Err(String::new());
    plugins::update(|state| {
        outcome = plugins::import(state, &value).map_err(|error| error.to_string());
    });
    if let Ok(Report {
        voice_totals: Some(totals),
        ..
    }) = &outcome
    {
        crate::ui::plugin_hooks::import_voice_totals(totals);
    }
    outcome
}

impl Root {
    pub(super) fn plugin_search_ready(&mut self, cx: &mut Context<Self>) {
        if self.settings_extra.mods.search.is_none() {
            let editor = cx.new(|cx| {
                let mut editor = crate::editor::Editor::search(super::search::field_style(), cx);
                editor.set_keeps_text(true);
                editor.set_placeholder_message(if plugins::i18n::is_ru() {
                    "Поиск плагинов"
                } else {
                    "Search plugins"
                });
                editor
            });
            self.settings_extra.mods.search_sub = Some(
                cx.subscribe(&editor, |_, _, _: &crate::editor::EditorEvent, cx| {
                    cx.notify()
                }),
            );
            self.settings_extra.mods.search = Some(editor);
        }
        if self.settings_extra.mods.tag_search.is_none() {
            let tag_editor = cx.new(|cx| {
                let mut editor = crate::editor::Editor::search(super::search::field_style(), cx);
                editor.set_keeps_text(true);
                editor.set_placeholder_message(if plugins::i18n::is_ru() {
                    "Фильтр по тегам"
                } else {
                    "Filter by Tags"
                });
                editor
            });
            self.settings_extra.mods.tag_search_sub = Some(cx.subscribe(
                &tag_editor,
                |this, _, event: &crate::editor::EditorEvent, cx| {
                    if matches!(event, crate::editor::EditorEvent::Edited) {
                        this.settings_extra.mods.open_filter = Some(FilterDropdown::Tags);
                        cx.notify();
                    }
                },
            ));
            self.settings_extra.mods.tag_search = Some(tag_editor);
        }
    }

    pub(in crate::ui) fn plugin_filter_open(&self) -> bool {
        self.settings_extra.mods.open_filter.is_some()
    }

    pub(in crate::ui) fn close_plugin_filter(&mut self) {
        self.settings_extra.mods.open_filter = None;
    }

    fn plugin_query(&self, cx: &gpui::App) -> String {
        self.settings_extra
            .mods
            .search
            .as_ref()
            .map(|editor| plugins::i18n::normalize(editor.read(cx).text().trim()))
            .unwrap_or_default()
    }

    fn plugin_tag_query(&self, cx: &gpui::App) -> String {
        self.settings_extra
            .mods
            .tag_search
            .as_ref()
            .map(|editor| plugins::i18n::normalize(editor.read(cx).text().trim()))
            .unwrap_or_default()
    }

    fn toggle_plugin_tag(&mut self, tag: PluginTag, cx: &mut Context<Self>) {
        let tags = &mut self.settings_extra.mods.selected_tags;
        if let Some(pos) = tags.iter().position(|t| *t == tag) {
            tags.remove(pos);
        } else {
            tags.push(tag);
            tags.sort();
        }
        cx.notify();
    }

    /// The Gravecord page: the master switch and what is on.
    pub(super) fn mods_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let state = plugins::snapshot();
        // Imported plugins that were on in the backup but are not built in yet.
        let kept = state
            .plugins
            .iter()
            .filter(|(id, entry)| plugins::def(id).is_none() && entry.enabled == Some(true))
            .count();
        let master = render::plugin_switch(
            "mods-master".into(),
            state.master,
            |this, on| {
                plugins::update(|state| state.master = on);
                this.refresh_notification_badge();
            },
            cx,
        )
        .into_any_element();
        let ru = plugins::i18n::is_ru();
        let mut overview = vec![
            row(
                if ru { "Включить плагины" } else { "Enable plugins" },
                if ru {
                    "Выключение отключает все плагины сразу. Переключатель каждого плагина сохраняется до следующего включения."
                } else {
                    "Off turns every plugin off at once. Each plugin keeps its own switch for when this is on again."
                },
                master,
            ),
            row(
                if ru {
                    format!("Включено плагинов: {} из {}", state.enabled_count(), plugins::DEFS.len())
                } else {
                    format!("{} of {} plugins on", state.enabled_count(), plugins::DEFS.len())
                },
                if state.master {
                    if ru {
                        "Включайте плагины и меняйте их настройки на странице «Плагины»."
                    } else {
                        "Turn plugins on and change their settings on the Plugins page."
                    }
                } else if ru {
                    "Плагины выключены: ни один из них не работает, пока не включён этот переключатель."
                } else {
                    "Plugins are off: none of them acts until this switch is on."
                },
                pressable(
                    "mods-open-plugins",
                    if ru { "Плагины" } else { "Plugins" },
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_nav_clicked(super::Page::Plugins, "plugins");
                    cx.notify();
                })),
            ),
        ];
        if kept > 0 {
            overview.push(row(
                if ru {
                    format!("Импортированные плагины ({kept}) ещё не встроены")
                } else {
                    format!("{kept} imported plugins are not built in yet")
                },
                if ru {
                    "Они были включены в импортированной резервной копии. Их настройки сохранены и применятся, когда эти плагины появятся в сборке."
                } else {
                    "They were on in the imported backup. Their settings are kept and apply once they are built in."
                },
                div(),
            ));
        }
        let mut sections = vec![
            heading(if ru { "Плагины" } else { "Plugins" }),
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .children(overview)
                .into_any_element(),
        ];
        sections.push(divider());
        sections.push(heading(if ru { "Обновления" } else { "Updates" }));
        sections.push(
            subtle(if ru {
                "Плагины встроены в приложение нативно и не используют веб-патчи, поэтому обновления Discord не ломают их, а обновляются они вместе с самим приложением."
            } else {
                "Plugins are part of the app: they are rewritten natively, not patched in, so a Discord update does not break \
                 them, and they update with the app itself. There is no separate plugin updater."
            })
            .into_any_element(),
        );
        if let Some(bytes) = self.settings_extra.memory.bytes {
            sections.push(divider());
            sections.push(heading(if ru { "Память" } else { "Memory" }));
            sections.push(row(
                if ru { "Потребление памяти" } else { "Memory in use" },
                if ru {
                    "Сколько оперативной памяти сейчас использует Shadowcord."
                } else {
                    "What Shadowcord is using right now."
                },
                div()
                    .flex_none()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(super::tester::format_memory_mb(bytes)),
            ));
            let active_limit = crate::ui::memory_release::memory_limit_mb();
            let presets = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(
                    crate::ui::memory_release::MEMORY_LIMIT_PRESETS_MB
                        .into_iter()
                        .map(|mb| {
                            let selected = mb == active_limit;
                            let (btn_id, label) = match mb {
                                0 => ("memory-limit-0", if ru { "Авто" } else { "Auto" }),
                                150 => ("memory-limit-150", if ru { "150 МБ" } else { "150 MB" }),
                                200 => ("memory-limit-200", if ru { "200 МБ" } else { "200 MB" }),
                                250 => ("memory-limit-250", if ru { "250 МБ" } else { "250 MB" }),
                                _ => ("memory-limit-300", if ru { "300 МБ" } else { "300 MB" }),
                            };
                            pressable(
                                btn_id,
                                label,
                                if selected {
                                    ButtonKind::Primary
                                } else {
                                    ButtonKind::Secondary
                                },
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::ui::memory_release::set_memory_limit_mb(mb, this, cx);
                                cx.notify();
                            }))
                        }),
                );
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(label(if ru {
                        "Целевой лимит памяти"
                    } else {
                        "Target memory limit"
                    }))
                    .child(subtle(if ru {
                        "Мягкое ограничение: при превышении Shadowcord автоматически выгружает фоновые кэши и неактивные изображения, не затрагивая текущий чат и войс."
                    } else {
                        "Soft target: when exceeded, Shadowcord automatically evicts background caches and inactive images without affecting the current chat or voice call."
                    }))
                    .child(presets)
                    .into_any_element(),
            );
        }
        sections.push(divider());
        sections.push(heading(if ru { "Сообщество" } else { "Community" }));
        sections.push(
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(row(
                    "GitHub",
                    if ru {
                        "Исходный код, релизы и баг-трекер Shadowcord (github.com/SHADXWBXRN244/shadowcord)."
                    } else {
                        "Shadowcord source code, releases, and issue tracker (github.com/SHADXWBXRN244/shadowcord)."
                    },
                    pressable(
                        "mods-open-github",
                        if ru { "Открыть GitHub" } else { "Open GitHub" },
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        if crate::storage::is_capture_run() {
                            tracing::info!("mods page: open github (capture no-op)");
                        } else {
                            cx.open_url("https://github.com/SHADXWBXRN244/shadowcord");
                        }
                    })),
                ))
                .child(row(
                    if ru { "Группа Clear Core" } else { "Clear Core Group" },
                    if ru {
                        "Telegram-канал сообщества Clear Core: новости, обновления и обсуждения (t.me/clear_hub)."
                    } else {
                        "Clear Core community Telegram channel: news, updates, and discussions (t.me/clear_hub)."
                    },
                    pressable(
                        "mods-open-telegram-group",
                        if ru { "Открыть Telegram" } else { "Open Telegram" },
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        if crate::storage::is_capture_run() {
                            tracing::info!("mods page: open telegram group (capture no-op)");
                        } else {
                            cx.open_url("https://t.me/clear_hub");
                        }
                    })),
                ))
                .into_any_element(),
        );
        sections
    }

    /// Resets the Plugins list back to the top when opening or re-clicking the Plugins page.
    pub(super) fn plugins_scroll_to_top(&self) {
        if let Some(list) = &self.settings_extra.mods.list {
            list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
    }

    fn plugins_remeasure_card(&self, id: &str) {
        let Some(list) = &self.settings_extra.mods.list else {
            return;
        };
        if let Some(pos) = self
            .settings_extra
            .mods
            .cached_shown
            .iter()
            .position(|def| def.id == id)
        {
            list.remeasure_items((pos + 1)..(pos + 2));
        }
    }

    /// Virtualized Plugins page (`gpui::list`) with a draggable `auto_tqapBM` scrollbar so only visible cards are
    /// built, laid out, shaped, and painted during scroll.
    pub(super) fn plugins_list_view(&mut self, nudge: f32, cx: &mut Context<Self>) -> AnyElement {
        let state = Rc::new(plugins::snapshot());
        let rev = plugins::revision();
        let query = self.plugin_query(cx);
        let tag_query = self.plugin_tag_query(cx);
        let mods = &mut self.settings_extra.mods;
        let next_shown = filter_plugins(
            &state,
            &query,
            mods.status,
            &mods.selected_tags,
            is_plugin_new,
        );
        let tags_had_chips = !mods.cached_tags.is_empty();
        let tags_have_chips = !mods.selected_tags.is_empty();
        let filter_changed = mods.list.is_none()
            || mods.cached_query != query
            || mods.cached_status != mods.status
            || mods.cached_tags != mods.selected_tags;
        let list_changed = filter_changed
            || mods.cached_shown.len() != next_shown.len()
            || mods
                .cached_shown
                .iter()
                .zip(&next_shown)
                .any(|(a, b)| a.id != b.id);
        if list_changed {
            let prev_top = mods
                .list
                .as_ref()
                .map(|existing| existing.logical_scroll_top());
            mods.cached_shown = next_shown;
            mods.cached_query = query;
            mods.cached_status = mods.status;
            mods.cached_tags = mods.selected_tags.clone();
            mods.cached_master = Some(state.master);
            mods.cached_rev = rev;
            let count = 1 + mods.cached_shown.len().max(1);
            let mut list = ListState::new(count, ListAlignment::Top, px(400.));
            if mods.cached_shown.len() <= MEASURE_ALL_LIMIT {
                list = list.measure_all();
            } else {
                list = list.with_uniform_item_height(px(CARD_HEIGHT_HINT));
            }
            if !filter_changed && let Some(prev) = prev_top {
                list.scroll_to(ListOffset {
                    item_ix: prev.item_ix.min(count.saturating_sub(1)),
                    offset_in_item: prev.offset_in_item,
                });
            }
            mods.list = Some(list);
        } else {
            if mods.cached_master != Some(state.master) || tags_had_chips != tags_have_chips {
                mods.cached_master = Some(state.master);
                if let Some(existing) = &mods.list {
                    existing.remeasure_items(0..1);
                }
            }
            if mods.cached_rev != rev {
                mods.cached_rev = rev;
                if let Some(existing) = &mods.list {
                    for &id in &mods.expanded {
                        if let Some(pos) = mods.cached_shown.iter().position(|def| def.id == id) {
                            existing.remeasure_items((pos + 1)..(pos + 2));
                        }
                    }
                }
            }
        }
        let status = mods.status;
        let selected_tags = mods.selected_tags.clone();
        let open_filter = mods.open_filter;
        let tag_scroll = mods.tag_list_scroll.clone();
        let list_state = mods.list.clone().expect("plugins list initialized");
        let list_for_bar = list_state.clone();
        let shown_len = mods.cached_shown.len();
        let (known_total, scroll_to_px) = if shown_len > MEASURE_ALL_LIMIT {
            let heights = plugin_item_heights(
                &mods.cached_shown,
                &mods.expanded,
                state.master,
                tags_have_chips,
            );
            let top = list_state.logical_scroll_top();
            let before: f32 = heights[..top.item_ix.min(heights.len())].iter().sum();
            let total: f32 = heights.iter().sum();
            let offset = before + f32::from(top.offset_in_item);
            let jump_list = list_state.clone();
            let jump: Rc<dyn Fn(f32)> = Rc::new(move |target: f32| {
                let mut acc = 0.0f32;
                for (ix, &h) in heights.iter().enumerate() {
                    if acc + h > target || ix + 1 == heights.len() {
                        jump_list.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px((target - acc).max(0.)),
                        });
                        return;
                    }
                    acc += h;
                }
            });
            (Some((total, offset)), Some(jump))
        } else {
            (None, None)
        };
        let list_el = list(
            list_state,
            cx.processor(move |this, index, window, cx| {
                motion::enter_view(window.current_view());
                let centered = |child: AnyElement| {
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .px(px(16.))
                        .child(
                            div()
                                .w_full()
                                .min_w(px(300.))
                                .max_w(px(728.))
                                .ml(px(nudge))
                                .px(px(16.))
                                .overflow_x_hidden()
                                .flex()
                                .flex_col()
                                .child(child),
                        )
                        .into_any_element()
                };
                let item = if index == 0 {
                    let mut header = Vec::new();
                    if !state.master {
                        header.push(
                            div()
                                .mb(px(16.))
                                .p(px(12.))
                                .rounded(px(8.))
                                .bg(color("--background-mod-normal"))
                                .child(subtle(if plugins::i18n::is_ru() {
                                    "Плагины отключены на странице Shadowcord. Переключатели здесь сохраняются и применятся после включения плагинов."
                                } else {
                                    "Plugins are turned off on the Shadowcord page. Switches here are kept and apply once plugins are on."
                                }))
                                .into_any_element(),
                        );
                    }
                    if let Some(editor) = this.settings_extra.mods.search.clone() {
                        let focused =
                            gpui::Focusable::focus_handle(editor.read(cx), cx).is_focused(window);
                        let has_text = !editor.read(cx).text().is_empty();
                        let clear_editor = editor.clone();
                        header.push(
                            div()
                                .mb(px(8.))
                                .h(px(40.))
                                .px(px(8.)).cursor_text().on_mouse_down(gpui::MouseButton::Left,crate::editor::Editor::focus_on_padding(&editor,cx))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(color(if focused {
                                    "--input-border-active"
                                } else {
                                    "--input-border-default"
                                }))
                                .bg(color("--input-background-default"))
                                .child(mask_icon("settings_search", 16., "--icon-default"))
                                .child(div().flex_1().min_w(px(0.)).child(editor))
                                .when(has_text, |row| {
                                    row.child(
                                        div()
                                            .id("plugins-search-clear")
                                            .size(px(24.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(color("--background-mod-normal")))
                                            .child(mask_icon("settings_close", 14., "--icon-default"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                clear_editor.update(cx, |ed, cx| {
                                                    ed.set_text("");
                                                    cx.notify();
                                                });
                                                this.plugins_scroll_to_top();
                                                cx.notify();
                                            })),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    let status_open =
                        this.settings_extra.mods.open_filter == Some(FilterDropdown::Status);
                    let tags_open =
                        this.settings_extra.mods.open_filter == Some(FilterDropdown::Tags);
                    let status_trigger = render::select_field_open(
                        this.settings_extra.mods.status.localized_label(),
                        None,
                        status_open,
                    )
                    .id("plugins-status-field")
                    .relative()
                    .child(this.anchor_probe("plugins-status-field"))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_extra.mods.open_filter =
                            if this.settings_extra.mods.open_filter == Some(FilterDropdown::Status)
                            {
                                None
                            } else {
                                Some(FilterDropdown::Status)
                            };
                        cx.notify();
                    }));
                    let tag_editor_opt = this.settings_extra.mods.tag_search.clone();
                    let tag_focused = tag_editor_opt.as_ref().is_some_and(|ed| {
                        gpui::Focusable::focus_handle(ed.read(cx), cx).is_focused(window)
                    });
                    let tag_has_text = tag_editor_opt
                        .as_ref()
                        .is_some_and(|ed| !ed.read(cx).text().is_empty());
                    let tag_count = this.settings_extra.mods.selected_tags.len();
                    let focus_tag_editor = tag_editor_opt.clone();
                    let clear_tag_editor = tag_editor_opt.clone();
                    let tags_trigger = div()
                        .id("plugins-tags-field")
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(40.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if tags_open || tag_focused {
                            color("--text-brand")
                        } else {
                            color("--input-border-default")
                        })
                        .bg(color("--input-background-default"))
                        .pl(px(12.))
                        .pr(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .cursor_text()
                        .child(this.anchor_probe("plugins-tags-field"))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .capture_any_mouse_down(cx.listener(
                                    |this, _: &gpui::MouseDownEvent, _, cx| {
                                        this.settings_extra.mods.open_filter =
                                            Some(FilterDropdown::Tags);
                                        cx.notify();
                                    },
                                ))
                                .children(tag_editor_opt),
                        )
                        .when(tag_count > 0 && !tag_has_text, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .h(px(20.))
                                    .rounded(px(10.))
                                    .bg(color("--brand-500"))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight(700.))
                                    .text_color(color("--white"))
                                    .child(format!("{tag_count}")),
                            )
                        })
                        .when(tag_count > 0 || tag_has_text, |row| {
                            row.child(
                                div()
                                    .id("plugins-tags-clear")
                                    .size(px(24.))
                                    .flex_none()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(color("--background-mod-normal")))
                                    .child(mask_icon("settings_close", 13., "--icon-default"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.settings_extra.mods.selected_tags.clear();
                                        if let Some(ed) = &clear_tag_editor {
                                            ed.update(cx, |ed, cx| {
                                                ed.set_text("");
                                                cx.notify();
                                            });
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id("plugins-tags-chevron")
                                .flex_none()
                                .w(px(28.))
                                .h(px(32.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    mask_icon("settings_select_chevron", 20., "--text-strong")
                                        .when(tags_open, |ico| {
                                            ico.with_transformation(gpui::Transformation::rotate(
                                                gpui::percentage(0.5),
                                            ))
                                        }),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.settings_extra.mods.open_filter =
                                        if this.settings_extra.mods.open_filter
                                            == Some(FilterDropdown::Tags)
                                        {
                                            None
                                        } else {
                                            Some(FilterDropdown::Tags)
                                        };
                                    cx.notify();
                                })),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings_extra.mods.open_filter = Some(FilterDropdown::Tags);
                            if let Some(ed) = &focus_tag_editor {
                                let handle = gpui::Focusable::focus_handle(ed.read(cx), cx);
                                window.focus(&handle, cx);
                            }
                            cx.notify();
                        }));
                    header.push(
                        div()
                            .mb(px(if tag_count > 0 { 8. } else { 16. }))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(0.)).child(status_trigger))
                            .child(tags_trigger)
                            .into_any_element(),
                    );
                    if !this.settings_extra.mods.selected_tags.is_empty() {
                        let selected = this.settings_extra.mods.selected_tags.clone();
                        header.push(
                            div()
                                .mb(px(16.))
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .children(selected.iter().copied().map(|tag| {
                                    div()
                                        .id(SharedString::from(format!(
                                            "plugin-tag-chip-{}",
                                            tag.label()
                                        )))
                                        .h(px(24.))
                                        .px(px(8.))
                                        .rounded(px(6.))
                                        .bg(color("--background-mod-normal"))
                                        .hover(|s| s.bg(color("--background-mod-strong")))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(px(12.))
                                        .text_color(color("--text-strong"))
                                        .child(tag.localized_label())
                                        .child(mask_icon("settings_close", 10., "--text-muted"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_plugin_tag(tag, cx);
                                        }))
                                }))
                                .when(selected.len() > 1, |row| {
                                    row.child(
                                        div()
                                            .id("plugin-tags-chip-clear-all")
                                            .h(px(24.))
                                            .px(px(8.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.))
                                            .text_color(color("--text-muted"))
                                            .hover(|s| s.text_color(color("--text-strong")))
                                            .child(if plugins::i18n::is_ru() { "Сбросить" } else { "Clear" })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.settings_extra.mods.selected_tags.clear();
                                                cx.notify();
                                            })),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    centered(
                        div()
                            .pt(px(64.))
                            .pb(px(8.))
                            .flex()
                            .flex_col()
                            .children(header)
                            .into_any_element(),
                    )
                } else if shown_len == 0 {
                    centered(
                        div()
                            .pb(px(65.))
                            .child(subtle(if plugins::i18n::is_ru() {
                            "Плагины по вашему запросу не найдены."
                        } else {
                            "No plugins meet the search criteria."
                        }))
                            .into_any_element(),
                    )
                } else if let Some(&def) = this.settings_extra.mods.cached_shown.get(index - 1) {
                    let is_last = index == shown_len;
                    centered(
                        div()
                            .pb(px(if is_last { 65. } else { 8. }))
                            .child(this.plugin_card(def, &state, cx))
                            .into_any_element(),
                    )
                } else {
                    div().into_any_element()
                };
                motion::leave_view();
                item
            }),
        )
        .size_full();
        let dropdown = open_filter.and_then(|kind| {
            self.plugins_filter_dropdown(kind, status, &selected_tags, &tag_query, tag_scroll, cx)
        });
        div()
            .id("settings-content")
            .relative()
            .size_full()
            .child(list_el)
            .child(scrollbar::list_vertical(
                list_for_bar,
                scrollbar::AUTO,
                false,
                known_total,
                scroll_to_px,
            ))
            .children(dropdown)
            .into_any_element()
    }

    fn plugins_filter_dropdown(
        &self,
        kind: FilterDropdown,
        status: StatusFilter,
        selected_tags: &[PluginTag],
        tag_query: &str,
        tag_scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let anchor_key = match kind {
            FilterDropdown::Status => "plugins-status-field",
            FilterDropdown::Tags => "plugins-tags-field",
        };
        let anchor = self.tip_anchors.borrow().get(anchor_key).copied()?;
        if f32::from(anchor.bottom()) < 56. || f32::from(anchor.top()) >= self.viewport.1 {
            return None;
        }
        let body = match kind {
            FilterDropdown::Status => {
                let items: Vec<AnyElement> = StatusFilter::ALL
                    .iter()
                    .copied()
                    .map(|option| {
                        let chosen = option == status;
                        div()
                            .id(SharedString::from(format!(
                                "plugins-status-option-{}",
                                option.label()
                            )))
                            .flex_none()
                            .h(px(38.))
                            .px(px(10.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(color("--background-mod-normal")))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .line_height(px(20.))
                                    .text_color(color("--text-strong"))
                                    .child(option.localized_label()),
                            )
                            .when(chosen, |row| {
                                row.child(mask_icon("select_check", 18., "--text-strong"))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings_extra.mods.status = option;
                                this.settings_extra.mods.open_filter = None;
                                this.plugins_scroll_to_top();
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect();
                div().flex().flex_col().children(items).into_any_element()
            }
            FilterDropdown::Tags => {
                let matched_tags: Vec<PluginTag> = PluginTag::ALL
                    .iter()
                    .copied()
                    .filter(|tag| {
                        tag_query.is_empty()
                            || plugins::i18n::normalize(tag.label()).contains(tag_query)
                            || plugins::i18n::normalize(plugins::i18n::tag_ru(*tag))
                                .contains(tag_query)
                    })
                    .collect();
                if matched_tags.is_empty() {
                    div()
                        .h(px(48.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_size(px(14.))
                        .text_color(color("--text-muted"))
                        .child(if plugins::i18n::is_ru() {
                            "Теги не найдены."
                        } else {
                            "No tags match."
                        })
                        .into_any_element()
                } else {
                    let rows: Vec<AnyElement> = matched_tags
                        .into_iter()
                        .map(|tag| {
                            let checked = selected_tags.contains(&tag);
                            div()
                                .id(SharedString::from(format!(
                                    "plugins-tag-option-{}",
                                    tag.label()
                                )))
                                .flex_none()
                                .h(px(36.))
                                .px(px(10.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(color("--background-mod-normal")))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .line_height(px(20.))
                                        .text_color(color("--text-strong"))
                                        .child(tag.localized_label()),
                                )
                                .child(
                                    div()
                                        .size(px(18.))
                                        .flex_none()
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(color(if checked {
                                            "--brand-500"
                                        } else {
                                            "--input-border-default"
                                        }))
                                        .when(checked, |bx| {
                                            bx.bg(color("--brand-500")).child(mask_icon(
                                                "checkbox_check",
                                                12.,
                                                "--white",
                                            ))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center(),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_plugin_tag(tag, cx);
                                }))
                                .into_any_element()
                        })
                        .collect();
                    div()
                        .relative()
                        .w_full()
                        .child(
                            div()
                                .id("plugins-tags-rows")
                                .w_full()
                                .max_h(px(240.))
                                .overflow_y_scroll()
                                .track_scroll(&tag_scroll)
                                .child(div().flex().flex_col().children(rows)),
                        )
                        .child(super::auto_scrollbar(tag_scroll))
                        .into_any_element()
                }
            }
        };
        let est_h = match kind {
            FilterDropdown::Status => (StatusFilter::ALL.len() as f32 * 38. + 10.).min(276.),
            FilterDropdown::Tags => 248.,
        };
        let below = self.viewport.1 - f32::from(anchor.bottom()) - 12.;
        let above = f32::from(anchor.top()) - 56.;
        let flip_up = below < est_h && above > below;
        let pos = gpui::point(
            anchor.left(),
            if flip_up {
                anchor.top() - px(4.)
            } else {
                anchor.bottom() + px(4.)
            },
        );
        let menu = div()
            .id("plugins-filter-dropdown")
            .occlude()
            .w(anchor.size.width)
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-higher"))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.16),
                offset: gpui::point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(body)
            .on_mouse_down_out(
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    if this.settings_extra.mods.open_filter != Some(kind) {
                        return;
                    }
                    let in_trigger = this
                        .tip_anchors
                        .borrow()
                        .get(anchor_key)
                        .is_some_and(|bounds| bounds.contains(&event.position));
                    if !in_trigger {
                        this.settings_extra.mods.open_filter = None;
                        cx.notify();
                    }
                }),
            );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(if flip_up {
                        gpui::Anchor::BottomLeft
                    } else {
                        gpui::Anchor::TopLeft
                    })
                    .position(pos)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    fn plugin_card(
        &self,
        def: &'static Def,
        state: &plugins::State,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = def.id;
        let open = self.settings_extra.mods.expanded.contains(id);
        let enabled = state.enabled(id);
        let favorited = state.favorite(id);
        let ru = plugins::i18n::is_ru();
        let favorite = self.with_tip(
            format!("plugin-fav-tip-{id}"),
            super::super::tooltip::Tip::text(
                if favorited {
                    if ru { "Убрать из избранного" } else { "Remove Favorite" }
                } else if ru {
                    "В избранное"
                } else {
                    "Favorite"
                },
                super::super::tooltip::Side::Top,
            ),
            div()
                .id(SharedString::from(format!("plugin-fav-{id}")))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|style| style.bg(color("--control-icon-only-background-hover")))
                .on_click(cx.listener(move |_, _, _, cx| {
                    plugins::update(|state| state.set_favorite(id, !favorited));
                    cx.notify();
                }))
                .child(mask_icon(
                    if favorited {
                        "gif_favorite_filled"
                    } else {
                        "gif_favorite"
                    },
                    18.,
                    if favorited {
                        "--status-warning"
                    } else {
                        "--icon-default"
                    },
                )),
            cx,
        );
        let toggle = render::plugin_switch(
            SharedString::from(format!("plugin-switch-{id}")),
            enabled,
            move |this, on| {
                plugins::update(|state| state.set_enabled(id, on));
                if matches!(id, "NoPendingCount" | "NoSystemBadge") {
                    this.refresh_notification_badge();
                }
            },
            cx,
        )
        .into_any_element();
        // Not in the plugins' settings model: a plugin's own section (`COMPONENT` settings, `plugin_hooks.rs`).
        let own = super::super::plugin_hooks::has_own_section(id);
        let fold = (!def.settings.is_empty() || own).then(|| {
            div()
                .id(SharedString::from(format!("plugin-fold-{id}")))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|style| style.bg(color("--control-icon-only-background-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let expanded = &mut this.settings_extra.mods.expanded;
                    if !expanded.remove(id) {
                        expanded.insert(id);
                        this.plugin_fields_ready(def, cx);
                    }
                    this.plugins_remeasure_card(id);
                    cx.notify();
                }))
                .child(mask_icon(
                    if open {
                        "settings_accordion_closed"
                    } else {
                        "settings_accordion_open"
                    },
                    20.,
                    "--text-default",
                ))
        });
        let head = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(label(def.name))
                            .child(
                                div()
                                    .px(px(6.))
                                    .rounded(px(4.))
                                    .bg(color("--background-mod-normal"))
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(color("--text-muted"))
                                    .child(def.origin.name()),
                            )
                            .when(is_plugin_new(id), |hdr| {
                                hdr.child(
                                    div()
                                        .px(px(6.))
                                        .rounded(px(4.))
                                        .bg(color("--status-positive"))
                                        .text_size(px(10.))
                                        .font_weight(FontWeight(700.))
                                        .text_color(color("--white"))
                                        .child(if ru { "НОВОЕ" } else { "NEW" }),
                                )
                            }),
                    )
                    .child(subtle(plugins::i18n::tr(def.description)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(color("--text-muted"))
                            .child(if ru {
                                format!("На основе {}: {}", def.origin.name(), def.source)
                            } else {
                                format!("Based on {}'s {}", def.origin.name(), def.source)
                            }),
                    )
                    // Vencord's plugin modal names the original's authors; here they follow its source.
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(color("--text-muted"))
                            .child(if ru {
                                format!("Автор: {}", def.authors.join(", "))
                            } else {
                                format!("By {}", def.authors.join(", "))
                            }),
                    ),
            )
            .child(favorite)
            .children(fold)
            .child(toggle);
        div()
            .id(SharedString::from(format!("plugin-card-{id}")))
            .p(px(16.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(solid("--background-base-lower"))
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(head)
            .when(open, |this| {
                let with_div = this.child(div().h(px(1.)).bg(color("--border-subtle")));
                if id == "Questify" {
                    with_div
                        .children(self.plugin_own_section(id, cx))
                        .children(
                            def.settings
                                .iter()
                                .filter(|setting| shown(def, setting, state))
                                .map(|setting| self.plugin_setting(def, setting, state, cx)),
                        )
                } else {
                    with_div
                        .children(
                            def.settings
                                .iter()
                                .filter(|setting| shown(def, setting, state))
                                .map(|setting| self.plugin_setting(def, setting, state, cx)),
                        )
                        .children(self.plugin_own_section(id, cx))
                }
            })
            .into_any_element()
    }

    fn plugin_setting(
        &self,
        def: &'static Def,
        setting: &'static plugins::Setting,
        state: &plugins::State,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = def.id;
        let key = setting.key;
        let (label_text, desc_text) = if id == "Questify" {
            crate::plugins::questify::localized_setting_copy(key)
                .unwrap_or_else(|| (plugins::i18n::tr(setting.label), plugins::i18n::tr(setting.description)))
        } else {
            (plugins::i18n::tr(setting.label), plugins::i18n::tr(setting.description))
        };
        let value = state.value(id, key);
        // A setting with nothing to act on yet says so under itself (`IDLE_SETTINGS`).
        let idle = plugins::IDLE_SETTINGS
            .iter()
            .find(|(idle_id, idle_key, _)| *idle_id == id && *idle_key == key)
            .map(|(_, _, why)| {
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(color("--text-feedback-warning"))
                    .child(if plugins::i18n::is_ru() {
                        format!("Пока не влияет на работу: {why}.")
                    } else {
                        format!("Nothing to act on here yet: {why}.")
                    })
            });
        let control = match &setting.kind {
            Kind::Switch { .. } => row(
                label_text,
                desc_text,
                render::plugin_switch(
                    SharedString::from(format!("plugin-setting-{id}-{key}")),
                    value.as_bool().unwrap_or(false),
                    move |this, on| {
                        plugins::update(|state| {
                            state.set_value(id, key, &serde_json::Value::Bool(on));
                        });
                        if id == "NoPendingCount" {
                            this.refresh_notification_badge();
                        }
                    },
                    cx,
                ),
            ),
            Kind::Number { min, max, step, .. } => {
                let current = value.as_f64().unwrap_or(*min);
                let (min, max, step) = (*min, *max, *step);
                if min == 0. && max == 100. && (key.contains("Volume") || key.contains("volume")) {
                    thread_local! {
                        static VOLUME_TRACKS: RefCell<
                            HashMap<(&'static str, &'static str), Rc<Cell<Bounds<Pixels>>>>,
                        > = RefCell::new(HashMap::new());
                    }
                    let track = VOLUME_TRACKS.with(|map| {
                        map.borrow_mut()
                            .entry((id, key))
                            .or_insert_with(|| Rc::new(Cell::new(Bounds::default())))
                            .clone()
                    });
                    let track_for_canvas = track.clone();
                    let ratio = ((current - min) / (max - min)).clamp(0., 1.) as f32;
                    let on_slider = move |position: gpui::Point<Pixels>, cx: &mut Context<Self>| {
                        let rect = track.get();
                        if rect.size.width <= px(0.) {
                            return;
                        }
                        let r = f64::from(
                            ((position.x - rect.origin.x) / rect.size.width).clamp(0., 1.),
                        );
                        let raw = min + r * (max - min);
                        let stepped = if step > 0. {
                            (raw / step).round() * step
                        } else {
                            raw.round()
                        };
                        let next = stepped.clamp(min, max);
                        plugins::update(|state| {
                            state.set_value(id, key, &serde_json::Value::from(next));
                        });
                        cx.notify();
                    };
                    let on_move = on_slider.clone();
                    let slider_el = div()
                        .id(SharedString::from(format!("plugin-volume-slider-{id}-{key}")))
                        .relative()
                        .w(px(140.))
                        .h(px(24.))
                        .cursor_pointer()
                        .child(
                            div()
                                .absolute()
                                .top(px(10.))
                                .left_0()
                                .w_full()
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(color("--slider-track-background")),
                        )
                        .when(ratio > 0., |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(10.))
                                    .left_0()
                                    .w(gpui::relative(ratio))
                                    .h(px(4.))
                                    .rounded(px(2.))
                                    .bg(color("--background-brand")),
                            )
                        })
                        .child(
                            canvas(
                                move |bounds, _, _| track_for_canvas.set(bounds),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(gpui::relative(ratio))
                                .ml(px(-7.))
                                .top(px(5.))
                                .size(px(14.))
                                .rounded_full()
                                .border_1()
                                .border_color(color("--border-normal"))
                                .bg(rgba(0xffffffff)),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                                on_slider(event.position, cx);
                            }),
                        )
                        .on_mouse_move(cx.listener(move |_, event: &MouseMoveEvent, _, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                on_move(event.position, cx);
                            }
                        }));
                    let questify_sound_spec = if id == "Questify" {
                        match key {
                            "questCompletedAlertVolume" => {
                                Some(("questCompletedAlertSound", "bop_message1"))
                            }
                            "newQuestAlertVolume" => Some(("newQuestAlertSound", "discodo")),
                            "newExcludedQuestAlertVolume" => {
                                Some(("newExcludedQuestAlertSound", "discodo"))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let test_btn = questify_sound_spec.map(|(sound_key, fallback_sound)| {
                        let test_label = if crate::plugins::questify::is_ru_locale() {
                            "Тест"
                        } else {
                            "Test"
                        };
                        div()
                            .id(SharedString::from(format!("plugin-volume-test-{id}-{key}")))
                            .h(px(32.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(color("--control-secondary-border-default"))
                            .bg(color("--control-secondary-background-default"))
                            .text_color(color("--control-secondary-text-default"))
                            .text_size(px(13.))
                            .font_weight(FontWeight(500.))
                            .cursor_pointer()
                            .hover(|style| {
                                style
                                    .bg(color("--control-secondary-background-hover"))
                                    .border_color(color("--control-secondary-border-hover"))
                            })
                            .on_click(cx.listener(move |_, _, _, _| {
                                let snap = plugins::snapshot();
                                let raw_sound = snap.value(id, sound_key);
                                let sound_name = raw_sound
                                    .as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(fallback_sound);
                                let vol =
                                    (snap.value(id, key).as_f64().unwrap_or(100.) as f32 / 100.)
                                        .clamp(0., 1.);
                                let _ = crate::sounds::play_with(
                                    sound_name,
                                    vol,
                                    dc_voice::sound::Output::Default,
                                );
                            }))
                            .child(test_label)
                    });
                    row(
                        label_text,
                        desc_text,
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(slider_el)
                            .child(
                                div()
                                    .min_w(px(38.))
                                    .flex()
                                    .justify_end()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(format!("{current:.0}%")),
                            )
                            .children(test_btn),
                    )
                } else {
                    let stepper = |sign: f64, glyph: &'static str| {
                        let next = (current + sign * step).clamp(min, max);
                        div()
                            .id(SharedString::from(format!(
                                "plugin-step-{id}-{key}-{}",
                                if sign < 0. { "down" } else { "up" }
                            )))
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(color("--control-secondary-border-default"))
                            .bg(color("--control-secondary-background-default"))
                            .text_color(color("--control-secondary-text-default"))
                            .text_size(px(16.))
                            .cursor_pointer()
                            .hover(|style| style.bg(color("--control-secondary-background-hover")))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                plugins::update(|state| {
                                    state.set_value(id, key, &serde_json::Value::from(next));
                                });
                                cx.notify();
                            }))
                            .child(glyph)
                    };
                    let shown = if current.fract() == 0. {
                        format!("{current:.0}")
                    } else {
                        format!("{current}")
                    };
                    row(
                        label_text,
                        desc_text,
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(stepper(-1., "\u{2212}"))
                            .child(
                                div()
                                    .min_w(px(40.))
                                    .flex()
                                    .justify_center()
                                    .text_size(px(16.))
                                    .text_color(color("--text-strong"))
                                    .child(shown),
                            )
                            .child(stepper(1., "+")),
                    )
                }
            }
            Kind::Select { options, .. } => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label(label_text))
                .child(subtle(desc_text))
                .child(div().flex().flex_col().gap(px(4.)).children(
                    options.iter().enumerate().map(|(index, (name, lit))| {
                        let selected = lit.matches(&value);
                        let lit = *lit;
                        div()
                            .id(SharedString::from(format!(
                                "plugin-option-{id}-{key}-{index}"
                            )))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .p(px(8.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(selected, |this| this.bg(color("--background-mod-normal")))
                            .hover(|style| style.bg(color("--background-mod-muted")))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                plugins::update(|state| {
                                    state.set_value(id, key, &lit.to_value());
                                });
                                cx.notify();
                            }))
                            .child(render::radio_dot(selected))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .text_color(color("--text-default"))
                                    .child(plugins::i18n::tr(name)),
                            )
                    }),
                ))
                .into_any_element(),
            Kind::Text { .. } => {
                let field = self.settings_extra.mods.fields.get(&(id, key)).cloned();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(label(label_text))
                    .child(subtle(desc_text))
                    .children(field.map(|editor| {
                        let focus = gpui::Focusable::focus_handle(editor.read(cx), cx);
                        div()
                            .min_h(px(40.))
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(color("--input-border-default"))
                            .bg(color("--input-background-default"))
                            .cursor_text()
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                                window.focus(&focus, cx);
                            })
                            .child(editor)
                    }))
                    .into_any_element()
            }
            Kind::List {
                fields,
                trailing_empty,
                object_key,
                ..
            } => self.list_setting_editor(
                id,
                key,
                label_text,
                desc_text,
                fields,
                *trailing_empty,
                *object_key,
                &value,
                cx,
            ),
        };
        match idle {
            Some(idle) => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(control)
                .child(idle)
                .into_any_element(),
            None => control,
        }
    }

    /// Makes the boxes of a plugin's text settings, filled with their values; typing stores the text.
    fn plugin_fields_ready(&mut self, def: &'static Def, cx: &mut Context<Self>) {
        let state = plugins::snapshot();
        for setting in def.settings {
            let Kind::Text { .. } = setting.kind else {
                continue;
            };
            let slot = (def.id, setting.key);
            if self.settings_extra.mods.fields.contains_key(&slot) {
                continue;
            }
            let value = state.value(def.id, setting.key);
            let editor = cx.new(|cx| {
                let mut editor = crate::editor::Editor::new(super::search::field_style(), cx);
                editor.set_text(value.as_str().unwrap_or(""));
                editor
            });
            let (id, key) = slot;
            let sub = cx.subscribe(
                &editor,
                move |_, editor, _: &crate::editor::EditorEvent, cx| {
                    let text = editor.read(cx).text().to_owned();
                    plugins::update(|state| {
                        state.set_value(id, key, &serde_json::Value::from(text));
                    });
                    cx.notify();
                },
            );
            self.settings_extra.mods.field_subs.push(sub);
            self.settings_extra.mods.fields.insert(slot, editor);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn list_setting_editor(
        &self,
        id: &'static str,
        key: &'static str,
        title: &'static str,
        description: &'static str,
        fields: &'static [ListField],
        trailing_empty: bool,
        object_key: Option<&'static str>,
        value: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        {
            let mut snapshots = self.settings_extra.mods.list_snapshots.borrow_mut();
            if snapshots.get(&(id, key)) != Some(value) {
                self.settings_extra
                    .mods
                    .list_fields
                    .borrow_mut()
                    .retain(|(p, k, _, _), _| !(*p == id && *k == key));
                snapshots.insert((id, key), value.clone());
            }
        }
        let (rows, stored_len) = list_rows_for_editor(fields, value, trailing_empty);
        let stored_rows = value.as_array().cloned().unwrap_or_default();
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(label(title))
            .when(!description.is_empty(), |this| {
                this.child(subtle(description.to_owned()))
            });
        for (row_index, entry) in rows.iter().enumerate() {
            let is_trailing_empty =
                trailing_empty && row_index >= stored_len && list_row_empty(fields, entry);
            let row_title = list_row_title(fields, object_key, entry, row_index, is_trailing_empty);
            let mut card = div()
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(solid("--background-base-low"))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-strong"))
                                .child(row_title),
                        )
                        .when(trailing_empty, |this| {
                            let stored_for_delete = stored_rows.clone();
                            this.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "plugin-list-delete-{id}-{key}-{row_index}"
                                    )))
                                    .flex_none()
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(color("--background-mod-subtle")))
                                    .child(super::super::icon(
                                        "menu_delete_message",
                                        18.,
                                        "--interactive-icon-default",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(next) =
                                            list_row_removed(&stored_for_delete, row_index)
                                        {
                                            this.settings_extra
                                                .mods
                                                .list_snapshots
                                                .borrow_mut()
                                                .insert((id, key), next.clone());
                                            plugins::update(|state| {
                                                state.set_value(id, key, &next);
                                            });
                                        }
                                        this.settings_extra
                                            .mods
                                            .list_fields
                                            .borrow_mut()
                                            .retain(|(p, k, _, _), _| !(*p == id && *k == key));
                                        cx.notify();
                                    })),
                            )
                        }),
                );
            for field in fields {
                if Some(field.key) == object_key {
                    continue;
                }
                let current_val = entry
                    .get(field.key)
                    .cloned()
                    .unwrap_or_else(|| field.kind.default_value());
                match field.kind {
                    ListFieldKind::Text {
                        placeholder,
                        max_len,
                        ..
                    } => {
                        let initial = current_val.as_str().unwrap_or_default();
                        let editor = self.list_field_editor(
                            id,
                            key,
                            fields,
                            row_index,
                            field.key,
                            initial,
                            placeholder,
                            max_len,
                            cx,
                        );
                        let focus = gpui::Focusable::focus_handle(editor.read(cx), cx);
                        card = card.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .when(!field.label.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-default"))
                                            .child(plugins::i18n::tr(field.label)),
                                    )
                                })
                                .child(
                                    div()
                                        .min_h(px(36.))
                                        .px(px(10.))
                                        .py(px(8.))
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(color("--input-border-default"))
                                        .bg(color("--input-background-default"))
                                        .cursor_text()
                                        .on_mouse_down(
                                            gpui::MouseButton::Left,
                                            move |_, window, cx| {
                                                window.focus(&focus, cx);
                                            },
                                        )
                                        .child(editor),
                                ),
                        );
                    }
                    ListFieldKind::Select { options, .. } => {
                        let stored_for_select = stored_rows.clone();
                        card = card.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .when(!field.label.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-default"))
                                            .child(plugins::i18n::tr(field.label)),
                                    )
                                })
                                .child(div().flex().flex_col().gap(px(4.)).children(
                                    options.iter().enumerate().map(|(opt_idx, (opt_name, lit))| {
                                        let selected = lit.matches(&current_val);
                                        let lit = *lit;
                                        let stored_click = stored_for_select.clone();
                                        let field_key = field.key;
                                        div()
                                            .id(SharedString::from(format!(
                                                "plugin-list-opt-{id}-{key}-{row_index}-{field_key}-{opt_idx}"
                                            )))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .p(px(6.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .when(selected, |this| {
                                                this.bg(color("--background-mod-normal"))
                                            })
                                            .hover(|style| style.bg(color("--background-mod-muted")))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let next = list_row_updated(
                                                    fields,
                                                    &stored_click,
                                                    row_index,
                                                    field_key,
                                                    lit.to_value(),
                                                );
                                                this.settings_extra
                                                    .mods
                                                    .list_snapshots
                                                    .borrow_mut()
                                                    .insert((id, key), next.clone());
                                                plugins::update(|state| {
                                                    state.set_value(id, key, &next);
                                                });
                                                cx.notify();
                                            }))
                                            .child(render::radio_dot(selected))
                                            .child(
                                                div()
                                                    .text_size(px(14.))
                                                    .line_height(px(18.))
                                                    .text_color(color("--text-default"))
                                                    .child(plugins::i18n::tr(opt_name)),
                                            )
                                    }),
                                )),
                        );
                    }
                    ListFieldKind::Switch { .. } => {
                        let on = current_val.as_bool().unwrap_or(false);
                        let stored_for_switch = stored_rows.clone();
                        let field_key = field.key;
                        card = card.child(row(
                            plugins::i18n::tr(field.label),
                            plugins::i18n::tr(field.description),
                            render::plugin_switch(
                                SharedString::from(format!(
                                    "plugin-list-switch-{id}-{key}-{row_index}-{field_key}"
                                )),
                                on,
                                move |this, next_on| {
                                    let next = list_row_updated(
                                        fields,
                                        &stored_for_switch,
                                        row_index,
                                        field_key,
                                        serde_json::Value::Bool(next_on),
                                    );
                                    this.settings_extra
                                        .mods
                                        .list_snapshots
                                        .borrow_mut()
                                        .insert((id, key), next.clone());
                                    plugins::update(|state| {
                                        state.set_value(id, key, &next);
                                    });
                                },
                                cx,
                            ),
                        ));
                    }
                }
            }
            if let Some(err) = super::super::plugin_hooks::list_row_error(id, key, entry) {
                card = card.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--text-feedback-critical"))
                        .child(err),
                );
            }
            list = list.child(card);
        }
        list.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn list_field_editor(
        &self,
        id: &'static str,
        key: &'static str,
        fields: &'static [ListField],
        row_index: usize,
        field_key: &'static str,
        initial: &str,
        placeholder: &'static str,
        max_len: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<crate::editor::Editor> {
        let slot = (id, key, row_index, field_key);
        if let Some((editor, _)) = self.settings_extra.mods.list_fields.borrow().get(&slot) {
            return editor.clone();
        }
        let editor = cx.new(|cx| {
            let mut editor = crate::editor::Editor::new(super::search::field_style(), cx);
            editor.set_single_line(true);
            if !placeholder.is_empty() {
                editor.set_placeholder_message(plugins::i18n::tr(placeholder));
            }
            editor.set_text(initial);
            editor
        });
        let sub = cx.subscribe(
            &editor,
            move |this, editor, _: &crate::editor::EditorEvent, cx| {
                let text: String = editor.read(cx).text().chars().take(max_len).collect();
                let current = plugins::snapshot().value(id, key);
                let stored = current.as_array().cloned().unwrap_or_default();
                let next = list_row_updated(
                    fields,
                    &stored,
                    row_index,
                    field_key,
                    serde_json::Value::from(text),
                );
                this.settings_extra
                    .mods
                    .list_snapshots
                    .borrow_mut()
                    .insert((id, key), next.clone());
                plugins::update(|state| {
                    state.set_value(id, key, &next);
                });
                cx.notify();
            },
        );
        self.settings_extra
            .mods
            .list_fields
            .borrow_mut()
            .insert(slot, (editor.clone(), sub));
        editor
    }

    /// Backup & Restore: import a backup, export ours.
    pub(super) fn backup_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let outcome = self
            .settings_extra
            .mods
            .outcome
            .as_ref()
            .map(|outcome| match outcome {
                Ok(report) => report_lines(report),
                Err(error) => vec![error.clone()],
            });
        let failed = matches!(self.settings_extra.mods.outcome, Some(Err(_)));
        let ru = plugins::i18n::is_ru();
        vec![
            heading(if ru { "Импорт" } else { "Import" }),
            row(
                if ru { "Импорт резервной копии" } else { "Import a backup" },
                if ru {
                    "Резервная копия Equicord или Vencord (страница Backup & Restore, Export Settings) либо файл, сохранённый здесь. Читаются только настройки плагинов; неуказанные плагины сохраняют свои настройки."
                } else {
                    "An Equicord or Vencord backup (their Backup & Restore page, Export Settings), or a file exported here. \
                     Only plugin settings are read; plugins it does not name keep their settings."
                },
                pressable(
                    "mods-import",
                    if ru { "Импортировать" } else { "Import" },
                    ButtonKind::Primary,
                )
                .on_click(cx.listener(|this, _, _, cx| this.pick_backup(cx))),
            ),
            div()
                .when_some(outcome, |this, lines| {
                    this.mt(px(16.))
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(color(if failed {
                            "--background-feedback-mod-critical"
                        } else {
                            "--background-mod-normal"
                        }))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .children(lines.into_iter().map(|line| {
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .text_color(color("--text-default"))
                                .child(line)
                        }))
                })
                .into_any_element(),
            divider(),
            heading(if ru { "Экспорт" } else { "Export" }),
            row(
                if ru { "Экспорт настроек плагинов" } else { "Export plugin settings" },
                if ru {
                    "Сохраняет список включённых плагинов и их настройки в файл для повторного импорта."
                } else {
                    "Saves which plugins are on and their settings to a file that can be imported here again."
                },
                pressable(
                    "mods-export",
                    if ru { "Экспортировать" } else { "Export" },
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(|this, _, _, cx| this.save_backup(cx))),
            ),
            div()
                .when_some(self.settings_extra.mods.exported.clone(), |this, path| {
                    this.mt(px(16.)).child(subtle(if ru {
                        format!("Сохранено в {path}")
                    } else {
                        format!("Saved to {path}")
                    }))
                })
                .into_any_element(),
        ]
    }

    fn pick_backup(&mut self, cx: &mut Context<Self>) {
        let picked = super::super::native_dialog::open_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            },
            super::super::native_dialog::JSON_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let outcome = cx
                .background_executor()
                .spawn(async move { import_file(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings_extra.mods.outcome = Some(outcome);
                cx.notify();
            });
        })
        .detach();
    }

    fn save_backup(&mut self, cx: &mut Context<Self>) {
        let directory = crate::storage::home_dir().unwrap_or_default();
        let name = format!(
            "shadowcord-plugins-{}.json",
            chrono::Local::now().format("%Y-%m-%d")
        );
        let body =
            serde_json::to_vec_pretty(&plugins::export(&plugins::snapshot())).unwrap_or_default();
        let chosen = super::super::native_dialog::save_path(
            &directory,
            Some(&name),
            super::super::native_dialog::JSON_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let write_path = path.clone();
            let saved = cx
                .background_executor()
                .spawn(async move { std::fs::write(&write_path, body).is_ok() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if saved {
                    this.settings_extra.mods.exported = Some(path.display().to_string());
                } else {
                    this.show_app_toast(
                        if plugins::i18n::is_ru() {
                            "Не удалось сохранить файл."
                        } else {
                            "The file could not be saved."
                        },
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `openPluginModal`: the Plugins page with the plugin's card unfolded.
    pub(in crate::ui) fn open_plugin_settings(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(def) = plugins::def(id) else {
            return;
        };
        self.open_settings_page("plugins", cx);
        self.settings_extra.mods.expanded.insert(def.id);
        self.plugin_fields_ready(def, cx);
        self.plugins_remeasure_card(def.id);
    }

    /// The harness's `plugin` step: `state`, `master on|off`, `on <id>`, `off <id>`, `set <id> <key> <json>`,
    /// `import <path>`, `fold <id>`.
    #[cfg(feature = "capture")]
    pub(crate) fn script_plugin(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["state"] => plugins::snapshot().to_value().to_string(),
            ["master", switch @ ("on" | "off")] => {
                plugins::update(|state| state.master = *switch == "on");
                format!("master {switch}")
            }
            [switch @ ("on" | "off"), id] => match plugins::def(id) {
                Some(def) => {
                    plugins::update(|state| state.set_enabled(def.id, *switch == "on"));
                    format!("{} {switch}", def.id)
                }
                None => format!("no plugin {id}"),
            },
            ["set", id, key, value @ ..] => {
                let text = value.join(" ");
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                    return format!("cannot read {text}");
                };
                let mut stored = false;
                plugins::update(|state| stored = state.set_value(id, key, &value));
                if stored {
                    format!("{id}.{key} = {value}")
                } else {
                    format!("{id}.{key} cannot be {value}")
                }
            }
            // `all on|off`: every plugin's own switch, for the plugins-off check's states.
            ["all", switch @ ("on" | "off")] => {
                plugins::update(|state| {
                    for def in plugins::DEFS {
                        state.set_enabled(def.id, *switch == "on");
                    }
                });
                format!("all {switch}")
            }
            // `scramble`: every setting to a value other than its default (the last option, the top of the range,
            // the other side of a switch), so a check with the master off also has every setting changed.
            ["scramble"] => {
                plugins::update(|state| {
                    for def in plugins::DEFS {
                        for setting in def.settings {
                            state.set_value(def.id, setting.key, &setting.scrambled());
                        }
                    }
                });
                "scrambled".to_owned()
            }
            // `demo-connections`: the open DM's fetched profile gets three connected accounts, locally (for the
            // ShowConnections frames; nothing is sent).
            ["demo-connections"] => {
                let Some(user) = self
                    .current_dm()
                    .and_then(|dm| self.stores.dm_recipient(dm))
                    .map(|known| known.id)
                else {
                    return "demo-connections: no DM open".to_owned();
                };
                let key = format!("profile:{user}");
                let mut body = self.fetched.get(&key).cloned().unwrap_or_else(|| serde_json::json!({}));
                body["connected_accounts"] = serde_json::json!([
                    {"type": "github", "id": "1", "name": "octocat", "verified": true},
                    {"type": "steam", "id": "76561197960287930", "name": "gabelogannewell", "verified": true},
                    {"type": "xbox", "id": "x", "name": "Major Nelson", "verified": false}
                ]);
                self.fetched.insert(key, body);
                cx.notify();
                "demo-connections: 3 accounts".to_owned()
            }
            // `demo-reactors <message> <emoji>`: the reactors WhoReacted would have fetched for a reaction, locally: every
            // cached user, repeated to `count` (for its frames; nothing is sent).
            ["demo-reactors", message, emoji, count] => {
                let count: usize = count.parse().unwrap_or(3);
                let mut users: Vec<serde_json::Value> = self
                    .stores
                    .users
                    .values()
                    .filter(|user| !user.bot)
                    .map(|user| serde_json::json!({"id": user.id.to_string(), "username": user.username, "avatar": user.avatar}))
                    .collect();
                users.sort_by_key(|user| user["id"].as_str().unwrap_or_default().to_owned());
                let users: Vec<_> = users.iter().cycle().take(count).cloned().collect();
                let key = format!("plugin-who-reacted:{message}:{emoji}:0");
                self.requested.insert(key.clone());
                self.fetched.insert(key, serde_json::Value::Array(users));
                cx.notify();
                format!("demo-reactors: {count} on {message} {emoji}")
            }
            // `demo-user <id> <username>`: ValidUser's answer for a mentioned user arrives as `GET /users/<id>` would
            // bring it (for its frames when the network is out; the hover and request are logged by the plugin).
            ["demo-user", id, username] => {
                let key = format!("plugin-valid-user:{id}");
                self.requested.insert(key.clone());
                let body = serde_json::json!({"id": id, "username": username, "global_name": username});
                let ours = self.valid_user_fetched(&key, &body, cx);
                format!("demo-user: {id} {username} ({})", if ours { "merged" } else { "not ValidUser's" })
            }
            // `demo-favorite <emoji key>`: the emoji is made a favourite as the picker's star does (its settings write is
            // blocked in captures), for FavoriteEmojiFirst's frames.
            ["demo-favorite", key] => {
                self.toggle_favorite_emoji(key);
                cx.notify();
                format!("demo-favorite: {:?}", self.favorite_emoji_keys())
            }
            // `token <id> fake|clear`: a stand-in sign-in to a plugin's own service, in memory only
            // (`plugin_hooks/service_auth.rs`); nothing is sent.
            ["token", id, value @ ("fake" | "clear")] => self.script_service_token(id, *value == "fake", cx),
            // `image-file <key> <path>`: a picture from a local file under `key`, as if the network had brought it
            // (a capture-only stand-in for a plugin service's CDN, which the replay has not recorded).
            ["image-file", key, path @ ..] => match std::fs::read(path.join(" ")) {
                Ok(bytes) => {
                    let key = (*key).to_owned();
                    self.requested.insert(key.clone());
                    self.update(crate::net::Update::Image { key, bytes }, cx);
                    "image-file: delivered".to_owned()
                }
                Err(error) => format!("image-file: {error}"),
            },
            ["decor", "state"] => self.decor_state_line(),
            ["streaks", "state"] => self.streaks_state_line(),
            ["transcriber", rest @ ..] => self.transcriber_script(rest),
            ["decor", "open"] => {
                self.decor_script_open(cx);
                self.decor_state_line()
            }
            // `effects`: what the plugins did since the last `effects` (`plugins::note`), `{}` when nothing.
            ["effects"] => {
                let mut effects = plugins::effects();
                if plugins::clear_urls::rules_loaded() {
                    effects.insert("clearurls:rules-loaded".to_owned(), 1);
                }
                plugins::reset_effects();
                format!("effects {}", serde_json::to_string(&effects).unwrap_or_default())
            }
            ["fold", id] => match plugins::def(id) {
                Some(def) => {
                    self.settings_extra.mods.expanded.insert(def.id);
                    self.plugin_fields_ready(def, cx);
                    self.plugins_remeasure_card(def.id);
                    format!("{} unfolded", def.id)
                }
                None => format!("no plugin {id}"),
            },
            ["import", path @ ..] => {
                let outcome = import_file(std::path::Path::new(&path.join(" ")));
                let line = match &outcome {
                    Ok(report) => report_lines(report).join(" "),
                    Err(error) => error.clone(),
                };
                self.settings_extra.mods.outcome = Some(outcome);
                line
            }
            _ => "usage: plugin state | master on|off | on|off <id> | all on|off | scramble | effects | set <id> <key> <json> | fold <id> | import <path>"
                .to_owned(),
        }
    }
}

/// A setting is listed unless the original hides it while a switch of its plugin is off.
fn shown(def: &Def, setting: &plugins::Setting, state: &plugins::State) -> bool {
    plugins::SHOWN_WHEN
        .iter()
        .find(|(id, key, _)| *id == def.id && *key == setting.key)
        .is_none_or(|(id, _, switch)| state.value(id, switch) == serde_json::Value::Bool(true))
}

fn list_row_empty(fields: &[ListField], row: &serde_json::Value) -> bool {
    fields.iter().all(|field| match row.get(field.key) {
        None | Some(serde_json::Value::Null) => true,
        Some(value) => *value == field.kind.default_value(),
    })
}

fn list_rows_for_editor(
    fields: &[ListField],
    value: &serde_json::Value,
    trailing_empty: bool,
) -> (Vec<serde_json::Value>, usize) {
    let mut rows = value.as_array().cloned().unwrap_or_default();
    let stored_len = rows.len();
    if trailing_empty && rows.last().is_none_or(|row| !list_row_empty(fields, row)) {
        rows.push(serde_json::Value::Object(plugins::default_list_row(
            fields,
            &[],
        )));
    }
    (rows, stored_len)
}

fn list_row_updated(
    fields: &[ListField],
    stored: &[serde_json::Value],
    row_index: usize,
    field_key: &str,
    next: serde_json::Value,
) -> serde_json::Value {
    let mut rows = stored.to_vec();
    while rows.len() <= row_index {
        rows.push(serde_json::Value::Object(plugins::default_list_row(
            fields,
            &[],
        )));
    }
    let mut obj = rows[row_index]
        .as_object()
        .cloned()
        .unwrap_or_else(|| plugins::default_list_row(fields, &[]));
    obj.insert(field_key.to_owned(), next);
    rows[row_index] = serde_json::Value::Object(obj);
    serde_json::Value::Array(rows)
}

fn list_row_removed(stored: &[serde_json::Value], row_index: usize) -> Option<serde_json::Value> {
    if row_index >= stored.len() {
        return None;
    }
    let mut rows = stored.to_vec();
    rows.remove(row_index);
    Some(serde_json::Value::Array(rows))
}

fn list_row_title(
    fields: &[ListField],
    object_key: Option<&'static str>,
    entry: &serde_json::Value,
    row_index: usize,
    is_trailing_empty: bool,
) -> String {
    if let Some(key_name) = object_key
        && let Some(key_val) = entry.get(key_name)
    {
        if let Some(field) = fields.iter().find(|field| field.key == key_name)
            && let ListFieldKind::Select { options, .. } = field.kind
            && let Some((label, _)) = options.iter().find(|(_, lit)| lit.matches(key_val))
        {
            return plugins::i18n::tr(label).to_owned();
        }
        if let Some(text) = key_val.as_str()
            && !text.is_empty()
        {
            return text.to_owned();
        }
    }
    if let Some(name) = entry.get("name").and_then(serde_json::Value::as_str)
        && !name.is_empty()
    {
        return name.to_owned();
    }
    if is_trailing_empty {
        return if plugins::i18n::is_ru() {
            "Новая строка"
        } else {
            "New row"
        }
        .to_owned();
    }
    if plugins::i18n::is_ru() {
        format!("Строка {}", row_index + 1)
    } else {
        format!("Row {}", row_index + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::Lit;

    #[test]
    fn list_editor_helpers_keep_an_empty_row_last_and_update_cleanly() {
        const SCOPES: &[(&str, Lit)] = &[("Mine", Lit::Str("mine")), ("All", Lit::Str("all"))];
        const FIELDS: &[ListField] = &[
            ListField {
                key: "find",
                label: "Find",
                description: "",
                kind: ListFieldKind::Text {
                    default: "",
                    max_len: 50,
                    placeholder: "Find",
                },
            },
            ListField {
                key: "scope",
                label: "Scope",
                description: "",
                kind: ListFieldKind::Select {
                    options: SCOPES,
                    default: 0,
                },
            },
        ];
        let (rows, stored_len) = list_rows_for_editor(FIELDS, &serde_json::json!([]), true);
        assert_eq!(stored_len, 0);
        assert_eq!(rows.len(), 1);
        assert!(list_row_empty(FIELDS, &rows[0]));

        let updated = list_row_updated(FIELDS, &[], 0, "find", serde_json::json!("brb"));
        assert_eq!(
            updated,
            serde_json::json!([{"find": "brb", "scope": "mine"}])
        );
        let (rows_after, stored_after) = list_rows_for_editor(FIELDS, &updated, true);
        assert_eq!(stored_after, 1);
        assert_eq!(rows_after.len(), 2);
        assert!(!list_row_empty(FIELDS, &rows_after[0]));
        assert!(list_row_empty(FIELDS, &rows_after[1]));

        let removed = list_row_removed(updated.as_array().unwrap(), 0).unwrap();
        assert_eq!(removed, serde_json::json!([]));
        assert_eq!(list_row_removed(updated.as_array().unwrap(), 1), None);
    }

    #[test]
    fn the_search_reads_names_descriptions_authors_tags_and_settings() {
        let def = plugins::def("MessageClickActions").unwrap();
        assert!(matches(def, ""));
        assert!(matches(def, "messageclick"));
        assert!(matches(def, "mca"));
        assert!(matches(def, "double-click"));
        assert!(matches(def, "двойном"));
        assert!(matches(def, "direct messages"));
        assert!(matches(def, "chat"));
        assert!(matches(def, "чат"));
        assert!(!matches(def, "tracking"));

        let bf = plugins::def("BetterFolders").unwrap();
        assert!(matches(bf, "better folders"));
        assert!(matches(bf, "bf"));
    }

    #[test]
    fn filter_plugins_handles_status_tags_and_favorites_sort() {
        let mut state = plugins::State::default();
        state.set_enabled("ClearURLs", true);
        state.set_favorite("ClearURLs", true);
        state.set_enabled("MessageClickActions", false);

        let favs = filter_plugins(&state, "", StatusFilter::Favorites, &[], |_| false);
        assert_eq!(
            favs.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec!["ClearURLs"]
        );

        let enabled = filter_plugins(&state, "", StatusFilter::Enabled, &[], |_| false);
        assert_eq!(enabled[0].id, "ClearURLs");
        assert!(!enabled.iter().any(|d| d.id == "MessageClickActions"));

        let disabled = filter_plugins(&state, "", StatusFilter::Disabled, &[], |_| false);
        assert!(disabled.iter().any(|d| d.id == "MessageClickActions"));
        assert!(!disabled.iter().any(|d| d.id == "ClearURLs"));

        let only_new = filter_plugins(&state, "", StatusFilter::New, &[], |id| {
            id == "MessageClickActions"
        });
        assert_eq!(
            only_new.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec!["MessageClickActions"]
        );

        let equicord = filter_plugins(&state, "", StatusFilter::Equicord, &[], |_| false);
        assert!(!equicord.is_empty());
        assert!(equicord.iter().all(|d| d.origin == Origin::Equicord));

        let vencord = filter_plugins(&state, "", StatusFilter::Vencord, &[], |_| false);
        assert!(!vencord.is_empty());
        assert!(vencord.iter().all(|d| d.origin == Origin::Vencord));

        let multi_privacy = filter_plugins(
            &state,
            "",
            StatusFilter::All,
            &[PluginTag::Privacy, PluginTag::Utility],
            |_| false,
        );
        assert!(!multi_privacy.is_empty());
        assert!(multi_privacy.iter().all(|d| {
            let t = plugins::tags_for(d.id);
            t.contains(&PluginTag::Privacy) && t.contains(&PluginTag::Utility)
        }));
        assert_eq!(multi_privacy[0].id, "ClearURLs");

        state.set_favorite("AutoJumpToMessage", true);
        let multi_chat = filter_plugins(
            &state,
            "",
            StatusFilter::All,
            &[PluginTag::Chat, PluginTag::Utility],
            |_| false,
        );
        assert!(!multi_chat.is_empty());
        assert!(multi_chat.iter().all(|d| {
            let t = plugins::tags_for(d.id);
            t.contains(&PluginTag::Chat) && t.contains(&PluginTag::Utility)
        }));
        assert_eq!(multi_chat[0].id, "AutoJumpToMessage");
    }

    #[test]
    fn new_plugin_tracker_seeds_first_launch_and_expires_after_48_hours() {
        let ids = ["Alpha", "Beta", "Gamma"];
        let (seeded, first_new) = compute_new_plugins(&ids, None, 1_000_000);
        assert!(first_new.is_empty());
        assert_eq!(seeded["Alpha"], 1_000_000);

        let ids_with_delta = ["Alpha", "Beta", "Gamma", "Delta"];
        let (updated, second_new) = compute_new_plugins(
            &ids_with_delta,
            Some(&seeded),
            1_000_000 + NEW_PLUGIN_WINDOW_SECS + 1,
        );
        assert_eq!(second_new, HashSet::from(["Delta".to_owned()]));

        let (_, expired_new) = compute_new_plugins(
            &ids_with_delta,
            Some(&updated),
            1_000_000 + NEW_PLUGIN_WINDOW_SECS * 2 + 2,
        );
        assert!(expired_new.is_empty());
    }

    #[test]
    fn the_report_names_what_was_kept_and_skipped() {
        let report = Report {
            ported: vec!["ClearURLs"],
            turned_on: 1,
            kept: vec!["A".to_owned(), "B".to_owned()],
            kept_off: 3,
            invalid: vec![],
            skipped: vec!["Quick CSS and themes"],
            voice_totals: Some(serde_json::json!({"7": 1, "8": 2})),
        };
        assert_eq!(
            report_lines(&report),
            vec![
                "Imported 1 plugin (1 turned on).",
                "2 plugins it turns on are not built in yet. Their settings are kept and apply once they are built in.",
                "VoiceStats: voice time with 2 people.",
                "Not imported: Quick CSS and themes.",
            ]
        );
    }
}
