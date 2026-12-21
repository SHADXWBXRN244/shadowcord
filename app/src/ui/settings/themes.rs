//! Settings -> Themes page (Local `.theme.css`, Theme Store, Online Theme Links, QuickCSS)
//! and runtime hooks for remote `@import`/font/wallpaper fetches, hot-reload, and font registration.

use super::client_theme::solid;
use super::i18n::{is_ru, tr};
use super::{ButtonKind, button, color, divider, render};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use crate::themes::{self, StoreEntry, StoreSource};
use crate::ui::{MONO, Root, editor_style};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, FontWeight, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, PathPromptOptions,
    Pixels, SharedString, StatefulInteractiveElement, Styled, StyledImage as _, Window, canvas, div,
    img, px, rgba,
};
use serde_json::Value;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
fn material_supported(material: themes::BackgroundMaterial) -> bool {
    use std::sync::OnceLock;
    use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    static BUILD: OnceLock<u32> = OnceLock::new();
    let build = *BUILD.get_or_init(|| {
        if std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION").is_ok_and(|v| v == "1" || v == "true") {
            return 0;
        }
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: the initialized structure has the size and lifetime RtlGetVersion requires.
        if unsafe { windows::Wdk::System::SystemServices::RtlGetVersion(&mut info) }.is_ok() {
            info.dwBuildNumber
        } else {
            0
        }
    });
    match material {
        Opaque => true,
        Acrylic => build >= 17763,
        Mica => build >= 22621,
    }
}

#[cfg(target_os = "windows")]
fn native_handle(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut _))
}

#[cfg(target_os = "windows")]
fn clear_mica(window: &Window) {
    use windows::Win32::Graphics::Dwm::{DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE, DwmSetWindowAttribute};
    let Some(hwnd) = native_handle(window) else {
        return;
    };
    // The GPUI Opaque and Blurred paths change the accent policy only.
    // SAFETY: the handle belongs to this live window and the typed value
    // remains alive for the synchronous DWM call.
    let value = DWMSBT_NONE;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::from_ref(&value).cast(),
            size_of_val(&value) as u32,
        )
    };
}

// GPUI extends the client into the caption. With a translucent frame Windows can
// still paint its own buttons under ours. Keep WS_BORDER: removing both halves
// of WS_CAPTION changes the client insets, even on a maximized window.
#[cfg(target_os = "windows")]
fn glass_style(style: u32, glass: bool) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::{WS_BORDER, WS_DLGFRAME, WS_THICKFRAME};
    let required = WS_BORDER.0 | WS_THICKFRAME.0;
    if style & required != required {
        return None;
    }
    let next = if glass {
        style & !WS_DLGFRAME.0
    } else {
        style | WS_DLGFRAME.0
    };
    (next != style).then_some(next)
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MaterialPlan {
    next: themes::BackgroundMaterial,
    clear_mica: bool,
    clear_acrylic_first: bool,
    apply_appearance: bool,
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptionAction {
    /// Fullscreen or non-standard window style: leave styles and tracked state alone.
    Ignore,
    /// Window already matches desired glass caption state: mark settled with no Win32 writes.
    Settle(bool),
    /// Write the new `GWL_STYLE` and refresh the frame; mark settled if `SetWindowLongW` succeeds.
    Update { next_style: u32, glass: bool },
}

#[cfg(target_os = "windows")]
fn caption_action(style: u32, glass: bool, is_fullscreen: bool) -> CaptionAction {
    use windows::Win32::UI::WindowsAndMessaging::{WS_BORDER, WS_THICKFRAME};
    let required = WS_BORDER.0 | WS_THICKFRAME.0;
    if is_fullscreen || style & required != required {
        return CaptionAction::Ignore;
    }
    match glass_style(style, glass) {
        Some(next_style) => CaptionAction::Update { next_style, glass },
        None => CaptionAction::Settle(glass),
    }
}

/// Per-HWND backdrop and caption state. Kept with the window rather than `Root` so switching accounts,
/// adding an account, or logging out onto the login screen reuses the real window state on the same HWND.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WindowSurfaceState {
    material: themes::BackgroundMaterial,
    suppressed_caption: bool,
    caption_sync_queued: bool,
}

#[cfg(target_os = "windows")]
impl WindowSurfaceState {
    fn wants_glass(&self) -> bool {
        self.material != themes::BackgroundMaterial::Opaque
    }

    fn sync_material(
        &mut self,
        translucent: bool,
        configured: themes::BackgroundMaterial,
        supported: bool,
    ) -> MaterialPlan {
        use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
        let next = if translucent && configured != Opaque && supported {
            configured
        } else {
            Opaque
        };
        if self.material == next {
            return MaterialPlan {
                next,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: false,
            };
        }
        let prev = self.material;
        self.material = next;
        MaterialPlan {
            next,
            clear_mica: prev == Mica,
            clear_acrylic_first: prev == Acrylic && next == Mica,
            apply_appearance: true,
        }
    }

    fn queue_caption_sync(&mut self, is_fullscreen: bool) -> bool {
        if is_fullscreen
            || self.caption_sync_queued
            || self.wants_glass() == self.suppressed_caption
        {
            return false;
        }
        self.caption_sync_queued = true;
        true
    }

    fn finish_caption_sync(&mut self, action: CaptionAction, style_written: bool) {
        self.caption_sync_queued = false;
        match action {
            CaptionAction::Ignore => {}
            CaptionAction::Settle(glass) => self.suppressed_caption = glass,
            CaptionAction::Update { glass, .. } if style_written => {
                self.suppressed_caption = glass;
            }
            CaptionAction::Update { .. } => {}
        }
    }
}

#[cfg(target_os = "windows")]
thread_local! {
    static WINDOW_SURFACES: RefCell<std::collections::HashMap<usize, WindowSurfaceState>> =
        RefCell::new(std::collections::HashMap::new());
}

#[cfg(target_os = "windows")]
fn sync_window_material_for_window(window: &Window, translucent: bool) -> bool {
    use gpui::WindowBackgroundAppearance as Appearance;
    use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
    let Some(hwnd) = native_handle(window) else {
        return false;
    };
    let key = hwnd.0 as usize;
    let configured = if translucent {
        themes::background_material()
    } else {
        Opaque
    };
    let supported = configured != Opaque && material_supported(configured);
    let plan = WINDOW_SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        let state = surfaces.entry(key).or_default();
        state.sync_material(translucent, configured, supported)
    });
    if plan.apply_appearance {
        if plan.clear_mica {
            clear_mica(window);
        }
        if plan.clear_acrylic_first {
            window.set_background_appearance(Appearance::Opaque);
        }
        window.set_background_appearance(match plan.next {
            Opaque => Appearance::Opaque,
            Acrylic => Appearance::Blurred,
            Mica => Appearance::MicaBackdrop,
        });
    }
    plan.next != Opaque
}

#[cfg(target_os = "windows")]
fn sync_glass_caption_for_window(window: &Window, cx: &mut gpui::App) {
    let Some(hwnd) = native_handle(window) else {
        return;
    };
    let key = hwnd.0 as usize;
    let should_defer = WINDOW_SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        let state = surfaces.entry(key).or_default();
        state.queue_caption_sync(window.is_fullscreen())
    });
    if !should_defer {
        return;
    }
    // Applying a frame change can synchronously send a resize. Do it outside
    // the render pass and never modify GPUI's temporary fullscreen styles.
    window.defer(cx, move |window, _| {
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_STYLE, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_NOZORDER, SetWindowLongW, SetWindowPos,
        };
        let Some(hwnd) = native_handle(window) else {
            WINDOW_SURFACES.with(|surfaces| {
                if let Some(state) = surfaces.borrow_mut().get_mut(&key) {
                    state.finish_caption_sync(CaptionAction::Ignore, false);
                }
            });
            return;
        };
        let is_fullscreen = window.is_fullscreen();
        let glass = WINDOW_SURFACES.with(|surfaces| {
            surfaces
                .borrow()
                .get(&key)
                .is_some_and(WindowSurfaceState::wants_glass)
        });
        let action = if is_fullscreen {
            CaptionAction::Ignore
        } else {
            // SAFETY: synchronous style access for our live main window on its UI thread.
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
            caption_action(style, glass, false)
        };
        let style_written = match action {
            CaptionAction::Update { next_style, .. } => {
                // SAFETY: modify one style bit only. The original style is nonzero.
                unsafe { SetWindowLongW(hwnd, GWL_STYLE, next_style as i32) != 0 }
            }
            CaptionAction::Ignore | CaptionAction::Settle(_) => false,
        };
        WINDOW_SURFACES.with(|surfaces| {
            let mut surfaces = surfaces.borrow_mut();
            let state = surfaces.entry(key).or_default();
            state.finish_caption_sync(action, style_written);
        });
        if style_written {
            // SAFETY: refresh the same frame without moving, resizing or activating it.
            let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER;
            let _ = unsafe { SetWindowPos(hwnd, None, 0, 0, 0, 0, flags) };
        }
    });
}

/// Restores an opaque backdrop and standard caption style on screens without a `Root` (such as the login screen).
#[cfg(target_os = "windows")]
pub(in crate::ui) fn sync_opaque_window(window: &Window, cx: &mut gpui::App) {
    sync_window_material_for_window(window, false);
    sync_glass_caption_for_window(window, cx);
}

#[cfg(target_os = "windows")]
impl Root {
    pub(in crate::ui) fn sync_glass_caption(&self, window: &Window, cx: &mut Context<Self>) {
        sync_glass_caption_for_window(window, cx);
    }

    fn sync_window_material(&mut self, window: &Window, translucent: bool) -> bool {
        sync_window_material_for_window(window, translucent)
    }
}

// A transparent theme on an opaque swap chain exposes the white DirectX
// clear. Fill it with the current base palette, including while a wallpaper
// loads. Under native glass keep enough tint for readable foreground text.
fn frame_tint(base: gpui::Rgba, mut surface: gpui::Rgba, glass: bool) -> gpui::Rgba {
    if surface.a >= 1. {
        return surface;
    }
    let backing = if glass { 0.62 } else { 1. };
    let alpha = surface.a + (1. - surface.a) * backing;
    surface.a /= alpha;
    let mut frame = base.blend(surface);
    frame.a = alpha;
    frame
}

impl Root {
    pub(in crate::ui) fn frame_background(&mut self, window: &Window) -> gpui::Rgba {
        let base = crate::ui::theme();
        let fallback = gpui::rgba(base.color("--background-base-lowest"));
        let surface = if super::client_theme::active().is_some() || themes::has_backdrop() {
            fallback
        } else if let Some(frame) = crate::ui::theme_layout()
            .and_then(|_| themes::color_override("--app-frame-background", base))
        {
            crate::ui::with_saturation(frame)
        } else {
            color("--background-base-lowest")
        };
        #[cfg(target_os = "windows")]
        let glass = self.sync_window_material(window, surface.a < 1.);
        #[cfg(not(target_os = "windows"))]
        let glass = {
            let _ = window;
            false
        };
        frame_tint(fallback, surface, glass)
    }
}

#[cfg(test)]
mod material_tests {
    use super::frame_tint;
    use gpui::rgba;

    #[cfg(target_os = "windows")]
    #[test]
    fn glass_hides_only_the_caption_and_restores_even_when_cleared_by_earlier_root() {
        use super::{CaptionAction, caption_action, glass_style};
        use windows::Win32::UI::WindowsAndMessaging::{
            WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_MAXIMIZE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
            WS_SYSMENU, WS_THICKFRAME,
        };
        let controls = WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
        for state in [0, WS_MAXIMIZE.0] {
            let normal = controls.0 | WS_CAPTION.0 | state;
            let hidden = glass_style(normal, true).unwrap();
            assert_eq!(normal ^ hidden, WS_DLGFRAME.0);
            assert_eq!(hidden, controls.0 | WS_BORDER.0 | state);
            // Already cleared by an earlier Root: asking for glass is a no-op, asking for opaque restores WS_DLGFRAME.
            assert_eq!(glass_style(hidden, true), None);
            assert_eq!(glass_style(hidden, false), Some(normal));
            assert_eq!(glass_style(normal, false), None);
            // Fullscreen / missing frame bits are never modified.
            assert_eq!(glass_style(0, false), None);
            assert_eq!(glass_style(0, true), None);
            assert_eq!(caption_action(hidden, false, true), CaptionAction::Ignore);
            assert_eq!(
                caption_action(hidden, true, false),
                CaptionAction::Settle(true)
            );
            assert_eq!(
                caption_action(hidden, false, false),
                CaptionAction::Update {
                    next_style: normal,
                    glass: false,
                }
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn window_surface_state_transitions_across_roots_and_settles() {
        use super::{CaptionAction, MaterialPlan, WindowSurfaceState, caption_action};
        use crate::themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
        use windows::Win32::UI::WindowsAndMessaging::{
            WS_BORDER, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
        };
        let normal = (WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CAPTION).0;
        let hidden = (WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_BORDER).0;

        // Shared HWND state survives across Root replacements (account switch / logout).
        let mut surface = WindowSurfaceState::default();
        // Cold start on opaque screen: settled, does nothing.
        assert_eq!(
            surface.sync_material(false, Opaque, false),
            MaterialPlan {
                next: Opaque,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: false,
            }
        );
        assert!(!surface.queue_caption_sync(false));

        // First Root applies Mica and clears WS_DLGFRAME.
        assert_eq!(
            surface.sync_material(true, Mica, true),
            MaterialPlan {
                next: Mica,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );
        assert!(surface.queue_caption_sync(false));
        // Duplicate render before defer runs does not re-queue.
        assert!(!surface.queue_caption_sync(false));
        let action = caption_action(normal, surface.wants_glass(), false);
        assert_eq!(
            action,
            CaptionAction::Update {
                next_style: hidden,
                glass: true,
            }
        );
        surface.finish_caption_sync(action, true);
        // Settled Mica state does nothing on subsequent frames (including a second Root wanting Mica).
        assert_eq!(
            surface.sync_material(true, Mica, true),
            MaterialPlan {
                next: Mica,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: false,
            }
        );
        assert!(!surface.queue_caption_sync(false));

        // Account switch or logout to Opaque on the same HWND clears Mica and restores WS_DLGFRAME.
        assert_eq!(
            surface.sync_material(false, Opaque, false),
            MaterialPlan {
                next: Opaque,
                clear_mica: true,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );
        // While fullscreen, caption style is not queued or touched.
        assert!(!surface.queue_caption_sync(true));
        // Once out of fullscreen, caption restore queues and settles.
        assert!(surface.queue_caption_sync(false));
        let restore = caption_action(hidden, surface.wants_glass(), false);
        assert_eq!(
            restore,
            CaptionAction::Update {
                next_style: normal,
                glass: false,
            }
        );
        surface.finish_caption_sync(restore, true);
        // Settled Opaque state does nothing on subsequent frames.
        assert!(!surface.queue_caption_sync(false));
        assert!(!surface.sync_material(false, Opaque, false).apply_appearance);

        // Acrylic -> Mica clears acrylic first, and Mica -> Acrylic clears mica.
        assert_eq!(
            surface.sync_material(true, Acrylic, true),
            MaterialPlan {
                next: Acrylic,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );
        assert_eq!(
            surface.sync_material(true, Mica, true),
            MaterialPlan {
                next: Mica,
                clear_mica: false,
                clear_acrylic_first: true,
                apply_appearance: true,
            }
        );
        assert_eq!(
            surface.sync_material(true, Acrylic, true),
            MaterialPlan {
                next: Acrylic,
                clear_mica: true,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );

        // If WS_DLGFRAME was already cleared by an earlier Root while state says not suppressed,
        // caption_action settles without rewriting styles so later frames do nothing.
        let mut fresh = WindowSurfaceState::default();
        fresh.sync_material(true, Mica, true);
        assert!(fresh.queue_caption_sync(false));
        let already_clear = caption_action(hidden, fresh.wants_glass(), false);
        assert_eq!(already_clear, CaptionAction::Settle(true));
        fresh.finish_caption_sync(already_clear, false);
        assert!(!fresh.queue_caption_sync(false));
    }

    #[test]
    fn transparent_themes_have_a_readable_base_without_whitening_opaque_themes() {
        for token in [0x18191cff, 0xfdfdfdff] {
            let base = rgba(token);
            assert_eq!(frame_tint(base, rgba(0), false), base);
            let opaque = rgba(0x42aaffff);
            assert_eq!(frame_tint(base, opaque, true), opaque);
            let clear = frame_tint(base, rgba(0), true);
            assert_eq!(clear.r, base.r);
            assert!(clear.a > 0.5 && clear.a < 1.);
            let tint = rgba(0x55222244);
            assert_eq!(frame_tint(base, tint, false), base.blend(tint));
            let composed = frame_tint(base, tint, true);
            assert!(composed.a > clear.a && composed.a < 1.);
            assert!(
                (composed.r * composed.a - (tint.r * tint.a + base.r * (1. - tint.a) * clear.a))
                    .abs()
                    < 0.0001
            );
        }
    }
}

const STORE_FETCH_KEY: &str = "theme:store:bd";
const GITHUB_FETCH_KEY: &str = "theme:store:gh";
const GITHUB_PAGE_FETCH_PREFIX: &str = "theme:store:gh:page:";
const STORE_PAGE_SIZE: usize = 40;
const STORE_INSTALL_PREFIX: &str = "theme:store:install:";
const GH_TREE_PREFIX: &str = "theme:gh-tree:";
const PREVIEW_FETCH_PREFIX: &str = "theme:preview:";
const THUMB_FETCH_PREFIX: &str = "theme:thumb:";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ThemesTab {
    #[default]
    Local,
    Store,
    Online,
    QuickCss,
}

impl ThemesTab {
    const ALL: &'static [Self] = &[Self::Local, Self::Store, Self::Online, Self::QuickCss];

    fn label(self) -> &'static str {
        match self {
            Self::Local => tr("Local Themes", "Локальные темы"),
            Self::Store => tr("Theme Store", "Магазин тем"),
            Self::Online => tr("Online Themes", "Онлайн-темы"),
            Self::QuickCss => "QuickCSS",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StoreFilter {
    #[default]
    All,
    Curated,
    BetterDiscord,
    GitHub,
}

impl StoreFilter {
    const ALL: &'static [Self] = &[Self::All, Self::Curated, Self::BetterDiscord, Self::GitHub];

    fn label(self) -> &'static str {
        match self {
            Self::All => tr("All", "Все"),
            Self::Curated => tr("Verified", "Проверенные"),
            Self::BetterDiscord => "BetterDiscord",
            Self::GitHub => "GitHub",
        }
    }

    fn matches(self, source: StoreSource) -> bool {
        match self {
            Self::All => true,
            Self::Curated => source == StoreSource::Curated,
            Self::BetterDiscord => source == StoreSource::BetterDiscord,
            Self::GitHub => source == StoreSource::GitHub,
        }
    }
}

#[derive(Clone)]
struct ThemePreviewModal {
    id: String,
    name: String,
    author: String,
    download_url: Option<String>,
    repo: Option<(String, String)>,
    preview_url: Option<String>,
    css: Option<String>,
    loading: bool,
    error: Option<String>,
    is_local: bool,
}

#[derive(Clone)]
struct PendingGithubTarget {
    repo: String,
    branch: String,
    install_slug: Option<String>,
    preview_id: Option<String>,
}

struct ThemesUiState {
    tab: ThemesTab,
    store_filter: StoreFilter,
    store_visible_limit: usize,
    store_search: Option<Entity<Editor>>,
    online_editor: Option<Entity<Editor>>,
    quick_css_editor: Option<Entity<Editor>>,
    installing_ids: HashSet<String>,
    pending_github: HashMap<String, PendingGithubTarget>,
    preview: Option<ThemePreviewModal>,
    darken_track: Rc<Cell<Bounds<Pixels>>>,
    last_hot_reload: Instant,
    fallback_fonts_requested: HashSet<String>,
    fallback_fonts_registered: HashSet<String>,
    font_wait_timer_armed: bool,
}

impl Default for ThemesUiState {
    fn default() -> Self {
        Self {
            tab: ThemesTab::Local,
            store_filter: StoreFilter::All,
            store_visible_limit: STORE_PAGE_SIZE,
            store_search: None,
            online_editor: None,
            quick_css_editor: None,
            installing_ids: HashSet::new(),
            pending_github: HashMap::new(),
            preview: None,
            darken_track: Rc::new(Cell::new(Bounds::default())),
            last_hot_reload: Instant::now() - Duration::from_secs(10),
            fallback_fonts_requested: HashSet::new(),
            fallback_fonts_registered: HashSet::new(),
            font_wait_timer_armed: false,
        }
    }
}

thread_local! {
    static UI_STATE: RefCell<ThemesUiState> = RefCell::new(ThemesUiState::default());
}

fn open_themes_folder() {
    let Some(dir) = themes::themes_dir() else {
        return;
    };
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dir).spawn();
    }
}

fn heading(text: &'static str) -> AnyElement {
    div()
        .text_size(px(20.))
        .line_height(px(24.))
        .font_weight(FontWeight(600.))
        .text_color(color("--text-strong"))
        .child(text)
        .into_any_element()
}

fn subtle(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(px(18.))
        .text_color(color("--text-subtle"))
        .child(text.into())
}

fn small_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
) -> gpui::Stateful<gpui::Div> {
    let elem_id: SharedString = id.into();
    let inner_id: SharedString = format!("{elem_id}-btn").into();
    div()
        .id(elem_id)
        .cursor_pointer()
        .child(button(inner_id, label, kind))
}

fn tag_chip(text: impl Into<SharedString>, accent: bool) -> AnyElement {
    div()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(if accent {
            color("--background-brand")
        } else {
            color("--background-mod-subtle")
        })
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight(600.))
        .text_color(if accent {
            color("--white")
        } else {
            color("--text-muted")
        })
        .child(text.into())
        .into_any_element()
}

impl Root {
    /// Called each frame from `Root::render`: drives remote CSS/font/wallpaper fetches,
    /// registers newly downloaded `@font-face` fonts into GPUI, and hot-reloads local `.theme.css`
    /// files when the Themes page is open.
    pub(in crate::ui) fn themes_sync_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Hot-reload local `.theme.css` files every 1.5s while the Themes settings page is open.
        let on_themes_page = self
            .settings
            .as_ref()
            .is_some_and(|open| open.page == super::Page::Themes);
        if on_themes_page {
            let should_scan = UI_STATE.with(|s| {
                let mut st = s.borrow_mut();
                if st.last_hot_reload.elapsed() >= Duration::from_millis(1500) {
                    st.last_hot_reload = Instant::now();
                    true
                } else {
                    false
                }
            });
            if should_scan && themes::check_hot_reload() {
                cx.notify();
            }
        }

        if !themes::is_active() {
            return;
        }
        let base_theme = crate::ui::theme();

        // 1. Dispatch any pending remote CSS `@import` / Online URL / `@font-face` / wallpaper fetches
        for fetch in themes::take_pending_fetches(base_theme) {
            let key = fetch.request_key();
            let _ = self.requests.send(Request::PluginFetchBytes {
                key,
                url: fetch.url,
            });
        }

        // 2. Register any newly downloaded `@font-face` files into GPUI's DirectWrite/text system
        //    without cloning the full font buffer batch first (registering each face individually
        //    ensures one malformed face never blocks the rest and cuts peak RAM in half).
        let (new_fonts, next_wait) = themes::take_unregistered_font_bytes(base_theme);
        if !new_fonts.is_empty() {
            for face in new_fonts {
                let _ = window.text_system().add_fonts(vec![Cow::Owned(face)]);
            }
        }
        if let Some(delay) = next_wait {
            let arm = UI_STATE.with(|s| {
                let mut st = s.borrow_mut();
                if st.font_wait_timer_armed {
                    false
                } else {
                    st.font_wait_timer_armed = true;
                    true
                }
            });
            if arm {
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(delay + Duration::from_millis(50))
                        .await;
                    UI_STATE.with(|s| s.borrow_mut().font_wait_timer_armed = false);
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }

        // 3. Fallback: if a theme sets `--font: 'Figtree'` or `--code-font: 'JetBrains Mono'` without
        //    an `@font-face` rule, reuse the built-in Google Fonts downloader & cache seamlessly!
        for maybe_family in [
            themes::active_ui_font(base_theme),
            themes::active_code_font(base_theme),
        ] {
            let Some(family) = maybe_family else {
                continue;
            };
            if themes::has_font_faces_for(base_theme, &family) {
                continue;
            }
            let already_handled = UI_STATE.with(|s| {
                let st = s.borrow();
                st.fallback_fonts_registered.contains(&family)
                    || st.fallback_fonts_requested.contains(&family)
            });
            if already_handled {
                continue;
            }
            let cached = crate::plugins::font_loader::load_cached_faces(&family);
            if !cached.is_empty() {
                let cows: Vec<Cow<'static, [u8]>> = cached.into_iter().map(Cow::Owned).collect();
                let _ = window.text_system().add_fonts(cows);
                UI_STATE.with(|s| {
                    s.borrow_mut().fallback_fonts_registered.insert(family);
                });
                continue;
            }
            let should_req = UI_STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.fallback_fonts_requested.insert(family.clone())
            });
            if should_req {
                let _ = self.requests.send(Request::PluginFontLoad {
                    key: format!("theme:gfont:{family}"),
                    family,
                });
            }
        }
    }

    /// Handles `Update::Fetched` responses belonging to custom themes, `@import`s, fonts, wallpapers, and Store.
    pub(in crate::ui) fn themes_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == STORE_FETCH_KEY {
            let bytes = decode_b64_field(body);
            let err = body["error"].as_str();
            themes::apply_store_catalog_response(bytes.as_deref(), err);
            cx.notify();
            return true;
        }
        if key == GITHUB_FETCH_KEY {
            let bytes = decode_b64_field(body);
            let err = body["error"].as_str();
            themes::apply_github_catalog_response(bytes.as_deref(), err);
            cx.notify();
            return true;
        }
        if let Some(page_str) = key.strip_prefix(GITHUB_PAGE_FETCH_PREFIX) {
            let page = page_str.parse::<u32>().unwrap_or(1);
            let bytes = decode_b64_field(body);
            let err = body["error"].as_str();
            themes::append_github_catalog_response(bytes.as_deref(), err, page);
            cx.notify();
            return true;
        }
        if let Some(url) = key.strip_prefix(THUMB_FETCH_PREFIX) {
            let bytes = decode_b64_field(body);
            themes::handle_thumbnail_fetched(url, bytes.as_deref());
            cx.notify();
            return true;
        }
        if let Some(tree_id) = key.strip_prefix(GH_TREE_PREFIX) {
            let target = UI_STATE.with(|s| s.borrow_mut().pending_github.remove(tree_id));
            if let Some(target) = target {
                let resolved = decode_b64_field(body).and_then(|bytes| {
                    themes::pick_theme_css_from_github_tree(&bytes, &target.repo, &target.branch).ok()
                });
                match resolved {
                    Some(raw_url) => {
                        if let Some(slug) = target.install_slug {
                            let _ = self.requests.send(Request::PluginFetchBytes {
                                key: format!("{STORE_INSTALL_PREFIX}{slug}"),
                                url: raw_url.clone(),
                            });
                        }
                        if let Some(pid) = target.preview_id {
                            UI_STATE.with(|s| {
                                if let Some(p) = &mut s.borrow_mut().preview
                                    && p.id == pid
                                {
                                    p.download_url = Some(raw_url.clone());
                                }
                            });
                            let _ = self.requests.send(Request::PluginFetchBytes {
                                key: format!("{PREVIEW_FETCH_PREFIX}{pid}"),
                                url: raw_url,
                            });
                        }
                    }
                    None => {
                        let msg = if is_ru() {
                            format!("В {} не найден файл .theme.css", target.repo)
                        } else {
                            format!("No .theme.css file found in {}", target.repo)
                        };
                        if let Some(slug) = target.install_slug {
                            UI_STATE.with(|s| {
                                s.borrow_mut().installing_ids.remove(&slug);
                            });
                            self.put_app_toast(msg.clone(), false, cx);
                        }
                        if let Some(pid) = target.preview_id {
                            UI_STATE.with(|s| {
                                if let Some(p) = &mut s.borrow_mut().preview
                                    && p.id == pid
                                {
                                    p.loading = false;
                                    p.error = Some(msg);
                                }
                            });
                        }
                    }
                }
            }
            cx.notify();
            return true;
        }
        if let Some(pid) = key.strip_prefix(PREVIEW_FETCH_PREFIX) {
            let bytes = decode_b64_field(body);
            let err = body["error"].as_str().map(str::to_owned);
            UI_STATE.with(|s| {
                let mut st = s.borrow_mut();
                if let Some(p) = &mut st.preview
                    && p.id == pid
                {
                    p.loading = false;
                    match bytes.and_then(|b| String::from_utf8(b).ok()) {
                        Some(css) => {
                            p.css = Some(css);
                            p.error = None;
                        }
                        None => {
                            p.error = Some(err.unwrap_or_else(|| {
                                tr(
                                    "Failed to load theme CSS for preview.",
                                    "Не удалось загрузить CSS темы для предпросмотра.",
                                )
                                .to_owned()
                            }));
                        }
                    }
                }
            });
            cx.notify();
            return true;
        }
        if let Some(slug) = key.strip_prefix(STORE_INSTALL_PREFIX) {
            UI_STATE.with(|s| {
                s.borrow_mut().installing_ids.remove(slug);
            });
            let Some(bytes) = decode_b64_field(body) else {
                let msg = body["error"]
                    .as_str()
                    .unwrap_or_else(|| tr("Failed to download theme file.", "Не удалось скачать файл темы."));
                self.put_app_toast(msg.to_owned(), false, cx);
                cx.notify();
                return true;
            };
            match std::str::from_utf8(&bytes) {
                Ok(css) => match themes::install_local_theme(slug, css) {
                    Ok(filename) => {
                        let meta = dc_themes::parse_meta(css, slug);
                        self.show_success_toast(
                            if is_ru() {
                                format!("Установлена и включена {} ({filename})", meta.name)
                            } else {
                                format!("Installed & enabled {} ({filename})", meta.name)
                            },
                            cx,
                        );
                    }
                    Err(err) => {
                        self.put_app_toast(
                            if is_ru() {
                                format!("Ошибка установки: {err}")
                            } else {
                                format!("Install failed: {err}")
                            },
                            false,
                            cx,
                        );
                    }
                },
                Err(_) => {
                    self.put_app_toast(
                        tr(
                            "Downloaded theme is not valid UTF-8 CSS.",
                            "Скачанная тема не является корректным UTF-8 CSS.",
                        )
                        .to_owned(),
                        false,
                        cx,
                    );
                }
            }
            cx.notify();
            return true;
        }
        if let Some(family) = key.strip_prefix("theme:gfont:") {
            if body["ok"].as_bool() == Some(true) {
                UI_STATE.with(|s| {
                    s.borrow_mut().fallback_fonts_registered.remove(family);
                });
                cx.notify();
            }
            return true;
        }
        if key.starts_with("theme:css:")
            || key.starts_with("theme:font:")
            || key.starts_with("theme:bg:")
        {
            let bytes = decode_b64_field(body);
            let err = body["error"].as_str();
            themes::handle_fetched_bytes(key, bytes.as_deref(), err);
            cx.notify();
            return true;
        }
        false
    }

    /// Settings -> Gravecord -> Themes page.
    pub(super) fn themes_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        themes::init();
        let cfg = themes::config_snapshot();
        let active_tab = UI_STATE.with(|s| s.borrow().tab);
        let base_theme = crate::ui::theme();
        let diag = themes::diagnostics(base_theme);

        // Master enable switch + top tab bar
        let master = render::plugin_switch(
            "themes-master-switch".into(),
            cfg.enabled,
            |_, on| {
                themes::set_master_enabled(on);
            },
            cx,
        )
        .into_any_element();

        let master_row = div()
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
                    .child(
                        div()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(tr(
                                "Enable Custom Themes & QuickCSS",
                                "Включить пользовательские темы и QuickCSS",
                            )),
                    )
                    .child(subtle(tr(
                        "Load BetterDiscord & Vencord .theme.css files, Online Theme Links, Google Fonts, wallpapers, and live QuickCSS natively in GPUI.",
                        "Нативная загрузка тем BetterDiscord и Vencord (.theme.css), онлайн-ссылок, шрифтов Google Fonts, обоев и живого QuickCSS в GPUI.",
                    ))),
            )
            .child(master);

        let lightweight_switch = render::plugin_switch(
            "themes-lightweight-switch".into(),
            cfg.lightweight_mode,
            |_, on| {
                themes::set_lightweight_mode(on);
            },
            cx,
        )
        .into_any_element();

        let lightweight_row = div()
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
                    .child(
                        div()
                            .text_size(px(15.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(tr("Lightweight theme mode", "Лёгкий режим тем")),
                    )
                    .child(subtle(tr(
                        "Disables panel backdrop blur, unloads wallpaper cache when minimized, and limits custom fonts to weights 400/600/700.",
                        "Отключает размытие панелей (backdrop_blur), выгружает обои при сворачивании окна и ограничивает кастомные шрифты весами 400/600/700.",
                    ))),
            )
            .child(lightweight_switch);

        let tab_bar = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .children(ThemesTab::ALL.iter().copied().map(|tab| {
                let selected = tab == active_tab;
                div()
                    .id(SharedString::from(format!("themes-tab-{tab:?}")))
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .bg(if selected {
                        color("--background-brand")
                    } else {
                        color("--background-mod-subtle")
                    })
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .text_color(if selected {
                        color("--white")
                    } else {
                        color("--interactive-text-default")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        UI_STATE.with(|s| s.borrow_mut().tab = tab);
                        if tab == ThemesTab::Store {
                            this.ensure_store_loaded();
                        }
                        cx.notify();
                    }))
                    .child(tab.label())
            }));

        let backdrop_card = self.themes_backdrop_controls_card(&cfg, cx);
        let preview_panel = UI_STATE
            .with(|s| s.borrow().preview.clone())
            .map(|p| self.themes_preview_window(&p, &cfg, base_theme, cx));

        let mut out = vec![
            heading(tr("Themes", "Темы")),
            master_row.into_any_element(),
            lightweight_row.into_any_element(),
            #[cfg(target_os = "windows")]
            self.material_picker(cfg.background_material, cx),
            backdrop_card,
            tab_bar.into_any_element(),
            divider(),
        ];

        if let Some(panel) = preview_panel {
            out.push(panel);
            out.push(divider());
        }

        match active_tab {
            ThemesTab::Local => out.extend(self.themes_local_tab(&cfg, &diag, cx)),
            ThemesTab::Store => out.extend(self.themes_store_tab(cx)),
            ThemesTab::Online => out.extend(self.themes_online_tab(&cfg, cx)),
            ThemesTab::QuickCss => out.extend(self.themes_quick_css_tab(&cfg, &diag, cx)),
        }

        // Diagnostics card whenever custom themes or QuickCSS are active
        if cfg.has_any_active() {
            out.push(divider());
            out.push(self.themes_diagnostics_card(base_theme, &diag));
        }

        out
    }

    #[cfg(target_os = "windows")]
    fn material_picker(
        &self,
        selected: themes::BackgroundMaterial,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
        let mut choices = vec![(Opaque, tr("Off", "Выкл."))];
        if material_supported(Acrylic) {
            choices.push((Acrylic, "Acrylic"));
        }
        if material_supported(Mica) {
            choices.push((Mica, "Mica"));
        }
        let available = choices.len() > 1;
        let buttons = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(6.))
            .children(choices.into_iter().map(|(value, label)| {
                let kind = if value == selected {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                };
                small_btn(format!("theme-material-{value:?}"), label, kind).on_click(cx.listener(
                    move |_, _, _, cx| {
                        themes::set_background_material(value);
                        cx.notify();
                    },
                ))
            }));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(tr("Background Material", "Материал фона окна")),
            )
            .child(subtle(if available {
                tr(
                    "Choose a Windows backdrop for transparent themes. Acrylic blurs the windows behind Shadowcord. Mica uses your desktop wallpaper.",
                    "Выберите эффект фона Windows для прозрачных тем. Acrylic размывает окна за Shadowcord. Mica использует обои рабочего стола.",
                )
            } else {
                tr(
                    "Windows background effects are unavailable. Transparent themes use the app background.",
                    "Системные эффекты фона Windows недоступны. Прозрачные темы используют фон приложения.",
                )
            }))
            .when(available, |row| row.child(buttons))
            .into_any_element()
    }

    fn themes_local_tab(
        &mut self,
        _cfg: &themes::ThemesConfig,
        _diag: &dc_themes::ThemeDiagnostics,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let local = themes::local_themes_snapshot();
        let dir_label = themes::themes_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "%LOCALAPPDATA%\\shadowcord\\themes".to_owned());

        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                small_btn(
                    "themes-open-folder",
                    tr("Open Themes Folder", "Открыть папку тем"),
                    ButtonKind::Primary,
                )
                    .on_click(cx.listener(|_, _, _, _| {
                        open_themes_folder();
                    })),
            )
            .child(
                small_btn(
                    "themes-reload-local",
                    tr("Reload Themes", "Перезагрузить темы"),
                    ButtonKind::Secondary,
                )
                    .on_click(cx.listener(|this, _, _, cx| {
                        themes::reload_all_local();
                        this.show_success_toast(
                            tr("Reloaded local themes", "Локальные темы перезагружены").to_owned(),
                            cx,
                        );
                        cx.notify();
                    })),
            )
            .child(
                small_btn(
                    "themes-refresh-cache",
                    tr("Refresh Imports", "Обновить импорты"),
                    ButtonKind::Secondary,
                )
                    .on_click(cx.listener(|this, _, _, cx| {
                        themes::refresh_remote_cache();
                        this.show_success_toast(
                            tr(
                                "Refreshing remote @import cache...",
                                "Обновление кэша удалённых @import...",
                            )
                            .to_owned(),
                            cx,
                        );
                        cx.notify();
                    })),
            );

        let mut out = vec![
            subtle(if is_ru() {
                format!(
                    "Поместите файлы .theme.css (BetterDiscord или Vencord) в {dir_label}. Изменения применяются автоматически."
                )
            } else {
                format!(
                    "Drop BetterDiscord or Vencord .theme.css files into {dir_label}. Edits hot-reload automatically."
                )
            })
            .into_any_element(),
            actions.into_any_element(),
        ];

        if local.is_empty() {
            out.push(
                div()
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(solid("--background-surface-high"))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-strong"))
                            .child(tr(
                                "No local themes installed yet",
                                "Локальные темы ещё не установлены",
                            )),
                    )
                    .child(subtle(tr(
                        "Drop a .theme.css file into the themes folder, or open the Theme Store tab to install popular themes in one click.",
                        "Поместите файл .theme.css в папку тем или откройте вкладку «Магазин тем», чтобы установить популярные темы в один клик.",
                    )))
                    .child(
                        div().pt(px(4.)).child(
                            small_btn(
                                "themes-go-store",
                                tr("Browse Theme Store", "Открыть магазин тем"),
                                ButtonKind::Primary,
                            )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    UI_STATE.with(|s| s.borrow_mut().tab = ThemesTab::Store);
                                    this.ensure_store_loaded();
                                    cx.notify();
                                })),
                        ),
                    )
                    .into_any_element(),
            );
            return out;
        }

        let mut list = div().flex().flex_col().gap(px(10.));
        for item in local {
            let fname_toggle = item.filename.clone();
            let fname_preview = item.filename.clone();
            let fname_del = item.filename.clone();
            let preview_name = item.meta.name.clone();
            let preview_author = item.meta.author.clone();
            let toggle = render::plugin_switch(
                SharedString::from(format!("theme-toggle-{}", item.filename)),
                item.enabled,
                move |_, on| {
                    themes::toggle_local_theme(&fname_toggle, on);
                },
                cx,
            )
            .into_any_element();
            let mut subtitle_parts = Vec::new();
            if !item.meta.author.is_empty() {
                subtitle_parts.push(if is_ru() {
                    format!("от {}", item.meta.author)
                } else {
                    format!("by {}", item.meta.author)
                });
            }
            if !item.meta.version.is_empty() {
                subtitle_parts.push(format!("v{}", item.meta.version));
            }
            subtitle_parts.push(item.filename.clone());
            let subtitle_text = subtitle_parts.join(" · ");

            let card = div()
                .p(px(14.))
                .rounded(px(8.))
                .bg(solid("--background-surface-high"))
                .border_1()
                .border_color(if item.enabled {
                    color("--background-brand")
                } else {
                    color("--border-subtle")
                })
                .flex()
                .items_center()
                .justify_between()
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
                                .text_size(px(15.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-strong"))
                                .child(item.meta.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(color("--text-muted"))
                                .child(subtitle_text),
                        )
                        .when(!item.meta.description.is_empty(), |d| {
                            d.child(subtle(item.meta.description.clone()))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            small_btn(
                                SharedString::from(format!("theme-preview-{}", item.filename)),
                                tr("Preview", "Предпросмотр"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let css = themes::local_theme_css(&fname_preview);
                                UI_STATE.with(|s| {
                                    s.borrow_mut().preview = Some(ThemePreviewModal {
                                        id: format!("local:{}", fname_preview),
                                        name: preview_name.clone(),
                                        author: preview_author.clone(),
                                        download_url: None,
                                        repo: None,
                                        preview_url: None,
                                        css,
                                        loading: false,
                                        error: None,
                                        is_local: true,
                                    });
                                });
                                cx.notify();
                            })),
                        )
                        .child(
                            small_btn(
                                SharedString::from(format!("theme-del-{}", item.filename)),
                                tr("Delete", "Удалить"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                match themes::delete_local_theme(&fname_del) {
                                    Ok(()) => {
                                        this.show_success_toast(
                                            if is_ru() {
                                                format!("Удалена тема {fname_del}")
                                            } else {
                                                format!("Deleted {fname_del}")
                                            },
                                            cx,
                                        );
                                    }
                                    Err(err) => {
                                        this.put_app_toast(
                                            if is_ru() {
                                                format!("Ошибка удаления: {err}")
                                            } else {
                                                format!("Delete failed: {err}")
                                            },
                                            false,
                                            cx,
                                        );
                                    }
                                }
                                cx.notify();
                            })),
                        )
                        .child(toggle),
                );
            list = list.child(card);
        }
        out.push(list.into_any_element());
        out
    }

    fn ensure_store_loaded(&self) {
        if themes::mark_store_loading() {
            let _ = self.requests.send(Request::PluginFetchBytes {
                key: STORE_FETCH_KEY.to_owned(),
                url: themes::BETTERDISCORD_STORE_URL.to_owned(),
            });
        }
        if themes::mark_github_loading(false) {
            let _ = self.requests.send(Request::PluginFetchBytes {
                key: GITHUB_FETCH_KEY.to_owned(),
                url: themes::GITHUB_STORE_URL.to_owned(),
            });
        }
    }

    fn themes_backdrop_controls_card(
        &self,
        cfg: &themes::ThemesConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let custom_photo_name = cfg.custom_backdrop_path.as_deref().and_then(|p| {
            std::path::Path::new(p)
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_owned)
        });
        let darken_pct = cfg.backdrop_darken_percent;
        let darken_label = match darken_pct {
            Some(p) => format!("{p}%"),
            None => tr("Auto", "Авто").to_owned(),
        };
        let slider_ratio = f32::from(darken_pct.unwrap_or(55)) / 95.0;
        let track = UI_STATE.with(|s| s.borrow().darken_track.clone());
        let track_for_canvas = track.clone();

        let on_slider = move |position: gpui::Point<Pixels>, cx: &mut Context<Root>| {
            let rect = track.get();
            if rect.size.width <= px(0.) {
                return;
            }
            let ratio = ((position.x - rect.origin.x) / rect.size.width).clamp(0., 1.);
            let pct = (ratio * 95.0).round() as u8;
            themes::set_backdrop_darken_percent(Some(pct));
            cx.notify();
        };
        let on_move = on_slider.clone();

        let slider_el = div()
            .id("themes-darken-slider")
            .relative()
            .flex_1()
            .min_w(px(140.))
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
            .when(slider_ratio > 0., |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(10.))
                        .left_0()
                        .w(gpui::relative(slider_ratio))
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
                    .left(gpui::relative(slider_ratio))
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
                cx.listener(move |_, event: &MouseDownEvent, _, cx| on_slider(event.position, cx)),
            )
            .on_mouse_move(cx.listener(move |_, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    on_move(event.position, cx);
                }
            }));

        let tf = cfg.backdrop_transform;
        let bg_preview = themes::backdrop_image(crate::ui::theme(), 320.0, 180.0).map(|(pic, bg, fit)| {
            let obj_fit = match fit {
                themes::BackdropFit::Cover | themes::BackdropFit::Stretch => gpui::ObjectFit::Fill,
                themes::BackdropFit::Contain => gpui::ObjectFit::Contain,
            };
            let fit_btn = |id: &'static str, label: &'static str, target: themes::BackdropFit| {
                let selected = tf.fit == target;
                let mut next_tf = tf;
                next_tf.fit = target;
                div()
                    .id(id)
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(if selected {
                        color("--background-brand")
                    } else {
                        color("--background-mod-subtle")
                    })
                    .text_size(px(12.))
                    .font_weight(FontWeight(600.))
                    .text_color(if selected {
                        color("--white")
                    } else {
                        color("--text-muted")
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        themes::set_backdrop_transform(next_tf);
                        cx.notify();
                    }))
                    .child(label)
            };

            let preview_frame = div()
                .relative()
                .w(px(320.))
                .h(px(180.))
                .flex_none()
                .rounded(px(8.))
                .overflow_hidden()
                .border_1()
                .border_color(color("--border-normal"))
                .bg(solid("--background-base-lowest"))
                .child(
                    img(pic)
                        .size_full()
                        .object_fit(obj_fit)
                        .opacity(bg.opacity),
                )
                .when_some(bg.shading, |d, shade| {
                    d.child(div().absolute().inset_0().bg(rgba(shade)))
                })
                .child(
                    // Translucent Gravecord window layout wireframe so the crop/stretch framing is obvious
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .child(
                            div()
                                .w(px(26.))
                                .h_full()
                                .bg(rgba(0x0000_0048))
                                .border_r_1()
                                .border_color(rgba(0xffff_ff22)),
                        )
                        .child(
                            div()
                                .w(px(76.))
                                .h_full()
                                .bg(rgba(0x0000_0055))
                                .border_r_1()
                                .border_color(rgba(0xffff_ff22)),
                        )
                        .child(div().flex_1().h_full().bg(rgba(0x0000_0036))),
                );

            let controls_col = div()
                .flex_1()
                .min_w(px(220.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(subtle(tr("Fit:", "Масштаб:")))
                        .child(fit_btn("themes-fit-cover", tr("Cover", "Заполнить"), themes::BackdropFit::Cover))
                        .child(fit_btn("themes-fit-stretch", tr("Stretch", "Растянуть"), themes::BackdropFit::Stretch))
                        .child(fit_btn("themes-fit-contain", tr("Contain", "Вместить"), themes::BackdropFit::Contain)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(subtle(if is_ru() {
                            format!("Поворот ({}°):", tf.rotation_deg)
                        } else {
                            format!("Rotate ({}°):", tf.rotation_deg)
                        }))
                        .child(
                            small_btn("themes-bg-rot-l", "-90°", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.rotation_deg = (tf.rotation_deg + 270) % 360;
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            small_btn("themes-bg-rot-r", "+90°", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.rotation_deg = (tf.rotation_deg + 90) % 360;
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(subtle(if is_ru() {
                            format!("Зум ({}%):", tf.zoom_percent)
                        } else {
                            format!("Zoom ({}%):", tf.zoom_percent)
                        }))
                        .child(
                            small_btn("themes-bg-zoom-out", "-10%", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.zoom_percent = tf.zoom_percent.saturating_sub(10).max(100);
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            small_btn("themes-bg-zoom-in", "+10%", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.zoom_percent = tf.zoom_percent.saturating_add(10).min(250);
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(subtle(if is_ru() {
                            format!("Сдвиг ({}, {}):", tf.offset_x, tf.offset_y)
                        } else {
                            format!("Move ({}, {}):", tf.offset_x, tf.offset_y)
                        }))
                        .child(
                            small_btn("themes-bg-left", "←", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.offset_x = tf.offset_x.saturating_sub(10).max(-50);
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            small_btn("themes-bg-up", "↑", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.offset_y = tf.offset_y.saturating_sub(10).max(-50);
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            small_btn("themes-bg-down", "↓", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.offset_y = tf.offset_y.saturating_add(10).min(50);
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            small_btn("themes-bg-right", "→", ButtonKind::Secondary).on_click(
                                cx.listener(move |_, _, _, cx| {
                                    let mut next = tf;
                                    next.offset_x = tf.offset_x.saturating_add(10).min(50);
                                    themes::set_backdrop_transform(next);
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            small_btn("themes-bg-reset", tr("Reset", "Сбросить"), ButtonKind::Secondary).on_click(
                                cx.listener(|_, _, _, cx| {
                                    themes::reset_backdrop_transform();
                                    cx.notify();
                                }),
                            ),
                        ),
                );

            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(px(12.))
                .child(preview_frame)
                .child(controls_col)
                .into_any_element()
        });

        div()
            .p(px(14.))
            .rounded(px(8.))
            .bg(solid("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .flex()
            .flex_col()
            .gap(px(12.))
            .when_some(bg_preview, |d, pv| d.child(pv))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-strong"))
                                    .child(tr("Custom Wallpaper", "Свои обои")),
                            )
                            .child(subtle(
                                custom_photo_name
                                    .as_ref()
                                    .map(|n| {
                                        if is_ru() {
                                            format!("Выбрано фото: {n}")
                                        } else {
                                            format!("Active photo: {n}")
                                        }
                                    })
                                    .unwrap_or_else(|| {
                                        tr(
                                            "Override any theme backdrop with your own local image.",
                                            "Заменить фон любой темы своим локальным изображением.",
                                        )
                                        .to_owned()
                                    }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                small_btn(
                                    "themes-choose-photo",
                                    tr("Choose Photo...", "Выбрать фото..."),
                                    ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(|_, _, _, cx| {
                                    let picked = super::super::native_dialog::open_paths(
                                        PathPromptOptions {
                                            files: true,
                                            directories: false,
                                            multiple: false,
                                            prompt: None,
                                        },
                                        super::super::native_dialog::ALL_FILTERS,
                                        cx,
                                    );
                                    cx.spawn(async move |this, cx| {
                                        if let Ok(Ok(Some(paths))) = picked.await
                                            && let Some(path) = paths.into_iter().next()
                                        {
                                            let res = themes::set_custom_backdrop_from_file(&path);
                                            let _ = this.update(cx, |this, cx| {
                                                match res {
                                                    Ok(name) => this.show_success_toast(
                                                        if is_ru() {
                                                            format!("Обои установлены: {name}")
                                                        } else {
                                                            format!("Wallpaper set: {name}")
                                                        },
                                                        cx,
                                                    ),
                                                    Err(err) => this.put_app_toast(
                                                        if is_ru() {
                                                            format!("Ошибка обоев: {err}")
                                                        } else {
                                                            format!("Wallpaper failed: {err}")
                                                        },
                                                        false,
                                                        cx,
                                                    ),
                                                }
                                                cx.notify();
                                            });
                                        }
                                    })
                                    .detach();
                                })),
                            )
                            .when(custom_photo_name.is_some(), |d| {
                                d.child(
                                    small_btn("themes-clear-photo", tr("Clear", "Очистить"), ButtonKind::Secondary)
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            themes::clear_custom_backdrop();
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-strong"))
                            .child(if is_ru() {
                                format!("Затемнение фона: {darken_label}")
                            } else {
                                format!("Backdrop Darkening: {darken_label}")
                            }),
                    )
                    .child(slider_el)
                    .child(
                        small_btn("themes-darken-minus", "-5%", ButtonKind::Secondary).on_click(
                            cx.listener(move |_, _, _, cx| {
                                let next = darken_pct.unwrap_or(55).saturating_sub(5);
                                themes::set_backdrop_darken_percent(Some(next));
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        small_btn("themes-darken-plus", "+5%", ButtonKind::Secondary).on_click(
                            cx.listener(move |_, _, _, cx| {
                                let next = darken_pct.unwrap_or(55).saturating_add(5).min(95);
                                themes::set_backdrop_darken_percent(Some(next));
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        small_btn("themes-darken-auto", tr("Auto", "Авто"), ButtonKind::Secondary).on_click(
                            cx.listener(|_, _, _, cx| {
                                themes::set_backdrop_darken_percent(None);
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn themes_preview_window(
        &self,
        preview: &ThemePreviewModal,
        cfg: &themes::ThemesConfig,
        base_theme: dc_tokens::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let thumb_img = preview
            .preview_url
            .as_deref()
            .and_then(themes::thumbnail_image);
        if let Some(url) = preview.preview_url.as_deref()
            && themes::request_thumbnail_if_needed(url)
        {
            let _ = self.requests.send(Request::PluginFetchBytes {
                key: format!("{THUMB_FETCH_PREFIX}{url}"),
                url: url.to_owned(),
            });
        }

        let live_active = themes::is_live_preview_active();
        let preview_css = preview.css.clone();
        let install_slug = preview.id.clone();
        let install_url = preview.download_url.clone();
        let install_repo = preview.repo.clone();

        let compiled = preview
            .css
            .as_deref()
            .map(|css| themes::compile_preview(css, base_theme));

        let tok = |name: &str, fallback: u32| -> gpui::Rgba {
            compiled
                .as_ref()
                .and_then(|r| r.tokens.get(name).copied())
                .map(rgba)
                .unwrap_or_else(|| rgba(base_theme.get(name).unwrap_or(fallback)))
        };

        let bg_lowest = tok("--background-base-lowest", 0x1112_14ff);
        let bg_lower = tok("--background-base-lower", 0x1e1f_22ff);
        let bg_low = tok("--background-base-low", 0x2b2d_31ff);
        let bg_brand = tok("--background-brand", 0x5865_f2ff);
        let text_strong = tok("--text-strong", 0xf2f3_f5ff);
        let text_default = tok("--text-default", 0xdbde_e1ff);
        let text_muted = tok("--text-muted", 0x949b_a4ff);
        let input_bg = tok("--input-background-default", 0x383a_40ff);

        let scrim = cfg
            .backdrop_darken_percent
            .map(|p| {
                let a = ((p.min(95) as f32 / 100.0) * 255.0).round() as u32;
                rgba(a)
            })
            .or_else(|| compiled.as_ref().and_then(|r| r.background.shading).map(rgba));

        let mini_window = div()
            .relative()
            .w(px(360.))
            .h(px(206.))
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(color("--border-normal"))
            .bg(bg_lowest)
            .when_some(thumb_img.clone(), |d, pic| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(0.35)
                        .child(img(pic).size_full().object_fit(gpui::ObjectFit::Cover)),
                )
            })
            .when_some(scrim, |d, shade| {
                d.child(div().absolute().inset_0().bg(shade))
            })
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    // Server rail
                    .child(
                        div()
                            .w(px(34.))
                            .h_full()
                            .bg(bg_lowest)
                            .py(px(8.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(20.)).rounded(px(6.)).bg(bg_brand))
                            .child(div().size(px(20.)).rounded_full().bg(bg_low))
                            .child(div().size(px(20.)).rounded_full().bg(bg_low)),
                    )
                    // Channel list
                    .child(
                        div()
                            .w(px(96.))
                            .h_full()
                            .bg(bg_lower)
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight(700.))
                                    .text_color(text_strong)
                                    .child("Shadowcord"),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(3.))
                                    .rounded(px(4.))
                                    .bg(bg_low)
                                    .text_size(px(10.))
                                    .text_color(text_strong)
                                    .child(tr("# general", "# общий")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .text_size(px(10.))
                                    .text_color(text_muted)
                                    .child(tr("# themes", "# темы")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .text_size(px(10.))
                                    .text_color(text_muted)
                                    .child(tr("Voice Lounge", "Голосовой")),
                            ),
                    )
                    // Chat pane
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .bg(bg_low)
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(div().size(px(16.)).rounded_full().bg(bg_brand))
                                            .child(
                                                div()
                                                    .text_size(px(10.))
                                                    .font_weight(FontWeight(600.))
                                                    .text_color(text_strong)
                                                    .child(tr("User", "Пользователь")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.))
                                                    .text_color(text_muted)
                                                    .child(tr("Today at 23:30", "Сегодня, 23:30")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(text_default)
                                            .child(tr(
                                                "Live preview of colors, contrast and backdrop.",
                                                "Живой предпросмотр цветов, контраста и фона.",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(4.))
                                            .bg(bg_brand)
                                            .w(px(74.))
                                            .text_size(px(9.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(rgba(0xffff_ffff))
                                            .child(tr("Accent Button", "Кнопка")),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(24.))
                                    .px(px(8.))
                                    .rounded(px(6.))
                                    .bg(input_bg)
                                    .flex()
                                    .items_center()
                                    .text_size(px(9.))
                                    .text_color(text_muted)
                                    .child(tr("Message #general", "Написать в #общий")),
                            ),
                    ),
            );

        let swatches = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(
                [
                    (tr("Base", "Основа"), bg_low),
                    (tr("Sidebar", "Боковая"), bg_lower),
                    (tr("Frame", "Рамка"), bg_lowest),
                    (tr("Accent", "Акцент"), bg_brand),
                    (tr("Text", "Текст"), text_default),
                    (tr("Input", "Поле"), input_bg),
                ]
                .into_iter()
                .map(|(label, c)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .size(px(12.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(color("--border-subtle"))
                                .bg(c),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(color("--text-muted"))
                                .child(label),
                        )
                }),
            );

        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight(700.))
                            .text_color(color("--text-strong"))
                            .child(if is_ru() {
                                format!("Предпросмотр: {}", preview.name)
                            } else {
                                format!("Preview: {}", preview.name)
                            }),
                    )
                    .when(!preview.author.is_empty(), |d| {
                        d.child(subtle(if is_ru() {
                            format!("от {}", preview.author)
                        } else {
                            format!("by {}", preview.author)
                        }))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when_some(preview_css, |d, css| {
                        d.child(
                            small_btn(
                                "themes-preview-try-live",
                                if live_active {
                                    tr("Stop Live", "Остановить тест")
                                } else {
                                    tr("Try Live", "Примерить")
                                },
                                if live_active {
                                    ButtonKind::Primary
                                } else {
                                    ButtonKind::Secondary
                                },
                            )
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if themes::is_live_preview_active() {
                                    themes::set_live_preview_css(None);
                                } else {
                                    themes::set_live_preview_css(Some(css.clone()));
                                }
                                cx.notify();
                            })),
                        )
                    })
                    .when(!preview.is_local, |d| {
                        d.child(
                            small_btn(
                                "themes-preview-install",
                                tr("Install & Enable", "Установить и включить"),
                                ButtonKind::Primary,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(url) = &install_url {
                                    UI_STATE.with(|s| {
                                        s.borrow_mut().installing_ids.insert(install_slug.clone());
                                    });
                                    let _ = this.requests.send(Request::PluginFetchBytes {
                                        key: format!("{STORE_INSTALL_PREFIX}{install_slug}"),
                                        url: url.clone(),
                                    });
                                } else if let Some((repo, branch)) = &install_repo {
                                    let tree_id = format!("inst:{install_slug}");
                                    UI_STATE.with(|s| {
                                        let mut st = s.borrow_mut();
                                        st.installing_ids.insert(install_slug.clone());
                                        st.pending_github.insert(
                                            tree_id.clone(),
                                            PendingGithubTarget {
                                                repo: repo.clone(),
                                                branch: branch.clone(),
                                                install_slug: Some(install_slug.clone()),
                                                preview_id: None,
                                            },
                                        );
                                    });
                                    let _ = this.requests.send(Request::PluginFetchBytes {
                                        key: format!("{GH_TREE_PREFIX}{tree_id}"),
                                        url: format!(
                                            "https://api.github.com/repos/{repo}/git/trees/{branch}?recursive=1"
                                        ),
                                    });
                                }
                                cx.notify();
                            })),
                        )
                    })
                    .child(
                        small_btn("themes-preview-close", tr("Close", "Закрыть"), ButtonKind::Secondary)
                            .on_click(cx.listener(|_, _, _, cx| {
                                themes::set_live_preview_css(None);
                                UI_STATE.with(|s| s.borrow_mut().preview = None);
                                cx.notify();
                            })),
                    ),
            );

        let body = if preview.loading {
            subtle(tr(
                "Loading theme CSS for live preview...",
                "Загрузка CSS темы для предпросмотра...",
            ))
            .into_any_element()
        } else if let Some(err) = &preview.error {
            subtle(if is_ru() {
                format!("Предпросмотр недоступен: {err}")
            } else {
                format!("Preview unavailable: {err}")
            })
            .into_any_element()
        } else {
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .items_start()
                .when_some(thumb_img, |d, pic| {
                    d.child(
                        div()
                            .w(px(260.))
                            .h(px(156.))
                            .rounded(px(8.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .child(img(pic).size_full().object_fit(gpui::ObjectFit::Cover)),
                    )
                })
                .child(mini_window)
                .into_any_element()
        };

        div()
            .p(px(14.))
            .rounded(px(8.))
            .bg(solid("--background-surface-high"))
            .border_1()
            .border_color(color("--background-brand"))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(header)
            .child(body)
            .child(swatches)
            .into_any_element()
    }

    fn themes_store_tab(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let search_ed = UI_STATE.with(|s| {
            let mut st = s.borrow_mut();
            if let Some(ed) = &st.store_search {
                return ed.clone();
            }
            let ed = cx.new(|cx| {
                let mut e = Editor::search(editor_style(), cx);
                e.set_keeps_text(true);
                e.set_spellcheck(false);
                e.set_placeholder(
                    tr(
                        "Search themes or paste https://github.com/owner/repo",
                        "Поиск тем или вставьте https://github.com/owner/repo",
                    )
                    .to_owned(),
                );
                e
            });
            cx.subscribe(&ed, |_, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::Edited) {
                    UI_STATE.with(|s| s.borrow_mut().store_visible_limit = STORE_PAGE_SIZE);
                    cx.notify();
                }
            })
            .detach();
            st.store_search = Some(ed.clone());
            ed
        });

        let raw_query = search_ed.read(cx).text().trim().to_owned();
        let query = raw_query.to_lowercase();
        let active_filter = UI_STATE.with(|s| s.borrow().store_filter);
        let visible_limit = UI_STATE.with(|s| s.borrow().store_visible_limit.max(STORE_PAGE_SIZE));
        let (all_entries, loading, store_err) = themes::store_snapshot();
        let local_files: HashSet<String> = themes::local_themes_snapshot()
            .into_iter()
            .map(|t| t.filename.to_ascii_lowercase())
            .collect();
        let installing = UI_STATE.with(|s| s.borrow().installing_ids.clone());

        let mut filtered: Vec<StoreEntry> = all_entries
            .into_iter()
            .filter(|e| active_filter.matches(e.source))
            .filter(|e| {
                if query.is_empty() {
                    return true;
                }
                e.name.to_lowercase().contains(&query)
                    || e.author.to_lowercase().contains(&query)
                    || e.description.to_lowercase().contains(&query)
                    || e.tags.iter().any(|t| t.to_lowercase().contains(&query))
            })
            .collect();
        if active_filter == StoreFilter::All {
            // Put themes with real preview screenshots ahead of un-previewed themes and GitHub OG cards.
            filtered.sort_by_key(|entry| std::cmp::Reverse(entry.has_real_preview()));
        }
        let total_filtered = filtered.len();
        let filtered: Vec<StoreEntry> = filtered.into_iter().take(visible_limit).collect();

        let query_for_gh = raw_query.clone();
        let query_for_more = raw_query.clone();
        let search_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(solid("--input-background-default"))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .child(search_ed),
            )
            .child(
                small_btn(
                    "themes-gh-search",
                    tr("Search GitHub", "Найти на GitHub"),
                    ButtonKind::Primary,
                )
                .on_click(
                    cx.listener(move |this, _, _, cx| {
                        UI_STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            st.store_filter = StoreFilter::GitHub;
                            st.store_visible_limit = STORE_PAGE_SIZE;
                        });
                        if themes::mark_github_loading(true) {
                            let _ = this.requests.send(Request::PluginFetchBytes {
                                key: GITHUB_FETCH_KEY.to_owned(),
                                url: themes::github_search_url(&query_for_gh),
                            });
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                small_btn(
                    "themes-store-refresh",
                    if loading {
                        tr("Loading...", "Загрузка...")
                    } else {
                        tr("Reload Store", "Обновить каталог")
                    },
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.requests.send(Request::PluginFetchBytes {
                        key: STORE_FETCH_KEY.to_owned(),
                        url: themes::BETTERDISCORD_STORE_URL.to_owned(),
                    });
                    if themes::mark_github_loading(true) {
                        let _ = this.requests.send(Request::PluginFetchBytes {
                            key: GITHUB_FETCH_KEY.to_owned(),
                            url: themes::GITHUB_STORE_URL.to_owned(),
                        });
                    }
                    cx.notify();
                })),
            );

        let filter_row = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .children(StoreFilter::ALL.iter().copied().map(|flt| {
                let selected = flt == active_filter;
                div()
                    .id(SharedString::from(format!("themes-filter-{flt:?}")))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(if selected {
                        color("--background-brand")
                    } else {
                        color("--background-mod-subtle")
                    })
                    .text_size(px(12.))
                    .font_weight(FontWeight(600.))
                    .text_color(if selected {
                        color("--white")
                    } else {
                        color("--text-muted")
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        UI_STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            if st.store_filter != flt {
                                st.store_filter = flt;
                                st.store_visible_limit = STORE_PAGE_SIZE;
                            }
                        });
                        cx.notify();
                    }))
                    .child(flt.label())
            }));

        let mut out = vec![
            subtle(tr(
                "One-click install from BetterDiscord v3 (110+ themes) & GitHub (topic:betterdiscord-theme), with thumbnails & live preview.",
                "Установка тем из BetterDiscord v3 (110+ тем) и GitHub (topic:betterdiscord-theme) в один клик, с превью и живым предпросмотром.",
            ))
            .into_any_element(),
            search_row.into_any_element(),
            filter_row.into_any_element(),
        ];

        if let Some((owner, repo_name)) = themes::parse_github_repo_url(&raw_query) {
            let full = format!("{owner}/{repo_name}");
            let slug = format!("gh-{owner}-{repo_name}").to_ascii_lowercase();
            let repo_for_btn = full.clone();
            out.push(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(solid("--background-surface-high"))
                    .border_1()
                    .border_color(color("--background-brand"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-strong"))
                                    .child(format!(
                                        "{}: {full}",
                                        tr("GitHub Repo", "Репозиторий GitHub")
                                    )),
                            )
                            .child(subtle(tr(
                                "Automatically find and install .theme.css from this repository",
                                "Автоматически найти и установить .theme.css из этого репозитория",
                            ))),
                    )
                    .child(
                        small_btn(
                            "themes-install-direct-gh",
                            tr("Install Repo Theme", "Установить из репо"),
                            ButtonKind::Primary,
                        )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let tree_id = format!("direct:{slug}");
                                UI_STATE.with(|s| {
                                    let mut st = s.borrow_mut();
                                    st.installing_ids.insert(slug.clone());
                                    st.pending_github.insert(
                                        tree_id.clone(),
                                        PendingGithubTarget {
                                            repo: repo_for_btn.clone(),
                                            branch: "HEAD".to_owned(),
                                            install_slug: Some(slug.clone()),
                                            preview_id: None,
                                        },
                                    );
                                });
                                let _ = this.requests.send(Request::PluginFetchBytes {
                                    key: format!("{GH_TREE_PREFIX}{tree_id}"),
                                    url: format!(
                                        "https://api.github.com/repos/{repo_for_btn}/git/trees/HEAD?recursive=1"
                                    ),
                                });
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }

        if let Some(err) = store_err {
            out.push(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(color("--background-feedback-mod-warning"))
                    .text_size(px(13.))
                    .text_color(color("--text-default"))
                    .child(if is_ru() {
                        format!("Магазин: {err} (Встроенная коллекция ниже доступна.)")
                    } else {
                        format!("Store notice: {err} (Curated catalog is still ready below.)")
                    })
                    .into_any_element(),
            );
        }

        let mut grid = div().flex().flex_col().gap(px(10.));
        let shown_count = filtered.len();
        for entry in filtered {
            let slug = entry.id.clone();
            let dl_url = entry.download_url.clone();
            let repo = entry.repo.clone();
            let branch = entry.default_branch.clone().unwrap_or_else(|| "main".to_owned());
            let preview_url = entry.preview_url.clone();
            let entry_name = entry.name.clone();
            let entry_author = entry.author.clone();
            let expected_file = format!("{}.theme.css", slug.to_ascii_lowercase());
            let is_installed = local_files.contains(&expected_file);
            let is_installing = installing.contains(&slug);

            let thumb = preview_url
                .as_deref()
                .and_then(themes::thumbnail_image);
            if let Some(url) = preview_url.as_deref()
                && themes::request_thumbnail_if_needed(url)
            {
                let _ = self.requests.send(Request::PluginFetchBytes {
                    key: format!("{THUMB_FETCH_PREFIX}{url}"),
                    url: url.to_owned(),
                });
            }

            let btn_label = if is_installing {
                tr("Installing...", "Установка...")
            } else if is_installed {
                tr("Reinstall", "Переустановить")
            } else {
                tr("Install & Enable", "Установить и включить")
            };
            let btn_kind = if is_installed {
                ButtonKind::Secondary
            } else {
                ButtonKind::Primary
            };

            let mut meta_line = if is_ru() {
                format!("от {}", entry.author)
            } else {
                format!("by {}", entry.author)
            };
            if !entry.version.is_empty() {
                meta_line.push_str(&format!(" · v{}", entry.version));
            }
            if entry.downloads > 0 {
                meta_line.push_str(&if is_ru() {
                    format!(" · {} скач.", entry.downloads)
                } else {
                    format!(" · {} downloads", entry.downloads)
                });
            }
            if entry.stars > 0 {
                meta_line.push_str(&if is_ru() {
                    format!(" · {} звёзд", entry.stars)
                } else {
                    format!(" · {} stars", entry.stars)
                });
            }

            let mut tags_row = div().flex().flex_wrap().gap(px(4.));
            let badge = match entry.source {
                StoreSource::Curated => Some((tr("Verified", "Проверено"), true)),
                StoreSource::BetterDiscord => Some(("BD v3", false)),
                StoreSource::GitHub => Some(("GitHub", false)),
            };
            if let Some((b_label, b_accent)) = badge {
                tags_row = tags_row.child(tag_chip(b_label, b_accent));
            }
            for t in &entry.tags {
                tags_row = tags_row.child(tag_chip(t.clone(), false));
            }

            let slug_preview = slug.clone();
            let dl_preview = dl_url.clone();
            let repo_preview = repo.clone();
            let branch_preview = branch.clone();
            let preview_url_modal = preview_url.clone();

            let slug_install = slug.clone();
            let dl_install = dl_url.clone();
            let repo_install = repo.clone();
            let branch_install = branch.clone();

            let thumb_box = div()
                .w(px(124.))
                .h(px(74.))
                .flex_none()
                .rounded(px(6.))
                .overflow_hidden()
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(solid("--background-base-lowest"))
                .flex()
                .items_center()
                .justify_center()
                .map(|d| match thumb {
                    Some(pic) => d.child(img(pic).size_full().object_fit(gpui::ObjectFit::Cover)),
                    None if entry.curated => d.child(super::themes_preview::sample(&entry.id, false)),
                    None => d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(color("--text-muted"))
                            .child(tr("No preview", "Нет превью")),
                    ),
                });

            let card = div()
                .p(px(12.))
                .rounded(px(8.))
                .bg(solid("--background-surface-high"))
                .border_1()
                .border_color(color("--border-subtle"))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(thumb_box)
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
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight(600.))
                                        .text_color(color("--text-strong"))
                                        .child(entry.name.clone()),
                                )
                                .child(tags_row),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(color("--text-muted"))
                                .child(meta_line),
                        )
                        .when(!entry.description.is_empty(), |d| {
                            d.child(subtle(entry.description.clone()))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .items_end()
                        .child(
                            small_btn(
                                SharedString::from(format!("theme-store-preview-{}", entry.id)),
                                tr("Preview", "Предпросмотр"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                UI_STATE.with(|s| {
                                    s.borrow_mut().preview = Some(ThemePreviewModal {
                                        id: slug_preview.clone(),
                                        name: entry_name.clone(),
                                        author: entry_author.clone(),
                                        download_url: (!dl_preview.is_empty())
                                            .then(|| dl_preview.clone()),
                                        repo: repo_preview
                                            .as_ref()
                                            .map(|r| (r.clone(), branch_preview.clone())),
                                        preview_url: preview_url_modal.clone(),
                                        css: None,
                                        loading: true,
                                        error: None,
                                        is_local: false,
                                    });
                                });
                                if !dl_preview.is_empty() {
                                    let _ = this.requests.send(Request::PluginFetchBytes {
                                        key: format!("{PREVIEW_FETCH_PREFIX}{slug_preview}"),
                                        url: dl_preview.clone(),
                                    });
                                } else if let Some(r) = &repo_preview {
                                    let tree_id = format!("prev:{slug_preview}");
                                    UI_STATE.with(|s| {
                                        s.borrow_mut().pending_github.insert(
                                            tree_id.clone(),
                                            PendingGithubTarget {
                                                repo: r.clone(),
                                                branch: branch_preview.clone(),
                                                install_slug: None,
                                                preview_id: Some(slug_preview.clone()),
                                            },
                                        );
                                    });
                                    let _ = this.requests.send(Request::PluginFetchBytes {
                                        key: format!("{GH_TREE_PREFIX}{tree_id}"),
                                        url: format!(
                                            "https://api.github.com/repos/{r}/git/trees/{branch_preview}?recursive=1"
                                        ),
                                    });
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            small_btn(
                                SharedString::from(format!("theme-store-install-{}", entry.id)),
                                btn_label,
                                btn_kind,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let already = UI_STATE.with(|s| {
                                    !s.borrow_mut().installing_ids.insert(slug_install.clone())
                                });
                                if already {
                                    return;
                                }
                                if !dl_install.is_empty() {
                                    let _ = this.requests.send(Request::PluginFetchBytes {
                                        key: format!("{STORE_INSTALL_PREFIX}{slug_install}"),
                                        url: dl_install.clone(),
                                    });
                                } else if let Some(r) = &repo_install {
                                    let tree_id = format!("inst:{slug_install}");
                                    UI_STATE.with(|s| {
                                        s.borrow_mut().pending_github.insert(
                                            tree_id.clone(),
                                            PendingGithubTarget {
                                                repo: r.clone(),
                                                branch: branch_install.clone(),
                                                install_slug: Some(slug_install.clone()),
                                                preview_id: None,
                                            },
                                        );
                                    });
                                    let _ = this.requests.send(Request::PluginFetchBytes {
                                        key: format!("{GH_TREE_PREFIX}{tree_id}"),
                                        url: format!(
                                            "https://api.github.com/repos/{r}/git/trees/{branch_install}?recursive=1"
                                        ),
                                    });
                                }
                                cx.notify();
                            })),
                        ),
                );
            grid = grid.child(card);
        }
        out.push(grid.into_any_element());
        let (gh_page, gh_has_more, gh_loading) = themes::github_pagination();
        let can_fetch_gh_more = active_filter == StoreFilter::GitHub && gh_has_more;
        if total_filtered > shown_count || can_fetch_gh_more {
            let label = if gh_loading && total_filtered <= shown_count {
                tr("Loading more...", "Загрузка...").to_owned()
            } else if total_filtered > shown_count {
                if is_ru() {
                    format!("Загрузить ещё (показано {shown_count} из {total_filtered})")
                } else {
                    format!("Load more (showing {shown_count} of {total_filtered})")
                }
            } else if is_ru() {
                format!("Загрузить ещё с GitHub (показано {shown_count})")
            } else {
                format!("Load more from GitHub (showing {shown_count})")
            };
            let has_local_more = total_filtered > shown_count;
            let next_page = gh_page.saturating_add(1);
            out.push(
                div()
                    .flex()
                    .justify_center()
                    .pt(px(4.))
                    .child(
                        small_btn("themes-store-load-more", label, ButtonKind::Secondary).on_click(
                            cx.listener(move |this, _, _, cx| {
                                UI_STATE.with(|s| {
                                    s.borrow_mut().store_visible_limit =
                                        shown_count.saturating_add(STORE_PAGE_SIZE);
                                });
                                if !has_local_more
                                    && can_fetch_gh_more
                                    && themes::mark_github_loading(true)
                                {
                                    let _ = this.requests.send(Request::PluginFetchBytes {
                                        key: format!("{GITHUB_PAGE_FETCH_PREFIX}{next_page}"),
                                        url: themes::github_search_url_page(
                                            (!query_for_more.is_empty()).then_some(query_for_more.as_str()),
                                            next_page,
                                        ),
                                    });
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn themes_online_tab(
        &mut self,
        cfg: &themes::ThemesConfig,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let initial = cfg.online_urls.join("\n");
        let ed = UI_STATE.with(|s| {
            let mut st = s.borrow_mut();
            if let Some(ed) = &st.online_editor {
                return ed.clone();
            }
            let ed = cx.new(|cx| {
                let mut e = Editor::new(editor_style(), cx);
                e.set_single_line(false);
                e.set_enter_inserts_newline(true);
                e.set_spellcheck(false);
                e.set_placeholder(
                    tr(
                        "Paste HTTPS theme URLs (one per line), e.g.\nhttps://catppuccin.github.io/discord/dist/catppuccin-mocha.theme.css",
                        "Вставьте HTTPS-ссылки на темы (по одной на строку), например:\nhttps://catppuccin.github.io/discord/dist/catppuccin-mocha.theme.css",
                    )
                    .to_owned(),
                );
                e.set_text(&initial);
                e
            });
            st.online_editor = Some(ed.clone());
            ed
        });
        let ed_apply = ed.clone();
        let ed_clear = ed.clone();

        let actions = div()
            .flex()
            .gap(px(8.))
            .child(
                small_btn(
                    "themes-online-apply",
                    tr("Apply Online Themes", "Применить онлайн-темы"),
                    ButtonKind::Primary,
                )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let text = ed_apply.read(cx).text().to_owned();
                        themes::set_online_urls_text(&text);
                        this.show_success_toast(
                            tr("Saved online theme links", "Ссылки на онлайн-темы сохранены").to_owned(),
                            cx,
                        );
                        cx.notify();
                    })),
            )
            .child(
                small_btn(
                    "themes-online-refresh",
                    tr("Refresh Cache", "Обновить кэш"),
                    ButtonKind::Secondary,
                )
                    .on_click(cx.listener(|this, _, _, cx| {
                        themes::refresh_remote_cache();
                        this.show_success_toast(
                            tr("Re-downloading online themes...", "Повторная загрузка онлайн-тем...")
                                .to_owned(),
                            cx,
                        );
                        cx.notify();
                    })),
            )
            .child(
                small_btn(
                    "themes-online-clear",
                    tr("Clear All", "Очистить всё"),
                    ButtonKind::Secondary,
                ).on_click(
                    cx.listener(move |_, _, _, cx| {
                        ed_clear.update(cx, |e, _| e.set_text(""));
                        themes::set_online_urls_text("");
                        cx.notify();
                    }),
                ),
            );

        vec![
            subtle(tr(
                "Paste raw HTTPS links to Vencord or BetterDiscord .theme.css files (one per line). Links are fetched without Discord headers/cookies and cached locally.",
                "Вставьте прямые HTTPS-ссылки на файлы .theme.css (Vencord или BetterDiscord), по одной на строку. Ссылки загружаются без заголовков/cookie Discord и кэшируются локально.",
            ))
            .into_any_element(),
            div()
                .p(px(10.))
                .min_h(px(140.))
                .rounded(px(8.))
                .bg(solid("--input-background-default"))
                .border_1()
                .border_color(color("--border-subtle"))
                .font_family(MONO)
                .child(ed)
                .into_any_element(),
            actions.into_any_element(),
        ]
    }

    fn themes_quick_css_tab(
        &mut self,
        cfg: &themes::ThemesConfig,
        _diag: &dc_themes::ThemeDiagnostics,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let initial = cfg.quick_css.clone();
        let ed = UI_STATE.with(|s| {
            let mut st = s.borrow_mut();
            if let Some(ed) = &st.quick_css_editor {
                return ed.clone();
            }
            let ed = cx.new(|cx| {
                let mut e = Editor::new(editor_style(), cx);
                e.set_single_line(false);
                e.set_enter_inserts_newline(true);
                e.set_spellcheck(false);
                e.set_reports_all_edits(true);
                e.set_placeholder(
                    "/* Live QuickCSS (overrides active themes) */\n:root {\n  --background-base-low: #1e1e2e;\n  --background-base-lower: #181825;\n  --background-base-lowest: #11111b;\n  --brand-500: #cba6f7;\n  --text-default: #cdd6f4;\n}".to_owned(),
                );
                e.set_text(&initial);
                e
            });
            cx.subscribe(&ed, |_, entity, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::Edited) {
                    let css = entity.read(cx).text().to_owned();
                    themes::set_quick_css(css);
                    cx.notify();
                }
            })
            .detach();
            st.quick_css_editor = Some(ed.clone());
            ed
        });
        let ed_clear = ed.clone();

        let toggle = render::plugin_switch(
            "themes-quickcss-switch".into(),
            cfg.quick_css_enabled,
            |_, on| {
                themes::set_quick_css_enabled(on);
            },
            cx,
        )
        .into_any_element();

        let header_row = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(tr(
                        "Enable QuickCSS (live apply as you type)",
                        "Включить QuickCSS (применение на лету)",
                    )),
            )
            .child(toggle);

        let actions = div()
            .flex()
            .gap(px(8.))
            .child(
                small_btn(
                    "themes-quickcss-clear",
                    tr("Clear QuickCSS", "Очистить QuickCSS"),
                    ButtonKind::Secondary,
                )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        ed_clear.update(cx, |e, _| e.set_text(""));
                        themes::set_quick_css(String::new());
                        cx.notify();
                    })),
            );

        vec![
            header_row.into_any_element(),
            div()
                .p(px(10.))
                .min_h(px(220.))
                .rounded(px(8.))
                .bg(solid("--input-background-default"))
                .border_1()
                .border_color(color("--border-subtle"))
                .font_family(MONO)
                .child(ed)
                .into_any_element(),
            actions.into_any_element(),
        ]
    }

    fn themes_diagnostics_card(
        &self,
        base_theme: dc_tokens::Theme,
        diag: &dc_themes::ThemeDiagnostics,
    ) -> AnyElement {
        let ru = is_ru();
        let ui_font = themes::active_ui_font(base_theme)
            .unwrap_or_else(|| tr("Default (gg sans)", "По умолчанию (gg sans)").to_owned());
        let code_font = themes::active_code_font(base_theme)
            .unwrap_or_else(|| tr("Default (gg mono)", "По умолчанию (gg mono)").to_owned());
        let bg_label = match themes::active_background(base_theme) {
            Some(bg) if bg.image_url.is_some() => {
                if bg.blur_px > 0.5 {
                    if ru {
                        format!("Обои (размытие {:.0}px)", bg.blur_px)
                    } else {
                        format!("Wallpaper image (blur {:.0}px)", bg.blur_px)
                    }
                } else {
                    tr("Wallpaper image", "Обои").to_owned()
                }
            }
            Some(bg) if bg.gradient.is_some() => tr("CSS linear-gradient", "CSS-градиент").to_owned(),
            _ => tr("None", "Нет").to_owned(),
        };

        let summary = if ru {
            format!(
                "{} цветовых токенов · {} перем. · {} @import · {} @font-face",
                diag.resolved_tokens,
                diag.custom_vars_count,
                diag.import_urls.len(),
                diag.font_faces_count,
            )
        } else {
            format!(
                "{} color tokens applied · {} custom vars · {} @import(s) · {} @font-face(s)",
                diag.resolved_tokens,
                diag.custom_vars_count,
                diag.import_urls.len(),
                diag.font_faces_count,
            )
        };

        let mut card = div()
            .p(px(14.))
            .rounded(px(8.))
            .bg(solid("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(tr(
                        "Active Theme Engine Status",
                        "Состояние движка тем",
                    )),
            )
            .child(subtle(summary))
            .child(subtle(if ru {
                format!("Шрифт UI: {ui_font} · Код: {code_font} · Фон: {bg_label}")
            } else {
                format!("UI font: {ui_font} · Code font: {code_font} · Backdrop: {bg_label}")
            }));

        if diag.unsupported_rules > 0 {
            let sample_preview = if diag.unsupported_samples.is_empty() {
                String::new()
            } else {
                let prefix = tr("e.g.", "напр.");
                format!(
                    " ({prefix} {})",
                    diag.unsupported_samples
                        .iter()
                        .take(8)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            card = card.child(subtle(if ru {
                format!(
                    "{} структурных CSS-правил Chromium DOM пропущено (не применимы в нативном GPUI){sample_preview}",
                    diag.unsupported_rules
                )
            } else {
                format!(
                    "{} Chromium-DOM structural CSS rules skipped (not applicable to native GPUI){sample_preview}",
                    diag.unsupported_rules
                )
            }));
        }

        card.into_any_element()
    }
}

fn decode_b64_field(body: &Value) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let b64 = body["b64"].as_str()?;
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}
