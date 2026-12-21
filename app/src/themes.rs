//! BetterDiscord / Vencord `.theme.css`, Online Theme Links, QuickCSS, Theme Store,
//! custom fonts (`@font-face` / Google Fonts), and wallpaper/gradient backdrop runtime.
//!
//! When no local theme, online theme URL, or QuickCSS is active, `color_override()` short-circuits
//! on a single relaxed `AtomicBool` load (zero per-frame overhead, zero extra RAM).

use dc_themes::{
    FontFaceSpec, GradientSpec, PanelLabel, PanelLabelSlot, ResolvedTheme, ThemeBackground,
    ThemeDiagnostics, ThemeLayout, ThemeMeta, ThemeRadii, ThemeSurfaces, compile_stylesheets,
    extract_imports, parse_meta,
};
use dc_tokens::Theme;
use gpui::{RenderImage, Rgba, rgba};
use image::ImageDecoder as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

const STORAGE_KEY: &str = "custom_themes";
const MAX_IMPORT_DEPTH: usize = 4;
const MAX_IMPORTS_TOTAL: usize = 32;
const MAX_CSS_BYTES: usize = 2 * 1024 * 1024;
const MAX_FONT_BYTES: usize = 8 * 1024 * 1024;
const MAX_BG_BYTES: usize = 12 * 1024 * 1024;
const FONT_FAMILY_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

pub const BETTERDISCORD_STORE_URL: &str = "https://api.betterdiscord.app/v3/store/themes";
pub const GITHUB_STORE_URL: &str =
    "https://api.github.com/search/repositories?q=topic:betterdiscord-theme&sort=stars&order=desc&per_page=30";

static ACTIVE: AtomicBool = AtomicBool::new(false);
static HAS_BACKDROP: AtomicBool = AtomicBool::new(false);
static LIGHTWEIGHT: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackdropFit {
    #[default]
    Cover,
    Stretch,
    Contain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackdropTransform {
    #[serde(default)]
    pub fit: BackdropFit,
    #[serde(default)]
    pub rotation_deg: u16,
    #[serde(default = "default_zoom")]
    pub zoom_percent: u16,
    #[serde(default)]
    pub offset_x: i8,
    #[serde(default)]
    pub offset_y: i8,
}

fn default_zoom() -> u16 {
    100
}

impl Default for BackdropTransform {
    fn default() -> Self {
        Self {
            fit: BackdropFit::Cover,
            rotation_deg: 0,
            zoom_percent: 100,
            offset_x: 0,
            offset_y: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundMaterial {
    Acrylic,
    Mica,
    #[default]
    #[serde(other)]
    Opaque,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemesConfig {
    #[serde(default)]
    pub background_material: BackgroundMaterial,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub enabled_files: Vec<String>,
    #[serde(default)]
    pub online_urls: Vec<String>,
    #[serde(default)]
    pub quick_css_enabled: bool,
    #[serde(default)]
    pub quick_css: String,
    #[serde(default)]
    pub custom_backdrop_path: Option<String>,
    #[serde(default)]
    pub backdrop_darken_percent: Option<u8>,
    #[serde(default)]
    pub backdrop_transform: BackdropTransform,
    #[serde(default)]
    pub lightweight_mode: bool,
}

fn default_true() -> bool {
    true
}

impl ThemesConfig {
    pub fn has_any_active(&self) -> bool {
        self.enabled
            && (!self.enabled_files.is_empty()
                || !self.online_urls.is_empty()
                || (self.quick_css_enabled && !self.quick_css.trim().is_empty())
                || self
                    .custom_backdrop_path
                    .as_ref()
                    .is_some_and(|p| !p.trim().is_empty()))
    }
}

/// One `.theme.css` or `.css` file discovered inside `%LOCALAPPDATA%\shadowcord\themes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTheme {
    pub filename: String,
    pub path: PathBuf,
    pub meta: ThemeMeta,
    pub enabled: bool,
    modified_ns: u128,
    file_size: u64,
}

/// Kind of external resource the UI should fetch asynchronously via `Request::PluginFetchBytes`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FetchKind {
    Css,
    Font,
    Background,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PendingFetch {
    pub kind: FetchKind,
    pub url: String,
}

impl PendingFetch {
    pub fn request_key(&self) -> String {
        let prefix = match self.kind {
            FetchKind::Css => "theme:css:",
            FetchKind::Font => "theme:font:",
            FetchKind::Background => "theme:bg:",
        };
        format!("{prefix}{}", self.url)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreSource {
    Curated,
    BetterDiscord,
    GitHub,
}

/// One installable theme in Settings -> Themes -> Store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreEntry {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub download_url: String,
    pub preview_url: Option<String>,
    pub repo: Option<String>,
    pub default_branch: Option<String>,
    pub tags: Vec<String>,
    pub curated: bool,
    pub source: StoreSource,
    pub downloads: u64,
    pub stars: u64,
}

impl StoreEntry {
    /// Returns `true` when `preview_url` points to a real theme preview rather than a GitHub OG card.
    pub fn has_real_preview(&self) -> bool {
        self.preview_url
            .as_deref()
            .is_some_and(|url| !url.starts_with("https://opengraph.githubassets.com/"))
    }
}

/// Reuse the square until the stylesheet, base theme or image cache changes.
#[derive(Clone)]
pub(crate) enum HomeBackground {
    Solid(u32),
    Image(Arc<RenderImage>),
}

#[derive(Default)]
struct PanelFills {
    home: Option<HomeBackground>,
    messages: HashMap<&'static str, MessageGradient>,
}

impl PanelFills {
    fn compile(resolved: &ResolvedTheme) -> Self {
        if resolved.layout.is_none() {
            return Self::default();
        }
        let var = |name: &str| resolved.vars.get(name).map_or("", |v| v.trim());
        let gradient = |name: &str| {
            let value = var(name);
            dc_themes::color::strip_func(value, "linear-gradient")?;
            dc_themes::parse_linear_gradient(value)
        };
        let home = match resolved.home_fill.as_ref() {
            Some(dc_themes::parser::HomeFill::Solid(color)) => Some(HomeBackground::Solid(*color)),
            Some(dc_themes::parser::HomeFill::Gradient(spec)) => {
                build_gradient_render_image::<80>(spec).map(HomeBackground::Image)
            }
            Some(dc_themes::parser::HomeFill::Image { url, contain }) if home_image_url(url) => {
                cached_bg_path(url)
                    .filter(|path| {
                        path.metadata()
                            .is_ok_and(|m| m.len() <= MAX_BG_BYTES as u64)
                    })
                    .and_then(|path| std::fs::read(path).ok())
                    .and_then(|bytes| home_image(&bytes, *contain))
                    .map(HomeBackground::Image)
            }
            _ => None,
        };
        let messages = [
            "--message-highlight-background-default",
            "--message-highlight-background-hover",
            "--message-mentioned-background-default",
            "--message-mentioned-background-hover",
        ]
        .into_iter()
        .filter_map(|name| {
            // The native background shader takes two stops and divides by their distance.
            let spec = gradient(name)?;
            let stops: [(u32, f32); 2] = spec.stops.try_into().ok()?;
            (stops[1].1 > stops[0].1).then_some((
                name,
                MessageGradient {
                    angle_deg: spec.angle_deg,
                    stops,
                },
            ))
        })
        .collect();
        Self { home, messages }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MessageGradient {
    angle_deg: f32,
    stops: [(u32, f32); 2],
}

impl MessageGradient {
    pub(crate) fn background(self, tint: fn(Rgba) -> Rgba) -> gpui::Background {
        let (a, from) = self.stops[0];
        let (b, to) = self.stops[1];
        // The shader interpolates straight RGB. A fade to CSS transparent
        // should retain the opaque stop's hue all the way to zero alpha.
        let stop = |color: u32, other: u32, pos| {
            let packed = if color & 0xff == 0 {
                other & !0xff
            } else {
                color
            };
            gpui::linear_color_stop(tint(rgba(packed)), pos)
        };
        gpui::linear_gradient(
            self.angle_deg.rem_euclid(360.),
            stop(a, b, from),
            stop(b, a, to),
        )
    }
}

struct CompiledCache {
    generation: u64,
    base_theme: Theme,
    resolved: Arc<ResolvedTheme>,
    fills: PanelFills,
    server_list: Option<dc_themes::layout::HorizontalServerList>,
    pending_fetches: Vec<PendingFetch>,
}

struct BackdropCache {
    key: String,
    file_stamp: Option<(u64, u64)>,
    checked_at: Instant,
    is_preview: bool,
    image: Arc<RenderImage>,
}

struct ThemeRuntime {
    config: ThemesConfig,
    loaded_from_storage: bool,
    local_themes: Vec<LocalTheme>,
    local_fingerprint: u64,
    compiled: Option<CompiledCache>,
    preview_override: Option<String>,
    in_flight: HashSet<String>,
    failed_urls: HashMap<String, String>,
    font_wait_started: HashMap<String, Instant>,
    registered_font_paths: HashSet<PathBuf>,
    font_sync_gen: u64,
    backdrop_cache: Vec<BackdropCache>,
    thumb_cache: HashMap<String, Arc<RenderImage>>,
    thumb_order: VecDeque<String>,
    thumb_in_flight: HashSet<String>,
    thumb_failed: HashSet<String>,
    store_remote: Vec<StoreEntry>,
    store_loading: bool,
    store_error: Option<String>,
    github_remote: Vec<StoreEntry>,
    github_loading: bool,
    github_error: Option<String>,
    github_page: u32,
    github_has_more: bool,
}

impl Default for ThemeRuntime {
    fn default() -> Self {
        Self {
            config: ThemesConfig {
                enabled: true,
                ..Default::default()
            },
            loaded_from_storage: false,
            local_themes: Vec::new(),
            local_fingerprint: 0,
            compiled: None,
            preview_override: None,
            in_flight: HashSet::new(),
            failed_urls: HashMap::new(),
            font_wait_started: HashMap::new(),
            registered_font_paths: HashSet::new(),
            font_sync_gen: u64::MAX,
            backdrop_cache: Vec::new(),
            thumb_cache: HashMap::new(),
            thumb_order: VecDeque::new(),
            thumb_in_flight: HashSet::new(),
            thumb_failed: HashSet::new(),
            store_remote: Vec::new(),
            store_loading: false,
            store_error: None,
            github_remote: Vec::new(),
            github_loading: false,
            github_error: None,
            github_page: 1,
            github_has_more: false,
        }
    }
}

fn runtime() -> &'static Mutex<ThemeRuntime> {
    static RT: OnceLock<Mutex<ThemeRuntime>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(ThemeRuntime::default()))
}

fn lock_rt() -> std::sync::MutexGuard<'static, ThemeRuntime> {
    runtime()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Directory storing user `.theme.css` files: `%LOCALAPPDATA%\shadowcord\themes`.
pub fn themes_dir() -> Option<PathBuf> {
    let dir = crate::storage::data_dir()?.join("themes");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

fn cache_subdir(sub: &str) -> Option<PathBuf> {
    let dir = themes_dir()?.join(".cache").join(sub);
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

fn url_hash(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn cached_css_path(url: &str) -> Option<PathBuf> {
    Some(cache_subdir("css")?.join(format!("{}.css", url_hash(url))))
}

fn cached_font_path(url: &str) -> Option<PathBuf> {
    Some(cache_subdir("fonts")?.join(format!("{}.ttf", url_hash(url))))
}

fn cached_bg_path(url: &str) -> Option<PathBuf> {
    Some(cache_subdir("bg")?.join(format!("{}.img", url_hash(url))))
}

fn cached_thumb_path(url: &str) -> Option<PathBuf> {
    Some(cache_subdir("thumbs")?.join(format!("{}.img", url_hash(url))))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes)?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Ensures persisted config + local themes directory are loaded once at startup.
pub fn init() {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
}

fn ensure_loaded_locked(rt: &mut ThemeRuntime) {
    if rt.loaded_from_storage {
        return;
    }
    rt.loaded_from_storage = true;
    if let Some(val) = crate::storage::get(STORAGE_KEY)
        && let Ok(cfg) = serde_json::from_value::<ThemesConfig>(val)
    {
        rt.config = cfg;
    }
    if !rt.config.has_any_active()
        && let Some(legacy_val) = crate::storage::get("css_theme")
        && let Ok(legacy) = serde_json::from_value::<LegacyCssTheme>(legacy_val)
        && migrate_legacy_css_theme_into(&legacy, &mut rt.config, themes_dir().as_deref())
    {
        persist_locked(rt);
        crate::storage::set("css_theme", serde_json::Value::Null);
    }
    rescan_local_locked(rt);
    sync_flags_locked(rt);
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyCssTheme {
    enabled: bool,
    source: String,
    raw_css: String,
    quick_css: String,
}

fn migrate_legacy_css_theme_into(
    legacy: &LegacyCssTheme,
    cfg: &mut ThemesConfig,
    themes_dir: Option<&Path>,
) -> bool {
    let quick = legacy.quick_css.trim();
    let has_theme = legacy.enabled && (!legacy.source.trim().is_empty() || !legacy.raw_css.trim().is_empty());
    if !has_theme && quick.is_empty() {
        return false;
    }
    if has_theme {
        let source = legacy.source.trim();
        if is_safe_https_url(source) {
            if !cfg.online_urls.iter().any(|u| u == source) {
                cfg.online_urls.push(source.to_owned());
            }
        } else if !legacy.raw_css.trim().is_empty()
            && let Some(dir) = themes_dir
        {
            let _ = std::fs::create_dir_all(dir);
            let raw_name = Path::new(source)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| s.ends_with(".css"))
                .unwrap_or("migrated.theme.css");
            let sanitized: String = raw_name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let filename = if sanitized.is_empty() || sanitized.starts_with('.') {
                "migrated.theme.css".to_owned()
            } else {
                sanitized
            };
            if write_atomic(&dir.join(&filename), legacy.raw_css.as_bytes()).is_ok()
                && !cfg.enabled_files.iter().any(|f| f == &filename)
            {
                cfg.enabled_files.push(filename);
            }
        }
    }
    if !quick.is_empty() {
        cfg.quick_css = legacy.quick_css.clone();
        cfg.quick_css_enabled = true;
    }
    cfg.enabled = true;
    true
}

fn persist_locked(rt: &ThemeRuntime) {
    if let Ok(val) = serde_json::to_value(&rt.config) {
        crate::storage::set(STORAGE_KEY, val);
    }
}

fn bump_generation_locked(rt: &mut ThemeRuntime) {
    rt.compiled = None;
    rt.font_sync_gen = u64::MAX;
    rt.backdrop_cache.clear();
    GENERATION.fetch_add(1, Ordering::Relaxed);
    sync_flags_locked(rt);
}

fn sync_flags_locked(rt: &ThemeRuntime) {
    let active = rt.preview_override.is_some() || rt.config.has_any_active();
    ACTIVE.store(active, Ordering::Relaxed);
    LIGHTWEIGHT.store(rt.config.lightweight_mode, Ordering::Relaxed);
    if !active {
        HAS_BACKDROP.store(false, Ordering::Relaxed);
    }
}

/// Whether lightweight theme mode is enabled (disables panel backdrop blur,
/// evicts wallpaper cache on minimize, and limits custom fonts to base weights).
pub fn lightweight_mode() -> bool {
    LIGHTWEIGHT.load(Ordering::Relaxed)
}

pub fn set_lightweight_mode(enabled: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.lightweight_mode != enabled {
        rt.config.lightweight_mode = enabled;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn release_backdrop_cache() {
    let mut rt = lock_rt();
    rt.backdrop_cache.clear();
}

pub fn release_store_thumbs() {
    let mut rt = lock_rt();
    rt.thumb_cache.clear();
    rt.thumb_order.clear();
}

/// Drops remote Theme Store / GitHub theme lists when Settings > Themes is closed (they re-fetch on next visit).
pub fn release_store_catalog() {
    let mut rt = lock_rt();
    if !rt.store_loading && !rt.store_remote.is_empty() {
        rt.store_remote.clear();
        rt.store_remote.shrink_to_fit();
    }
    if !rt.github_loading && !rt.github_remote.is_empty() {
        rt.github_remote.clear();
        rt.github_remote.shrink_to_fit();
        rt.github_page = 0;
        rt.github_has_more = true;
    }
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn has_backdrop() -> bool {
    ACTIVE.load(Ordering::Relaxed) && HAS_BACKDROP.load(Ordering::Relaxed)
}

pub fn config_snapshot() -> ThemesConfig {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.config.clone()
}

pub fn local_themes_snapshot() -> Vec<LocalTheme> {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.local_themes.clone()
}

#[cfg(target_os = "windows")]
pub(crate) fn background_material() -> BackgroundMaterial {
    if !is_active() {
        return BackgroundMaterial::Opaque;
    }
    lock_rt().config.background_material
}

#[cfg(target_os = "windows")]
pub(crate) fn set_background_material(material: BackgroundMaterial) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.background_material != material {
        rt.config.background_material = material;
        persist_locked(&rt);
    }
}

pub fn set_master_enabled(enabled: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.enabled != enabled {
        rt.config.enabled = enabled;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn toggle_local_theme(filename: &str, enable: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if enable {
        if !rt.config.enabled_files.iter().any(|f| f == filename) {
            rt.config.enabled_files.push(filename.to_owned());
        }
        rt.config.enabled = true;
    } else {
        rt.config.enabled_files.retain(|f| f != filename);
    }
    {
        let ThemeRuntime {
            config,
            local_themes,
            ..
        } = &mut *rt;
        for item in local_themes.iter_mut() {
            item.enabled = config.enabled_files.iter().any(|f| f == &item.filename);
        }
    }
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
}

pub fn set_online_urls_text(raw: &str) {
    let urls: Vec<String> = raw
        .lines()
        .map(str::trim)
        .filter(|line| is_safe_https_url(line))
        .map(str::to_owned)
        .collect();
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.online_urls != urls {
        rt.config.online_urls = urls;
        if !rt.config.online_urls.is_empty() {
            rt.config.enabled = true;
        }
        rt.failed_urls.clear();
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn set_quick_css_enabled(enabled: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.quick_css_enabled != enabled {
        rt.config.quick_css_enabled = enabled;
        if enabled {
            rt.config.enabled = true;
        }
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn set_quick_css(css: String) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.quick_css != css {
        rt.config.quick_css = css;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

/// Copies a local image into the theme cache and sets it as the active custom wallpaper.
pub fn set_custom_backdrop_from_file(source: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(source)?;
    if bytes.is_empty() || bytes.len() > MAX_BG_BYTES {
        anyhow::bail!("Image must be non-empty and under 12 MiB.");
    }
    decode_image_with_exif(&bytes)
        .ok_or_else(|| anyhow::anyhow!("Unsupported image format"))?;
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
        .unwrap_or_else(|| "img".to_owned());
    let cache_dir = cache_subdir("bg").ok_or_else(|| anyhow::anyhow!("Cache dir unavailable"))?;
    let dest = cache_dir.join(format!("custom_backdrop.{ext}"));
    write_atomic(&dest, &bytes)?;

    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.config.custom_backdrop_path = Some(dest.to_string_lossy().into_owned());
    rt.config.backdrop_transform = BackdropTransform::default();
    rt.config.enabled = true;
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
    Ok(source
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper")
        .to_owned())
}

pub fn set_backdrop_transform(mut transform: BackdropTransform) {
    transform.rotation_deg = ((transform.rotation_deg / 90) % 4) * 90;
    transform.zoom_percent = transform.zoom_percent.clamp(100, 250);
    transform.offset_x = transform.offset_x.clamp(-50, 50);
    transform.offset_y = transform.offset_y.clamp(-50, 50);

    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.backdrop_transform != transform {
        rt.config.backdrop_transform = transform;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn reset_backdrop_transform() {
    set_backdrop_transform(BackdropTransform::default());
}

pub fn clear_custom_backdrop() {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.custom_backdrop_path.is_some() {
        rt.config.custom_backdrop_path = None;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn set_backdrop_darken_percent(percent: Option<u8>) {
    let clamped = percent.map(|p| p.min(95));
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.backdrop_darken_percent != clamped {
        rt.config.backdrop_darken_percent = clamped;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn set_live_preview_css(css: Option<String>) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.preview_override = css;
    bump_generation_locked(&mut rt);
}

pub fn is_live_preview_active() -> bool {
    lock_rt().preview_override.is_some()
}

pub fn local_theme_css(filename: &str) -> Option<String> {
    let path = themes_dir()?.join(filename);
    std::fs::read_to_string(path).ok()
}

/// Compiles a standalone CSS snippet (including any already-cached `@import`s) for the mini-window preview.
pub fn compile_preview(css: &str, base_theme: Theme) -> ResolvedTheme {
    let rt = lock_rt();
    let mut sources = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = Vec::new();
    collect_with_imports(
        css.to_owned(),
        None,
        0,
        &mut visited,
        &mut sources,
        &mut pending,
        &rt.failed_urls,
    );
    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    let mut resolved = compile_stylesheets(&refs, base_theme);
    apply_backdrop_overrides(&rt.config, base_theme, false, &mut resolved);
    resolved
}

/// Clears cached remote stylesheets & triggers fresh re-downloads on the next tick.
pub fn refresh_remote_cache() {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if let Some(dir) = cache_subdir("css")
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    rt.failed_urls.clear();
    rt.in_flight.clear();
    rt.font_wait_started.clear();
    bump_generation_locked(&mut rt);
}

fn validate_css(css: &str) -> anyhow::Result<()> {
    let source = css.trim_start_matches('\u{feff}').trim();
    anyhow::ensure!(
        !source.starts_with('<')
            && !source.contains('\0')
            && (source.contains("@import") || (source.contains('{') && source.contains('}'))),
        "No CSS rules or imports found."
    );
    Ok(())
}

/// Installs CSS text as `<slug>.theme.css` into the local themes folder and enables it.
pub fn install_local_theme(slug: &str, css: &str) -> anyhow::Result<String> {
    validate_css(css)?;
    let dir = themes_dir().ok_or_else(|| anyhow::anyhow!("LOCALAPPDATA is not set"))?;
    let clean: String = slug
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let stem = clean.trim_matches('-');
    let stem = if stem.is_empty() { "theme" } else { stem };
    let filename = format!("{stem}.theme.css");
    let path = dir.join(&filename);
    write_atomic(&path, css.as_bytes())?;

    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if !rt.config.enabled_files.iter().any(|f| f == &filename) {
        rt.config.enabled_files.push(filename.clone());
    }
    rt.config.enabled = true;
    rescan_local_locked(&mut rt);
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
    Ok(filename)
}

pub fn delete_local_theme(filename: &str) -> anyhow::Result<()> {
    let dir = themes_dir().ok_or_else(|| anyhow::anyhow!("LOCALAPPDATA is not set"))?;
    let safe_name = Path::new(filename)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow::anyhow!("invalid theme filename"))?;
    let path = dir.join(safe_name);
    if path.is_file() {
        std::fs::remove_file(&path)?;
    }
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.config.enabled_files.retain(|f| f != safe_name);
    rescan_local_locked(&mut rt);
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
    Ok(())
}

/// Scans `themes/` for `.theme.css` / `.css` files. Returns `true` if any file was added, removed, or modified.
pub fn check_hot_reload() -> bool {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    let prev = rt.local_fingerprint;
    rescan_local_locked(&mut rt);
    if rt.local_fingerprint != prev {
        bump_generation_locked(&mut rt);
        true
    } else {
        false
    }
}

/// A manual reload also picks up a file with preserved size and timestamp.
pub fn reload_all_local() {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.local_themes.clear();
    rescan_local_locked(&mut rt);
    bump_generation_locked(&mut rt);
}

fn rescan_local_locked(rt: &mut ThemeRuntime) {
    let Some(dir) = themes_dir() else {
        return;
    };
    let mut list = Vec::new();
    let mut fp: u64 = 0xcbf2_9ce4_8422_2325;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if !lower.ends_with(".css") || lower.ends_with(".part") {
                continue;
            }
            let metadata = entry.metadata().ok();
            let modified_ns = metadata
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let file_size = metadata.map_or(0, |m| m.len());
            let enabled = rt.config.enabled_files.iter().any(|f| f == name);
            // Polling the open settings page should not reread unchanged stylesheets every pass.
            if modified_ns != 0
                && let Some(item) = rt.local_themes.iter().find(|item| {
                    item.filename == name
                        && item.modified_ns == modified_ns
                        && item.file_size == file_size
                })
            {
                list.push(LocalTheme {
                    enabled,
                    ..item.clone()
                });
                continue;
            }
            let fallback = name
                .strip_suffix(".theme.css")
                .or_else(|| name.strip_suffix(".css"))
                .unwrap_or(name);
            let meta = std::fs::read_to_string(&path)
                .map(|css| parse_meta(&css, fallback))
                .unwrap_or_else(|_| ThemeMeta {
                    name: fallback.to_owned(),
                    ..Default::default()
                });
            list.push(LocalTheme {
                filename: name.to_owned(),
                path,
                meta,
                enabled,
                modified_ns,
                file_size,
            });
        }
    }
    list.sort_by_key(|a| a.meta.name.to_lowercase());
    for item in &list {
        for b in item.filename.as_bytes() {
            fp ^= u64::from(*b);
            fp = fp.wrapping_mul(0x0100_0000_01b3);
        }
        fp ^= item.modified_ns as u64 ^ item.file_size.rotate_left(17);
        fp = fp.wrapping_mul(0x0100_0000_01b3);
    }
    rt.local_themes = list;
    rt.local_fingerprint = fp;
}

pub fn is_safe_https_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("https://") && trimmed.len() <= 2048 && !trimmed.contains(char::is_whitespace)
}

fn resolve_import_url(raw: &str, parent_url: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if is_safe_https_url(trimmed) {
        return Some(trimmed.to_owned());
    }
    if let Some(base) = parent_url
        && let Ok(base_url) = url::Url::parse(base)
        && let Ok(joined) = base_url.join(trimmed)
        && joined.scheme() == "https"
    {
        return Some(joined.into());
    }
    None
}

fn collect_with_imports(
    css: String,
    source_url: Option<&str>,
    depth: usize,
    visited: &mut HashSet<String>,
    out_sources: &mut Vec<String>,
    pending: &mut Vec<PendingFetch>,
    failed: &HashMap<String, String>,
) {
    if depth < MAX_IMPORT_DEPTH && visited.len() < MAX_IMPORTS_TOTAL {
        for raw_imp in extract_imports(&css) {
            if visited.len() >= MAX_IMPORTS_TOTAL {
                break;
            }
            let Some(abs_url) = resolve_import_url(&raw_imp, source_url) else {
                continue;
            };
            if !visited.insert(abs_url.clone()) {
                continue;
            }
            if let Some(path) = cached_css_path(&abs_url)
                && let Ok(imported_css) = std::fs::read_to_string(&path)
            {
                collect_with_imports(
                    imported_css,
                    Some(&abs_url),
                    depth + 1,
                    visited,
                    out_sources,
                    pending,
                    failed,
                );
            } else if !failed.contains_key(&abs_url) {
                pending.push(PendingFetch {
                    kind: FetchKind::Css,
                    url: abs_url,
                });
            }
        }
    }
    out_sources.push(css);
}

fn ensure_compiled_locked(rt: &mut ThemeRuntime, base_theme: Theme) -> Arc<ResolvedTheme> {
    ensure_loaded_locked(rt);
    let current_gen = GENERATION.load(Ordering::Relaxed);
    if let Some(cache) = &rt.compiled
        && cache.generation == current_gen
        && cache.base_theme == base_theme
    {
        return cache.resolved.clone();
    }

    let mut sources: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut pending: Vec<PendingFetch> = Vec::new();

    let is_live_preview = rt.preview_override.is_some();
    if let Some(preview_css) = &rt.preview_override {
        collect_with_imports(
            preview_css.clone(),
            None,
            0,
            &mut visited,
            &mut sources,
            &mut pending,
            &rt.failed_urls,
        );
    } else if rt.config.enabled {
        // 1. Enabled local `.theme.css` files in user order
        if let Some(dir) = themes_dir() {
            for filename in &rt.config.enabled_files {
                let path = dir.join(filename);
                if let Ok(css) = std::fs::read_to_string(&path) {
                    collect_with_imports(
                        css,
                        None,
                        0,
                        &mut visited,
                        &mut sources,
                        &mut pending,
                        &rt.failed_urls,
                    );
                }
            }
        }

        // 2. Online Theme Links (Vencord-style remote URLs)
        for url in &rt.config.online_urls {
            if !is_safe_https_url(url) || !visited.insert(url.clone()) {
                continue;
            }
            if let Some(path) = cached_css_path(url)
                && let Ok(css) = std::fs::read_to_string(&path)
            {
                collect_with_imports(
                    css,
                    Some(url),
                    0,
                    &mut visited,
                    &mut sources,
                    &mut pending,
                    &rt.failed_urls,
                );
            } else if !rt.failed_urls.contains_key(url) {
                pending.push(PendingFetch {
                    kind: FetchKind::Css,
                    url: url.clone(),
                });
            }
        }

        // 3. QuickCSS (always last so it overrides any enabled theme!)
        if rt.config.quick_css_enabled && !rt.config.quick_css.trim().is_empty() {
            collect_with_imports(
                rt.config.quick_css.clone(),
                None,
                0,
                &mut visited,
                &mut sources,
                &mut pending,
                &rt.failed_urls,
            );
        }
    }

    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    let mut resolved = compile_stylesheets(&refs, base_theme);
    apply_backdrop_overrides(&rt.config, base_theme, !is_live_preview, &mut resolved);
    let fills = PanelFills::compile(&resolved);
    let server_list = dc_themes::layout::HorizontalServerList::resolve(
        &resolved.vars,
        resolved
            .diagnostics
            .import_urls
            .iter()
            .chain(rt.config.online_urls.iter().filter(|_| rt.config.enabled))
            .map(String::as_str),
    );
    // Drop raw CSS variable strings once fills and layout tokens are extracted; UI styling only reads `tokens` & `layout`.
    resolved.vars.clear();
    resolved.vars.shrink_to_fit();
    let resolved = Arc::new(resolved);

    // Queue missing `@font-face` files (Phase 4) and wallpaper images (Phase 5)
    let lightweight = rt.config.lightweight_mode;
    for face in &resolved.font_faces {
        if lightweight && (face.italic || !matches!(face.weight, 400 | 600 | 700)) {
            continue;
        }
        if is_safe_https_url(&face.url)
            && !rt.failed_urls.contains_key(&face.url)
            && cached_font_path(&face.url).is_some_and(|p| !p.is_file())
        {
            pending.push(PendingFetch {
                kind: FetchKind::Font,
                url: face.url.clone(),
            });
        }
    }
    let tile_url = match &resolved.home_fill {
        Some(dc_themes::parser::HomeFill::Image { url, .. }) if home_image_url(url) => Some(url),
        _ => None,
    };
    for img_url in resolved.background.image_url.iter().chain(tile_url) {
        if is_safe_https_url(img_url)
            && !rt.failed_urls.contains_key(img_url)
            && cached_bg_path(img_url).is_some_and(|p| !p.is_file())
        {
            pending.push(PendingFetch {
                kind: FetchKind::Background,
                url: img_url.clone(),
            });
        }
    }

    HAS_BACKDROP.store(resolved.background.is_active(), Ordering::Relaxed);

    rt.compiled = Some(CompiledCache {
        generation: current_gen,
        base_theme,
        resolved: resolved.clone(),
        fills,
        server_list,
        pending_fetches: pending,
    });
    resolved
}

/// Fast-path color override consulted by `ui::color(name)` on every styled element.
pub fn color_override(name: &str, base_theme: Theme) -> Option<Rgba> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    if let Some(&packed) = resolved.tokens.get(name) {
        return Some(rgba(packed));
    }
    // Phase 5: when a theme specifies a wallpaper/gradient backdrop without explicitly making
    // base surfaces translucent, gently open the main window/chat/sidebar surfaces so the wallpaper shows through!
    if resolved.background.is_active() {
        let base_packed = base_theme.get(name)?;
        let alpha_factor = match name {
            "--background-base-lowest" | "--app-frame-background" => Some(0.48_f32),
            "--background-base-lower" | "--channel-background-default" => Some(0.54_f32),
            "--background-base-low" | "--chat-background-default" | "--chat-background" => {
                Some(0.48_f32)
            }
            _ => None,
        }?;
        let mut c = rgba(base_packed);
        c.a = (c.a * alpha_factor).clamp(0.15, 0.92);
        return Some(c);
    }
    None
}

/// The colour the active CSS theme declares for `name` itself: neither a legacy variable mapped onto it nor the
/// opened surface of a wallpaper theme, so it reads as the official stylesheet's `var(name)` would.
pub fn declared_color(name: &str, base_theme: Theme) -> Option<Rgba> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    if !resolved.vars.contains_key(name) {
        return None;
    }
    resolved.tokens.get(name).map(|&packed| rgba(packed))
}

/// Active UI font override from CSS themes (`--font-primary`, `--font`, `body { font-family }`).
pub fn active_ui_font(base_theme: Theme) -> Option<String> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.ui_font.clone()
}

/// Active base UI font weight override from CSS themes (`body { font-weight }`).
pub fn active_ui_font_weight(base_theme: Theme) -> Option<u16> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.ui_font_weight
}

/// Active code/monospace font override from CSS themes (`--font-code`, `--code-font`).
pub fn active_code_font(base_theme: Theme) -> Option<String> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.code_font.clone()
}

/// Whether the active theme defines at least one usable `@font-face` rule for `family`
/// (safe `https://` URL that has not failed to fetch or decode).
pub fn has_font_faces_for(base_theme: Theme, family: &str) -> bool {
    if !ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    has_usable_font_face(&resolved.font_faces, family, &rt.failed_urls)
}

fn has_usable_font_face(
    faces: &[FontFaceSpec],
    family: &str,
    failed_urls: &HashMap<String, String>,
) -> bool {
    faces.iter().any(|f| {
        f.family.eq_ignore_ascii_case(family)
            && is_safe_https_url(&f.url)
            && !failed_urls.contains_key(&f.url)
    })
}

/// Active corner radius overrides (`--radius-*`, universal `border-radius`, avatar/rail masks).
pub fn active_radii(base_theme: Theme) -> ThemeRadii {
    if !ACTIVE.load(Ordering::Relaxed) {
        return ThemeRadii::default();
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).radii
}

/// Active component-level surface and text colour overrides (settings sidebar/search/nav, DM list items).
pub fn active_surfaces(base_theme: Theme) -> ThemeSurfaces {
    if !ACTIVE.load(Ordering::Relaxed) {
        return ThemeSurfaces::default();
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).surfaces
}

/// Active border label for a main-window panel slot (`::before`/`::after { content }`), if any.
pub fn active_panel_label(base_theme: Theme, slot: PanelLabelSlot) -> Option<PanelLabel> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.panel_labels.get(slot).cloned()
}

/// Whether the active theme defines any panel border labels.
pub fn has_panel_labels(base_theme: Theme) -> bool {
    if !ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let mut rt = lock_rt();
    !ensure_compiled_locked(&mut rt, base_theme)
        .panel_labels
        .is_empty()
}

/// Active wallpaper/gradient backdrop specification for `theme_backdrop`.
pub fn active_background(base_theme: Theme) -> Option<ThemeBackground> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved
        .background
        .is_active()
        .then(|| resolved.background.clone())
}

/// Floating-panel geometry of the active CSS themes (`dc_themes::layout`), when they space the panels apart.
pub fn active_layout(base_theme: Theme) -> Option<ThemeLayout> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).layout
}

pub(crate) fn horizontal_server_list(
    base_theme: Theme,
) -> Option<dc_themes::layout::HorizontalServerList> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme);
    rt.compiled.as_ref()?.server_list
}

fn panel_fill<T>(base_theme: Theme, get: impl FnOnce(&PanelFills) -> Option<T>) -> Option<T> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme);
    get(&rt.compiled.as_ref()?.fills)
}

pub(crate) fn home_background(base_theme: Theme) -> Option<HomeBackground> {
    panel_fill(base_theme, |fills| fills.home.clone())
}

pub(crate) fn message_gradient(base_theme: Theme, token: &str) -> Option<MessageGradient> {
    panel_fill(base_theme, |fills| fills.messages.get(token).copied())
}

/// Diagnostics for Settings -> Themes.
pub fn diagnostics(base_theme: Theme) -> ThemeDiagnostics {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if !rt.config.has_any_active() {
        return ThemeDiagnostics::default();
    }
    ensure_compiled_locked(&mut rt, base_theme)
        .diagnostics
        .clone()
}

/// Returns newly-needed remote fetches (deduped against `in_flight`) and marks them in-flight.
pub fn take_pending_fetches(base_theme: Theme) -> Vec<PendingFetch> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let mut rt = lock_rt();
    let _ = ensure_compiled_locked(&mut rt, base_theme);
    let pending = rt
        .compiled
        .as_ref()
        .map(|c| c.pending_fetches.clone())
        .unwrap_or_default();
    let mut to_send = Vec::new();
    for item in pending {
        if rt.failed_urls.contains_key(&item.url) {
            continue;
        }
        let key = item.request_key();
        if rt.in_flight.insert(key) {
            to_send.push(item);
        }
    }
    to_send
}

#[derive(Debug, PartialEq, Eq)]
enum FamilyFontReady {
    Wait {
        started: Instant,
        remaining: Duration,
    },
    Ready {
        faces: Vec<FontFaceSpec>,
        still_pending: bool,
    },
}

/// Decides whether a font family's cached faces can be registered now or should wait briefly so
/// Basic Latin upright faces register ahead of non-Latin and italic subsets.
fn select_ready_family_faces(
    family_faces: &[FontFaceSpec],
    is_failed: impl Fn(&str) -> bool,
    is_cached: impl Fn(&str) -> bool,
    wait_started: Option<Instant>,
    now: Instant,
) -> FamilyFontReady {
    let has_pending = family_faces.iter().any(|face| {
        is_safe_https_url(&face.url) && !is_failed(&face.url) && !is_cached(&face.url)
    });
    if has_pending {
        let started = wait_started.unwrap_or(now);
        let elapsed = now.saturating_duration_since(started);
        if elapsed < FONT_FAMILY_WAIT_TIMEOUT {
            return FamilyFontReady::Wait {
                started,
                remaining: FONT_FAMILY_WAIT_TIMEOUT.saturating_sub(elapsed),
            };
        }
    }
    let mut ready: Vec<FontFaceSpec> = family_faces
        .iter()
        .filter(|face| is_safe_https_url(&face.url) && is_cached(&face.url))
        .cloned()
        .collect();
    // Register Basic Latin ahead of non-Latin subsets, upright ahead of italic, closest to 400 first.
    ready.sort_by_key(|f| {
        (
            !f.covers_basic_latin,
            f.italic,
            f.weight.abs_diff(400),
            f.weight,
        )
    });
    FamilyFontReady::Ready {
        faces: ready,
        still_pending: has_pending,
    }
}

/// Returns any cached `@font-face` files that haven't been registered into GPUI's `text_system` yet,
/// plus the shortest remaining wait duration if any family is still waiting within the bounded window.
/// Waits up to `FONT_FAMILY_WAIT_TIMEOUT` for remaining faces so Basic Latin upright faces register
/// before non-Latin and italic subsets, then registers whatever has arrived in that order.
pub fn take_unregistered_font_bytes(base_theme: Theme) -> (Vec<Vec<u8>>, Option<Duration>) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return (Vec::new(), None);
    }
    let current_gen = GENERATION.load(Ordering::Relaxed);
    let mut rt = lock_rt();
    if rt.font_sync_gen == current_gen {
        return (Vec::new(), None);
    }
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    let lightweight = rt.config.lightweight_mode;
    let faces: Vec<FontFaceSpec> = resolved
        .font_faces
        .iter()
        .filter(|face| !lightweight || (!face.italic && matches!(face.weight, 400 | 600 | 700)))
        .cloned()
        .collect();
    let mut by_family: HashMap<String, Vec<FontFaceSpec>> = HashMap::new();
    for face in faces {
        by_family
            .entry(face.family.to_ascii_lowercase())
            .or_default()
            .push(face);
    }
    rt.font_wait_started
        .retain(|family, _| by_family.contains_key(family));

    let now = Instant::now();
    let mut out = Vec::new();
    let mut next_wait: Option<Duration> = None;
    for (family_key, family_faces) in by_family {
        let wait_started = rt.font_wait_started.get(&family_key).copied();
        let decision = select_ready_family_faces(
            &family_faces,
            |url| rt.failed_urls.contains_key(url),
            |url| cached_font_path(url).is_some_and(|p| p.is_file()),
            wait_started,
            now,
        );
        let ready_faces = match decision {
            FamilyFontReady::Wait { started, remaining } => {
                rt.font_wait_started.entry(family_key).or_insert(started);
                next_wait = Some(next_wait.map_or(remaining, |cur| cur.min(remaining)));
                continue;
            }
            FamilyFontReady::Ready {
                faces,
                still_pending,
            } => {
                if !still_pending {
                    rt.font_wait_started.remove(&family_key);
                }
                faces
            }
        };
        for face in ready_faces {
            let Some(path) = cached_font_path(&face.url) else {
                continue;
            };
            if !path.is_file() || rt.registered_font_paths.contains(&path) {
                continue;
            }
            if let Ok(raw) = std::fs::read(&path) {
                if let Some(bytes) = decode_font_bytes(&raw) {
                    if bytes.as_slice() != raw.as_slice() {
                        let _ = write_atomic(&path, &bytes);
                    }
                    rt.registered_font_paths.insert(path);
                    out.push(bytes);
                } else {
                    rt.failed_urls
                        .insert(face.url.clone(), "Cached font decode failed".to_owned());
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    if !out.is_empty() {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    } else if next_wait.is_none() {
        rt.font_sync_gen = current_gen;
    }
    (out, next_wait)
}

/// Decodes WOFF2 (`wOF2`) and WOFF1 (`wOFF`) font containers to raw SFNT (TTF/OTF) bytes and
/// validates the SFNT/TTC header so unsupported containers or error pages never reach the text system.
pub(crate) fn decode_font_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let decoded = if data.starts_with(b"wOF2") {
        wuff::decompress_woff2(data).ok()?
    } else if data.starts_with(b"wOFF") {
        if !woff1_decoded_size_ok(data) {
            return None;
        }
        wuff::decompress_woff1(data).ok()?
    } else {
        data.to_vec()
    };
    is_sfnt_font(&decoded).then_some(decoded)
}

/// The most a WOFF1 file may decode to (kept bounded to avoid large in-memory DirectWrite allocations).
const MAX_DECODED_FONT_BYTES: u64 = 12 * 1024 * 1024;

/// Whether the table directory of a WOFF1 file promises no more than [`MAX_DECODED_FONT_BYTES`], so a small file
/// cannot ask for gigabytes.
fn woff1_decoded_size_ok(data: &[u8]) -> bool {
    let Some(count) = data.get(12..14) else {
        return false;
    };
    let tables = usize::from(u16::from_be_bytes([count[0], count[1]]));
    let Some(directory) = data.get(44..44 + tables * 20) else {
        return false;
    };
    let mut total = 12 + 16 * tables as u64;
    for entry in directory.as_chunks::<20>().0 {
        let compressed = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]);
        let original = u32::from_be_bytes([entry[12], entry[13], entry[14], entry[15]]);
        total += (u64::from(compressed.max(original)) + 3) & !3;
        if total > MAX_DECODED_FONT_BYTES {
            return false;
        }
    }
    true
}

fn is_sfnt_font(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    matches!(
        &bytes[..4],
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true" | b"typ1" | b"ttcf"
    )
}

/// Handles a completed `Request::PluginFetchBytes` response for `theme:css:`, `theme:font:`, or `theme:bg:`.
/// Returns `Ok(true)` if the key belonged to themes and updated state, `Ok(false)` if not a theme key.
pub fn handle_fetched_bytes(key: &str, bytes: Option<&[u8]>, err: Option<&str>) -> bool {
    let (kind, url) = if let Some(u) = key.strip_prefix("theme:css:") {
        (FetchKind::Css, u)
    } else if let Some(u) = key.strip_prefix("theme:font:") {
        (FetchKind::Font, u)
    } else if let Some(u) = key.strip_prefix("theme:bg:") {
        (FetchKind::Background, u)
    } else {
        return false;
    };

    let mut rt = lock_rt();
    rt.in_flight.remove(key);
    if kind == FetchKind::Font {
        rt.font_sync_gen = u64::MAX;
    }

    let Some(data) = bytes.filter(|b| !b.is_empty()) else {
        rt.failed_urls.insert(
            url.to_owned(),
            err.unwrap_or("Failed to fetch theme asset").to_owned(),
        );
        return true;
    };

    match kind {
        FetchKind::Css => {
            if data.len() <= MAX_CSS_BYTES
                && let Ok(text) = std::str::from_utf8(data)
                && let Some(path) = cached_css_path(url)
                && write_atomic(&path, text.as_bytes()).is_ok()
            {
                rt.failed_urls.remove(url);
                bump_generation_locked(&mut rt);
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), "CSS file invalid or too large".to_owned());
            }
        }
        FetchKind::Font => {
            if data.len() <= MAX_FONT_BYTES
                && let Some(path) = cached_font_path(url)
            {
                if let Some(font_bytes) = decode_font_bytes(data)
                    && write_atomic(&path, &font_bytes).is_ok()
                {
                    rt.failed_urls.remove(url);
                    bump_generation_locked(&mut rt);
                } else {
                    rt.failed_urls
                        .insert(url.to_owned(), "Font decode failed".to_owned());
                }
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), "Font file too large".to_owned());
            }
        }
        FetchKind::Background => {
            if data.len() <= MAX_BG_BYTES
                && let Some(path) = cached_bg_path(url)
                && write_atomic(&path, data).is_ok()
            {
                rt.failed_urls.remove(url);
                rt.backdrop_cache.clear();
                bump_generation_locked(&mut rt);
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), "Background image too large".to_owned());
            }
        }
    }
    true
}

/// Builds or returns the cached `RenderImage` for the active CSS wallpaper or `linear-gradient(...)`.
pub fn backdrop_image(
    base_theme: Theme,
    target_w: f32,
    target_h: f32,
) -> Option<(Arc<RenderImage>, ThemeBackground, BackdropFit)> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    let bg = resolved.background.clone();
    if !bg.is_active() {
        return None;
    }

    let transform = rt.config.backdrop_transform;
    let aspect = if target_w > 1.0 && target_h > 1.0 {
        (target_w / target_h).clamp(0.3, 4.0)
    } else {
        16.0 / 9.0
    };
    let aspect_key = if transform.fit == BackdropFit::Cover {
        (aspect * 20.0).round() as i32
    } else {
        0
    };
    let blur_key = (bg.blur_px * 10.0).round() as i32;
    let base_transform_key = format!(
        "f{:?}:r{}:z{}:x{}:y{}",
        transform.fit,
        transform.rotation_deg,
        transform.zoom_percent,
        transform.offset_x,
        transform.offset_y,
    );
    let file_path = bg
        .image_url
        .as_deref()
        .and_then(|url| url.strip_prefix("file://"))
        .map(str::to_owned);
    let is_preview = target_w > 1.0 && target_w <= 640.0 && target_h > 1.0 && target_h <= 360.0;
    let base_key = if let Some(ref fp) = file_path {
        format!("file:{fp}:b{blur_key}:{base_transform_key}")
    } else if let Some(ref url) = bg.image_url {
        format!("img:{url}:b{blur_key}:{base_transform_key}")
    } else {
        let grad = bg.gradient.as_ref()?;
        format!("grad:{:.1}:{:?}", grad.angle_deg, grad.stops)
    };
    let cache_key = if bg.image_url.is_some() {
        format!("{base_key}:a{aspect_key}")
    } else {
        base_key.clone()
    };

    let read_file_stamp = |fp: &str| -> (u64, u64) {
        let meta = std::fs::metadata(fp).ok();
        let stamp = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let len = meta.map(|m| m.len()).unwrap_or(0);
        (len, stamp)
    };

    // For Settings previews, reuse an already-decoded full backdrop for the same
    // image/blur/transform even if its aspect key differs slightly from the preview box.
    // This prevents frame-by-frame cache thrashing and GPU atlas leaks.
    let hit_pos = rt.backdrop_cache.iter().position(|c| c.key == cache_key).or_else(|| {
        if is_preview {
            rt.backdrop_cache
                .iter()
                .position(|c| !c.is_preview && c.key.starts_with(&base_key))
        } else {
            None
        }
    });
    if let Some(pos) = hit_pos {
        let now = Instant::now();
        let valid = if !is_preview && rt.backdrop_cache[pos].is_preview {
            false
        } else if let Some(ref fp) = file_path {
            let entry = &mut rt.backdrop_cache[pos];
            if now.saturating_duration_since(entry.checked_at) < Duration::from_secs(2) {
                true
            } else {
                let current_stamp = read_file_stamp(fp);
                entry.checked_at = now;
                entry.file_stamp == Some(current_stamp)
            }
        } else {
            true
        };
        if valid {
            let entry = rt.backdrop_cache.remove(pos);
            let image = entry.image.clone();
            rt.backdrop_cache.push(entry);
            return Some((image, bg, transform.fit));
        }
        rt.backdrop_cache.remove(pos);
    }

    let mut current_file_stamp = None;
    let rendered = if let Some(ref url) = bg.image_url {
        let bytes = if let Some(ref fp) = file_path {
            current_file_stamp = Some(read_file_stamp(fp));
            std::fs::read(fp).ok()?
        } else {
            let path = cached_bg_path(url)?;
            std::fs::read(&path).ok()?
        };
        let max_w = if is_preview {
            (target_w.ceil() as u32).clamp(64, 640)
        } else {
            1920
        };
        let max_h = if is_preview {
            (target_h.ceil() as u32).clamp(64, 360)
        } else {
            1080
        };
        build_wallpaper_render_image(&bytes, bg.blur_px, transform, aspect, max_w, max_h)?
    } else {
        let grad = bg.gradient.as_ref()?;
        build_gradient_render_image::<256>(grad)?
    };

    // Keep at most one entry per slot (full vs preview) so a tiny Settings preview
    // can never evict the main window's full backdrop texture on every frame.
    rt.backdrop_cache.retain(|entry| entry.is_preview != is_preview);
    rt.backdrop_cache.push(BackdropCache {
        key: cache_key,
        file_stamp: current_file_stamp,
        checked_at: Instant::now(),
        is_preview,
        image: rendered.clone(),
    });
    Some((rendered, bg, transform.fit))
}

/// Only explicit HTTPS raster backgrounds enter the existing public
/// theme image cache. A CSS mask or a local file is never a tile request.
fn home_image_url(raw: &str) -> bool {
    is_safe_https_url(raw)
        && url::Url::parse(raw).is_ok_and(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.domain().is_some_and(|name| {
                    let name = name.trim_end_matches('.');
                    name.contains('.')
                        && ![".localhost", ".local", ".internal", ".lan"]
                            .iter()
                            .any(|suffix| name.ends_with(suffix))
                })
        })
}

fn home_image(bytes: &[u8], contain: bool) -> Option<Arc<RenderImage>> {
    if bytes.len() > MAX_BG_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Gif
        )
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let source = reader.decode().ok()?;
    let (w, h) = (source.width(), source.height());
    let side = w.min(h);
    if side == 0 {
        return None;
    }
    // Crop before resizing for cover so even an extremely thin source
    // cannot expand to a wide intermediate image.
    let mut tile = image::RgbaImage::new(80, 80);
    let fit = if contain || w == h {
        source
    } else {
        source.crop_imm((w - side) / 2, (h - side) / 2, side, side)
    };
    let scaled = fit
        .resize(80, 80, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let left = i64::from((80 - scaled.width()) / 2);
    let top = i64::from((80 - scaled.height()) / 2);
    image::imageops::replace(&mut tile, &scaled, left, top);
    for pixel in tile.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(tile)])))
}

fn decode_image_with_exif(bytes: &[u8]) -> Option<image::DynamicImage> {
    let decoded = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_decoder().ok())
        .and_then(|mut decoder| {
            let orientation = decoder
                .orientation()
                .unwrap_or(image::metadata::Orientation::NoTransforms);
            let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
            img.apply_orientation(orientation);
            Some(img)
        });
    decoded.or_else(|| image::load_from_memory(bytes).ok())
}

fn crop_with_zoom_and_pan(
    img: image::DynamicImage,
    base_w: f32,
    base_h: f32,
    transform: BackdropTransform,
) -> image::DynamicImage {
    let w = img.width().max(1);
    let h = img.height().max(1);
    let zoom = (transform.zoom_percent.clamp(100, 250) as f32) / 100.0;
    let crop_w = (base_w / zoom).round().clamp(1.0, w as f32) as u32;
    let crop_h = (base_h / zoom).round().clamp(1.0, h as f32) as u32;
    if crop_w == w && crop_h == h {
        return img;
    }
    let max_x = w.saturating_sub(crop_w);
    let max_y = h.saturating_sub(crop_h);
    let fx = (f32::from(transform.offset_x.clamp(-50, 50)) + 50.0) / 100.0;
    let fy = (f32::from(transform.offset_y.clamp(-50, 50)) + 50.0) / 100.0;
    let x = (max_x as f32 * fx).round().clamp(0.0, max_x as f32) as u32;
    let y = (max_y as f32 * fy).round().clamp(0.0, max_y as f32) as u32;
    img.crop_imm(x, y, crop_w, crop_h)
}

fn apply_backdrop_transform(
    mut img: image::DynamicImage,
    transform: BackdropTransform,
    target_aspect: f32,
) -> image::DynamicImage {
    img = match (transform.rotation_deg / 90) % 4 {
        1 => img.rotate90(),
        2 => img.rotate180(),
        3 => img.rotate270(),
        _ => img,
    };
    let w = img.width().max(1) as f32;
    let h = img.height().max(1) as f32;
    match transform.fit {
        BackdropFit::Cover => {
            let safe_aspect = if target_aspect.is_finite() && target_aspect > 0.1 {
                target_aspect
            } else {
                w / h
            };
            let img_aspect = w / h;
            let (base_w, base_h) = if img_aspect > safe_aspect {
                (h * safe_aspect, h)
            } else {
                (w, w / safe_aspect)
            };
            crop_with_zoom_and_pan(img, base_w.min(w), base_h.min(h), transform)
        }
        BackdropFit::Stretch => {
            if transform.zoom_percent > 100 {
                crop_with_zoom_and_pan(img, w, h, transform)
            } else {
                img
            }
        }
        BackdropFit::Contain => img,
    }
}

fn build_wallpaper_render_image(
    bytes: &[u8],
    blur_px: f32,
    transform: BackdropTransform,
    target_aspect: f32,
    max_w: u32,
    max_h: u32,
) -> Option<Arc<RenderImage>> {
    let img = decode_image_with_exif(bytes)?;
    // Downscale oversized source images before transform to avoid allocating
    // full 4K/8K intermediate RGBA buffers during crop/zoom/rotation.
    let pre_max_w = max_w.saturating_mul(2).min(2560);
    let pre_max_h = max_h.saturating_mul(2).min(1440);
    let img = if img.width() > pre_max_w || img.height() > pre_max_h {
        img.resize(pre_max_w, pre_max_h, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let img = apply_backdrop_transform(img, transform, target_aspect);
    // Keep GPU/RAM footprint lean: cap wallpaper to caller bounds (at most 1920x1080).
    let img = if img.width() > max_w || img.height() > max_h {
        img.resize(max_w, max_h, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut rgba = img.to_rgba8();
    if blur_px > 0.5 {
        // Scale down slightly before Gaussian blur for crisp, instant real-time blur!
        let small_w = (rgba.width() / 2).max(16);
        let small_h = (rgba.height() / 2).max(16);
        let small = image::imageops::resize(
            &rgba,
            small_w,
            small_h,
            image::imageops::FilterType::Triangle,
        );
        rgba = image::imageops::blur(&small, (blur_px * 0.6).clamp(0.5, 20.0));
    }
    // GPUI `RenderImage` expects straight BGRA
    for px in rgba.as_mut().as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

fn build_gradient_render_image<const SIDE: u32>(grad: &GradientSpec) -> Option<Arc<RenderImage>> {
    if grad.stops.len() < 2 || SIDE < 2 {
        return None;
    }
    let rad = (grad.angle_deg.rem_euclid(360.) - 90.).to_radians();
    let (dy, dx) = rad.sin_cos();
    // The projection of a square on the gradient axis spans this length.
    let span = dx.abs() + dy.abs();
    let buf = image::RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let nx = x as f32 / (SIDE - 1) as f32 - 0.5;
        let ny = y as f32 / (SIDE - 1) as f32 - 0.5;
        let t = ((nx * dx + ny * dy) / span + 0.5).clamp(0., 1.);
        let [r, g, b, a] = sample_gradient(&grad.stops, t);
        image::Rgba([b, g, r, a])
    });
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn sample_gradient(stops: &[(u32, f32)], t: f32) -> [u8; 4] {
    let next = stops.partition_point(|&(_, pos)| pos <= t);
    if next == 0 || next == stops.len() {
        return unpack_bytes(stops[next.saturating_sub(1)].0);
    }
    let (c0, p0) = stops[next - 1];
    let (c1, p1) = stops[next];
    let f = (t - p0) / (p1 - p0);
    let a = unpack_bytes(c0);
    let b = unpack_bytes(c1);
    // Interpolate premultiplied channels, then return straight RGBA for packing.
    let alpha = a[3] as f32 * (1. - f) + b[3] as f32 * f;
    if alpha == 0. {
        return [0; 4];
    }
    let weight = b[3] as f32 * f / alpha;
    [
        lerp_u8(a[0], b[0], weight),
        lerp_u8(a[1], b[1], weight),
        lerp_u8(a[2], b[2], weight),
        alpha.round() as u8,
    ]
}

fn unpack_bytes(packed: u32) -> [u8; 4] {
    [
        ((packed >> 24) & 0xff) as u8,
        ((packed >> 16) & 0xff) as u8,
        ((packed >> 8) & 0xff) as u8,
        (packed & 0xff) as u8,
    ]
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
}

// ---- Theme Store (Curated Vencord/GitHub Catalog + BetterDiscord v3 Store + GitHub Search + Thumbnails) ----

fn apply_backdrop_overrides(
    cfg: &ThemesConfig,
    base_theme: Theme,
    allow_custom_photo: bool,
    resolved: &mut ResolvedTheme,
) {
    if allow_custom_photo
        && cfg.enabled
        && let Some(path) = &cfg.custom_backdrop_path
        && !path.trim().is_empty()
        && Path::new(path).is_file()
    {
        resolved.background.image_url = Some(format!("file://{path}"));
        resolved.background.gradient = None;
    }
    if resolved.background.is_active() {
        if let Some(pct) = cfg.backdrop_darken_percent {
            resolved.background.shading = if pct == 0 {
                None
            } else {
                let a = ((pct.min(95) as f32 / 100.0) * 255.0).round() as u32;
                Some(a)
            };
        } else if resolved.background.shading.is_none() && resolved.background.opacity >= 0.99 {
            resolved.background.shading = Some(if base_theme == Theme::Light {
                0xffff_ff40
            } else {
                0x0000_008c
            });
        }
    }
}

pub fn github_search_url(query: &str) -> String {
    github_search_url_page(Some(query), 1)
}

pub fn github_search_url_page(query: Option<&str>, page: u32) -> String {
    let page = page.max(1);
    let trimmed = query.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return if page == 1 {
            GITHUB_STORE_URL.to_owned()
        } else {
            format!("{GITHUB_STORE_URL}&page={page}")
        };
    }
    let mut encoded = String::with_capacity(trimmed.len());
    for byte in trimmed.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.') {
            encoded.push(*byte as char);
        } else if *byte == b' ' {
            encoded.push('+');
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    format!(
        "https://api.github.com/search/repositories?q={encoded}+topic:betterdiscord-theme&sort=stars&order=desc&per_page=30&page={page}"
    )
}

pub fn parse_github_repo_url(input: &str) -> Option<(String, String)> {
    let parsed = url::Url::parse(input.trim()).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("github.com") {
        return None;
    }
    let mut segs = parsed.path_segments()?.filter(|s| !s.is_empty());
    let owner = segs.next()?.trim();
    let repo = segs.next()?.trim().trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    if segs.next().is_some_and(|s| s == "raw" || s == "blob")
        || parsed.path().to_ascii_lowercase().ends_with(".css")
    {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

pub fn thumbnail_image(url: &str) -> Option<Arc<RenderImage>> {
    if !is_safe_https_url(url) {
        return None;
    }
    {
        let rt = lock_rt();
        if let Some(img) = rt.thumb_cache.get(url) {
            return Some(img.clone());
        }
    }
    let path = cached_thumb_path(url)?;
    let bytes = std::fs::read(&path).ok()?;
    let rendered = build_thumbnail_render_image(&bytes)?;
    let mut rt = lock_rt();
    if !rt.thumb_cache.contains_key(url) {
        while rt.thumb_cache.len() >= 96 {
            let Some(oldest) = rt.thumb_order.pop_front() else {
                rt.thumb_cache.clear();
                break;
            };
            rt.thumb_cache.remove(&oldest);
        }
        rt.thumb_order.push_back(url.to_owned());
    }
    rt.thumb_cache.insert(url.to_owned(), rendered.clone());
    Some(rendered)
}

pub fn request_thumbnail_if_needed(url: &str) -> bool {
    if !is_safe_https_url(url) {
        return false;
    }
    let mut rt = lock_rt();
    if rt.thumb_cache.contains_key(url)
        || rt.thumb_failed.contains(url)
        || rt.thumb_in_flight.contains(url)
        || rt.thumb_in_flight.len() >= 8
    {
        return false;
    }
    if cached_thumb_path(url).is_some_and(|p| p.is_file()) {
        return false;
    }
    rt.thumb_in_flight.insert(url.to_owned());
    true
}

pub fn handle_thumbnail_fetched(url: &str, bytes: Option<&[u8]>) {
    let Some(data) = bytes else {
        let mut rt = lock_rt();
        rt.thumb_in_flight.remove(url);
        rt.thumb_failed.insert(url.to_owned());
        return;
    };
    if data.len() > 4 * 1024 * 1024 {
        let mut rt = lock_rt();
        rt.thumb_in_flight.remove(url);
        rt.thumb_failed.insert(url.to_owned());
        return;
    }
    if let Some(rendered) = build_thumbnail_render_image(data) {
        if let Some(path) = cached_thumb_path(url) {
            let _ = write_atomic(&path, data);
        }
        let mut rt = lock_rt();
        rt.thumb_in_flight.remove(url);
        rt.thumb_failed.remove(url);
        if !rt.thumb_cache.contains_key(url) {
            while rt.thumb_cache.len() >= 96 {
                let Some(oldest) = rt.thumb_order.pop_front() else {
                    rt.thumb_cache.clear();
                    break;
                };
                rt.thumb_cache.remove(&oldest);
            }
            rt.thumb_order.push_back(url.to_owned());
        }
        rt.thumb_cache.insert(url.to_owned(), rendered);
    } else {
        let mut rt = lock_rt();
        rt.thumb_in_flight.remove(url);
        rt.thumb_failed.insert(url.to_owned());
    }
}

fn build_thumbnail_render_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let img = decode_image_with_exif(bytes)?;
    let img = if img.width() > 320 || img.height() > 180 {
        img.resize(320, 180, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut rgba = img.to_rgba8();
    for px in rgba.as_mut().as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

pub fn curated_store_entries() -> Vec<StoreEntry> {
    type CuratedRow = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static [&'static str],
    );
    let entries: &[CuratedRow] = &[
        (
            "catppuccin-mocha",
            "Catppuccin Mocha",
            "Catppuccin",
            "Soothing pastel dark theme for Discord (Mocha flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-mocha.theme.css",
            "https://opengraph.githubassets.com/1/catppuccin/discord",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "catppuccin-macchiato",
            "Catppuccin Macchiato",
            "Catppuccin",
            "Warm mid-dark pastel palette for Discord (Macchiato flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-macchiato.theme.css",
            "https://opengraph.githubassets.com/1/catppuccin/discord",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "catppuccin-frappe",
            "Catppuccin Frappe",
            "Catppuccin",
            "Muted, soft dark pastel palette for Discord (Frappe flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-frappe.theme.css",
            "https://opengraph.githubassets.com/1/catppuccin/discord",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "catppuccin-latte",
            "Catppuccin Latte",
            "Catppuccin",
            "Crisp pastel light theme for Discord (Latte flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-latte.theme.css",
            "https://opengraph.githubassets.com/1/catppuccin/discord",
            &["Light", "Pastel", "Vencord"],
        ),
        (
            "midnight",
            "Midnight",
            "refact0r",
            "Modern customizable dark Discord theme with rounded accents.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/midnight.theme.css",
            "https://opengraph.githubassets.com/1/refact0r/midnight-discord",
            &["Dark", "Modern", "Vencord"],
        ),
        (
            "midnight-catppuccin-mocha",
            "Midnight (Catppuccin Mocha)",
            "refact0r",
            "Midnight theme flavored with the Catppuccin Mocha palette.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-catppuccin-mocha.theme.css",
            "https://opengraph.githubassets.com/1/refact0r/midnight-discord",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "midnight-tokyo-night",
            "Midnight (Tokyo Night)",
            "refact0r",
            "Midnight theme flavored with deep Tokyo Night blues and purples.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-tokyo-night.theme.css",
            "https://opengraph.githubassets.com/1/refact0r/midnight-discord",
            &["Dark", "Blue", "Vencord"],
        ),
        (
            "midnight-rose-pine",
            "Midnight (Rose Pine)",
            "refact0r",
            "All natural pine, faux fur and a bit of soho vibes.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-rose-pine.theme.css",
            "https://opengraph.githubassets.com/1/refact0r/midnight-discord",
            &["Dark", "Minimal", "Vencord"],
        ),
        (
            "midnight-nord",
            "Midnight (Nord)",
            "refact0r",
            "Arctic, north-bluish clean dark color palette.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-nord.theme.css",
            "https://opengraph.githubassets.com/1/refact0r/midnight-discord",
            &["Dark", "Blue", "Vencord"],
        ),
        (
            "midnight-background",
            "Midnight (Wallpaper)",
            "refact0r",
            "Midnight theme with translucent panels over a custom background image.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-background.theme.css",
            "https://opengraph.githubassets.com/1/refact0r/midnight-discord",
            &["Dark", "Wallpaper", "Vencord"],
        ),
        (
            "system24",
            "System24",
            "refact0r",
            "TUI-inspired monospace dark theme with crisp contrast.",
            "https://raw.githubusercontent.com/refact0r/system24/main/theme/system24.theme.css",
            "https://opengraph.githubassets.com/1/refact0r/system24",
            &["Dark", "Minimal", "Vencord"],
        ),
        (
            "clearvision-v7",
            "ClearVision v7",
            "ClearVision Team",
            "Classic customizable translucent theme with wallpaper backdrop.",
            "https://raw.githubusercontent.com/ClearVision/ClearVision-v7/master/ClearVision-v7-BetterDiscord.theme.css",
            "https://opengraph.githubassets.com/1/ClearVision/ClearVision-v7",
            &["Wallpaper", "Glass", "BetterDiscord"],
        ),
        (
            "comfy",
            "Comfy",
            "Comfy-Themes",
            "Stay comfy while talking to your friends with soft rounded panels.",
            "https://raw.githubusercontent.com/Comfy-Themes/Discord/master/BetterDiscord/comfy.theme.css",
            "https://opengraph.githubassets.com/1/Comfy-Themes/Discord",
            &["Dark", "Cozy", "GitHub"],
        ),
        (
            "amoled-cord",
            "AMOLED-Cord",
            "LuckFire",
            "True black OLED-friendly Discord theme.",
            "https://raw.githubusercontent.com/LuckFire/amoled-cord/main/amoled-cord.theme.css",
            "https://opengraph.githubassets.com/1/LuckFire/amoled-cord",
            &["AMOLED", "Dark", "GitHub"],
        ),
        (
            "material-discord",
            "Material Discord",
            "CapnKitten",
            "Clean Google Material You inspired Discord theme.",
            "https://raw.githubusercontent.com/CapnKitten/Material-Discord/master/Material-Discord.theme.css",
            "https://opengraph.githubassets.com/1/CapnKitten/Material-Discord",
            &["Material", "Modern", "GitHub"],
        ),
        (
            "translucence",
            "Translucence",
            "CapnKitten",
            "Translucent glassmorphism Discord theme with wallpaper support.",
            "https://raw.githubusercontent.com/CapnKitten/BetterDiscord/master/Themes/Translucence/Translucence.theme.css",
            "https://opengraph.githubassets.com/1/CapnKitten/BetterDiscord",
            &["Wallpaper", "Glass", "GitHub"],
        ),
    ];
    entries
        .iter()
        .map(|&(id, name, author, desc, url, preview, tags)| StoreEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            author: author.to_owned(),
            version: String::new(),
            description: desc.to_owned(),
            download_url: url.to_owned(),
            preview_url: Some(preview.to_owned()),
            repo: None,
            default_branch: None,
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            curated: true,
            source: StoreSource::Curated,
            downloads: 0,
            stars: 0,
        })
        .collect()
}

pub fn store_snapshot() -> (Vec<StoreEntry>, bool, Option<String>) {
    let rt = lock_rt();
    let mut combined = curated_store_entries();
    let mut seen: HashSet<String> = combined
        .iter()
        .map(|e| e.name.to_ascii_lowercase())
        .collect();
    for remote in &rt.store_remote {
        if seen.insert(remote.name.to_ascii_lowercase()) {
            combined.push(remote.clone());
        }
    }
    for gh in &rt.github_remote {
        if seen.insert(gh.name.to_ascii_lowercase()) {
            combined.push(gh.clone());
        }
    }
    let loading = rt.store_loading || rt.github_loading;
    let err = rt.store_error.clone().or_else(|| rt.github_error.clone());
    (combined, loading, err)
}

pub fn mark_store_loading() -> bool {
    let mut rt = lock_rt();
    if rt.store_loading || !rt.store_remote.is_empty() {
        return false;
    }
    rt.store_loading = true;
    rt.store_error = None;
    true
}

pub fn mark_github_loading(force: bool) -> bool {
    let mut rt = lock_rt();
    if rt.github_loading || (!force && !rt.github_remote.is_empty()) {
        return false;
    }
    rt.github_loading = true;
    rt.github_error = None;
    true
}

pub fn parse_betterdiscord_store_json(bytes: &[u8]) -> anyhow::Result<Vec<StoreEntry>> {
    let list: Vec<serde_json::Value> = serde_json::from_slice(bytes)?;
    let mut out = Vec::new();
    for item in list {
        if item["type"].as_str().is_some_and(|kind| kind != "theme") {
            continue;
        }
        let Some(name) = item["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let id = item["id"]
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| item["id"].as_str().map(str::to_owned))
            .unwrap_or_else(|| name.to_ascii_lowercase().replace(' ', "-"));
        let author = item["author"]["display_name"]
            .as_str()
            .or_else(|| item["author"]["github_name"].as_str())
            .or_else(|| item["author"].as_str())
            .unwrap_or("Unknown")
            .to_owned();
        let version = item["version"].as_str().unwrap_or("").to_owned();
        let description = item["description"].as_str().unwrap_or("").to_owned();
        let download_url = item["latest_source_url"]
            .as_str()
            .filter(|u| is_safe_https_url(u))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("https://betterdiscord.app/Download?id={id}"));
        let preview_url = item["thumbnail_url"].as_str().and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.starts_with('/') {
                Some(format!("https://betterdiscord.app{trimmed}"))
            } else if is_safe_https_url(trimmed) {
                Some(trimmed.to_owned())
            } else {
                None
            }
        });
        let downloads = item["downloads"].as_u64().unwrap_or(0);
        let tags: Vec<String> = item["tags"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .take(4)
                    .collect()
            })
            .unwrap_or_else(|| vec!["BetterDiscord".to_owned()]);
        out.push(StoreEntry {
            id: format!("bd-{id}"),
            name: name.to_owned(),
            author,
            version,
            description,
            download_url,
            preview_url,
            repo: None,
            default_branch: None,
            tags,
            curated: false,
            source: StoreSource::BetterDiscord,
            downloads,
            stars: 0,
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.downloads));
    Ok(out)
}

pub fn parse_github_store_json(bytes: &[u8]) -> anyhow::Result<Vec<StoreEntry>> {
    let val: serde_json::Value = serde_json::from_slice(bytes)?;
    let items = val["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("GitHub response has no items array"))?;
    let mut out = Vec::new();
    for item in items {
        let Some(full_name) = item["full_name"].as_str().filter(|s| s.contains('/')) else {
            continue;
        };
        let name = item["name"].as_str().unwrap_or(full_name).trim();
        let author = item["owner"]["login"]
            .as_str()
            .unwrap_or("GitHub")
            .to_owned();
        let description = item["description"].as_str().unwrap_or("").to_owned();
        let default_branch = item["default_branch"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("main")
            .to_owned();
        let stars = item["stargazers_count"].as_u64().unwrap_or(0);
        let mut tags: Vec<String> = item["topics"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .filter(|t| t != "betterdiscord-theme" && t != "vencord-theme" && t != "discord")
                    .take(3)
                    .collect()
            })
            .unwrap_or_default();
        if tags.is_empty() {
            tags.push("GitHub".to_owned());
        }
        out.push(StoreEntry {
            id: format!("gh-{}", full_name.replace('/', "-").to_ascii_lowercase()),
            name: name.to_owned(),
            author,
            version: String::new(),
            description,
            download_url: String::new(),
            preview_url: Some(format!("https://opengraph.githubassets.com/1/{full_name}")),
            repo: Some(full_name.to_owned()),
            default_branch: Some(default_branch),
            tags,
            curated: false,
            source: StoreSource::GitHub,
            downloads: 0,
            stars,
        });
    }
    Ok(out)
}

pub fn pick_theme_css_from_github_tree(
    bytes: &[u8],
    repo: &str,
    branch: &str,
) -> anyhow::Result<String> {
    let val: serde_json::Value = serde_json::from_slice(bytes)?;
    let tree = val["tree"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("GitHub tree response has no tree array"))?;
    let repo_short = repo.rsplit('/').next().unwrap_or(repo).to_ascii_lowercase();
    let mut candidates: Vec<&str> = tree
        .iter()
        .filter(|e| e["type"].as_str() == Some("blob"))
        .filter_map(|e| e["path"].as_str())
        .filter(|p| p.to_ascii_lowercase().ends_with(".theme.css"))
        .collect();
    if candidates.is_empty() {
        anyhow::bail!("No .theme.css file found in {repo}");
    }
    candidates.sort_by_key(|p| {
        let lower = p.to_ascii_lowercase();
        let depth = p.matches('/').count();
        let penalty = usize::from(lower.contains("legacy") || lower.contains("old"));
        let matches_repo = usize::from(!lower.contains(&repo_short));
        (penalty, matches_repo, depth, p.len())
    });
    let chosen = candidates[0];
    Ok(format!(
        "https://raw.githubusercontent.com/{repo}/{branch}/{chosen}"
    ))
}

pub fn apply_store_catalog_response(bytes: Option<&[u8]>, err: Option<&str>) {
    let mut rt = lock_rt();
    rt.store_loading = false;
    let Some(data) = bytes else {
        rt.store_error = Some(
            err.unwrap_or("Could not load BetterDiscord Theme Store.")
                .to_owned(),
        );
        return;
    };
    match parse_betterdiscord_store_json(data) {
        Ok(entries) => {
            rt.store_remote = entries;
            rt.store_error = None;
        }
        Err(e) => {
            rt.store_error = Some(format!("Failed to parse Theme Store catalog: {e}"));
        }
    }
}

pub fn github_pagination() -> (u32, bool, bool) {
    let rt = lock_rt();
    (rt.github_page.max(1), rt.github_has_more, rt.github_loading)
}

pub fn apply_github_catalog_response(bytes: Option<&[u8]>, err: Option<&str>) {
    append_github_catalog_response(bytes, err, 1);
}

pub fn append_github_catalog_response(bytes: Option<&[u8]>, err: Option<&str>, page: u32) {
    let page = page.max(1);
    let mut rt = lock_rt();
    rt.github_loading = false;
    let Some(data) = bytes else {
        rt.github_error = Some(
            err.unwrap_or("Could not load GitHub themes.")
                .to_owned(),
        );
        return;
    };
    match parse_github_store_json(data) {
        Ok(entries) => {
            let has_more = entries.len() >= 30;
            if page == 1 {
                rt.github_remote = entries;
            } else {
                let mut seen: HashSet<String> =
                    rt.github_remote.iter().map(|e| e.id.clone()).collect();
                for entry in entries {
                    if seen.insert(entry.id.clone()) {
                        rt.github_remote.push(entry);
                    }
                }
            }
            rt.github_page = page;
            rt.github_has_more = has_more;
            rt.github_error = None;
        }
        Err(e) => {
            rt.github_error = Some(format!("Failed to parse GitHub catalog: {e}"));
        }
    }
}

/// Capture-only: installs or clears an in-memory QuickCSS stylesheet for the current capture run
/// without reading or writing user storage.
#[cfg(feature = "capture")]
pub(crate) fn script_quick_css(css: Option<String>) {
    let mut rt = lock_rt();
    rt.loaded_from_storage = true;
    rt.local_themes.clear();
    rt.failed_urls.clear();
    rt.in_flight.clear();
    rt.font_wait_started.clear();
    rt.config = match css {
        Some(css) => ThemesConfig {
            enabled: true,
            quick_css_enabled: true,
            quick_css: css,
            ..Default::default()
        },
        None => ThemesConfig::default(),
    };
    bump_generation_locked(&mut rt);
}

#[cfg(test)]
pub(crate) struct TestQuickCssGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_config: ThemesConfig,
    prev_loaded: bool,
    prev_local: Vec<LocalTheme>,
    prev_failed: HashMap<String, String>,
    prev_in_flight: HashSet<String>,
    prev_font_wait: HashMap<String, Instant>,
}

/// Serialises the process-wide theme state between tests: taken by [`TestQuickCssGuard::install`] for the guard's
/// lifetime, by the login-theme test that switches the client theme and suspends overrides, and by window tests that
/// measure text, which a stylesheet's `--font-primary` would change. Not re-entrant: a test holding it must not install
/// a stylesheet.
#[cfg(test)]
pub(crate) fn test_theme_lock() -> std::sync::MutexGuard<'static, ()> {
    static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    TEST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
impl TestQuickCssGuard {
    /// Installs an in-memory QuickCSS stylesheet for the guard's lifetime without reading or writing storage.
    pub(crate) fn install(css: &str) -> Self {
        let lock = test_theme_lock();
        let mut rt = lock_rt();
        let prev_config = rt.config.clone();
        let prev_loaded = rt.loaded_from_storage;
        let prev_local = std::mem::take(&mut rt.local_themes);
        let prev_failed = std::mem::take(&mut rt.failed_urls);
        let prev_in_flight = std::mem::take(&mut rt.in_flight);
        let prev_font_wait = std::mem::take(&mut rt.font_wait_started);
        rt.loaded_from_storage = true;
        rt.config = ThemesConfig {
            enabled: true,
            quick_css_enabled: true,
            quick_css: css.to_owned(),
            ..Default::default()
        };
        bump_generation_locked(&mut rt);
        Self {
            _lock: lock,
            prev_config,
            prev_loaded,
            prev_local,
            prev_failed,
            prev_in_flight,
            prev_font_wait,
        }
    }
}

#[cfg(test)]
impl Drop for TestQuickCssGuard {
    fn drop(&mut self) {
        let mut rt = lock_rt();
        rt.config = std::mem::take(&mut self.prev_config);
        rt.loaded_from_storage = self.prev_loaded;
        rt.local_themes = std::mem::take(&mut self.prev_local);
        rt.failed_urls = std::mem::take(&mut self.prev_failed);
        rt.in_flight = std::mem::take(&mut self.prev_in_flight);
        rt.font_wait_started = std::mem::take(&mut self.prev_font_wait);
        bump_generation_locked(&mut rt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_catalog_accepts_v3_metadata_and_excludes_plugins() {
        let items = parse_betterdiscord_store_json(br#"[
            {"type":"plugin","id":12,"name":"Other","file_name":"Other.plugin.js"},
            {"type":"theme","id":15,"name":"River","file_name":"River.theme.css","author":{"display_name":"Amy"},"latest_source_url":"https://raw.githubusercontent.com/demo/river/v1/River.theme.css","downloads":4000}
        ]"#).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "River");
        assert_eq!(items[0].id, "bd-15");
        assert_eq!(items[0].author, "Amy");
        assert!(items[0].download_url.ends_with("/River.theme.css"));
    }

    #[test]
    fn parses_betterdiscord_store_payload_sorted_by_downloads() {
        let json = br#"[
            {"id": 10, "name": "Alpha", "author": {"display_name": "DevA"}, "version": "1.0", "description": "Desc A", "downloads": 500, "tags": ["Dark"], "latest_source_url": "https://raw.githubusercontent.com/a/b/main/alpha.theme.css", "thumbnail_url": "/image/1617"},
            {"id": 20, "name": "Beta", "author": {"github_name": "DevB"}, "version": "2.1", "description": "Desc B", "downloads": 2500, "tags": ["Light"]}
        ]"#;
        let entries = parse_betterdiscord_store_json(json).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "Beta");
        assert_eq!(entries[0].author, "DevB");
        assert_eq!(entries[0].download_url, "https://betterdiscord.app/Download?id=20");
        assert_eq!(entries[1].name, "Alpha");
        assert_eq!(
            entries[1].download_url,
            "https://raw.githubusercontent.com/a/b/main/alpha.theme.css"
        );
        assert_eq!(
            entries[1].preview_url.as_deref(),
            Some("https://betterdiscord.app/image/1617")
        );
    }

    #[test]
    fn parses_github_store_and_picks_theme_css_from_tree() {
        let search_json = br#"{
            "items": [{
                "name": "system24",
                "full_name": "refact0r/system24",
                "owner": {"login": "refact0r"},
                "description": "TUI theme",
                "default_branch": "main",
                "stargazers_count": 2482,
                "topics": ["betterdiscord-theme", "tui"]
            }]
        }"#;
        let entries = parse_github_store_json(search_json).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].repo.as_deref(), Some("refact0r/system24"));
        assert_eq!(entries[0].stars, 2482);
        assert_eq!(
            entries[0].preview_url.as_deref(),
            Some("https://opengraph.githubassets.com/1/refact0r/system24")
        );

        let tree_json = br#"{
            "tree": [
                {"path": "README.md", "type": "blob"},
                {"path": "legacy/old.theme.css", "type": "blob"},
                {"path": "theme/system24.theme.css", "type": "blob"}
            ]
        }"#;
        let raw_url = pick_theme_css_from_github_tree(tree_json, "refact0r/system24", "main").unwrap();
        assert_eq!(
            raw_url,
            "https://raw.githubusercontent.com/refact0r/system24/main/theme/system24.theme.css"
        );
        assert_eq!(
            parse_github_repo_url("https://github.com/refact0r/system24"),
            Some(("refact0r".to_owned(), "system24".to_owned()))
        );
        assert_eq!(
            parse_github_repo_url("https://github.com/refact0r/system24/raw/main/theme/system24.theme.css"),
            None
        );
    }

    #[test]
    fn backdrop_darken_percent_and_default_scrim_apply_cleanly() {
        let mut resolved = compile_stylesheets(
            &[":root { --background-image: url('https://example.com/bg.jpg'); }"],
            Theme::Darker,
        );
        let auto_cfg = ThemesConfig::default();
        apply_backdrop_overrides(&auto_cfg, Theme::Darker, false, &mut resolved);
        assert_eq!(resolved.background.shading, Some(0x0000_008c));

        let custom_cfg = ThemesConfig {
            backdrop_darken_percent: Some(70),
            ..Default::default()
        };
        apply_backdrop_overrides(&custom_cfg, Theme::Darker, false, &mut resolved);
        assert_eq!(resolved.background.shading, Some(179));

        let zero_cfg = ThemesConfig {
            backdrop_darken_percent: Some(0),
            ..Default::default()
        };
        apply_backdrop_overrides(&zero_cfg, Theme::Darker, false, &mut resolved);
        assert_eq!(resolved.background.shading, None);
    }

    #[test]
    fn curated_store_catalog_has_valid_https_urls() {
        let entries = curated_store_entries();
        assert!(entries.len() >= 10);
        for e in &entries {
            assert!(is_safe_https_url(&e.download_url), "bad url: {}", e.download_url);
        }
    }

    const PANELS: &str = ".guilds_pog62O { margin-right: 10px; }";

    #[test]
    fn tile_images_are_public_https_only_and_reject_invalid_data() {
        assert!(home_image_url("https://example.org/icon.png"));
        for invalid in [
            "http://example.org/a.png",
            "https://user:pass@example.org/a.png",
            "https://127.0.0.1/a.png",
            "https://[::1]/a.png",
            "https://test.local./a.png",
            "https://localhost/a.png",
            "file:///a.png",
            "data:image/png;base64,",
        ] {
            assert!(!home_image_url(invalid), "{invalid}");
        }
        assert!(home_image(b"<svg/>", true).is_none());
        assert!(home_image(b"bad png", false).is_none());
    }

    #[test]
    fn tile_images_center_cover_or_contain_and_use_bgra() {
        let encoded = |w, h| {
            let img = image::RgbaImage::from_pixel(w, h, image::Rgba([223, 89, 20, 255]));
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let input = encoded(48, 24);
        let cover = home_image(&input, false).unwrap();
        let contain = home_image(&input, true).unwrap();
        assert_eq!(&cover.as_bytes(0).unwrap()[..4], &[20, 89, 223, 255]);
        let pixels = contain.as_bytes(0).unwrap();
        assert_eq!(pixels.len(), 80 * 80 * 4);
        assert_eq!(pixels[19 * 80 * 4 + 3], 0);
        assert_eq!(pixels[20 * 80 * 4 + 3], 255);
        assert_eq!(pixels[59 * 80 * 4 + 3], 255);
        assert_eq!(pixels[60 * 80 * 4 + 3], 0);
        assert!(home_image(&encoded(2049, 1), false).is_none());
    }

    #[test]
    fn a_window_effect_is_local_and_opt_in_and_cannot_activate_css() {
        let old: ThemesConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert_eq!(old.background_material, BackgroundMaterial::Opaque);
        for (name, want) in [
            ("mica", BackgroundMaterial::Mica),
            ("acrylic", BackgroundMaterial::Acrylic),
            ("unknown", BackgroundMaterial::Opaque),
        ] {
            let cfg: ThemesConfig = serde_json::from_value(
                serde_json::json!({"enabled":true, "background_material":name}),
            )
            .unwrap();
            assert_eq!(cfg.background_material, want);
            assert!(!cfg.has_any_active());
            let roundtrip: ThemesConfig =
                serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
            assert_eq!(roundtrip, cfg);
        }
    }

    #[test]
    fn only_active_color_tiles_use_the_resolved_background() {
        let source = "body { --custom-dms-background: color; --fill: #641893; --dms-background-color: var(--fill); }";
        let fills = |css: &[&str]| PanelFills::compile(&compile_stylesheets(css, Theme::Darker));
        assert!(fills(&[source]).home.is_none());
        assert!(matches!(
            fills(&[PANELS, source]).home,
            Some(HomeBackground::Solid(0x641893ff))
        ));
        for extra in [
            "body { --custom-dms-background: off; }",
            "body { --custom-dms-background: image; }",
            "body { --fill: url(not-an-image); }",
            "body { --fill: linear-gradient(NaNdeg, red, blue); }",
            "body { --fill: linear-gradient(red, blue), url(other); }",
        ] {
            assert!(fills(&[PANELS, source, extra]).home.is_none(), "{extra}");
        }
        let stripe = "body { --fill: linear-gradient(90deg, red, #00ff00, blue); }";
        let Some(HomeBackground::Image(image)) = fills(&[PANELS, source, stripe]).home else {
            panic!("missing multicolor tile");
        };
        let bytes = image.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 80 * 80 * 4);
        assert_eq!(&bytes[0..4], &[0, 0, 255, 255]);
        assert!(bytes[40 * 4 + 1] > 250);
        assert_eq!(&bytes[79 * 4..80 * 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn reply_and_mention_fades_use_their_own_stops_and_preserve_hue() {
        let source = r#"body {
            --mention: linear-gradient(to right, color-mix(in hsl, #00ff00, transparent 90%) 40%, transparent);
            --message-mentioned-background-default: var(--mention);
            --message-mentioned-background-hover: linear-gradient(to right, red 80%, blue 80%);
            --message-highlight-background-default: linear-gradient(-90deg, transparent, #abc);
            --message-highlight-background-hover: linear-gradient(red, blue, white);
        }"#;
        let fills = PanelFills::compile(&compile_stylesheets(&[PANELS, source], Theme::Darker));
        assert_eq!(fills.messages.len(), 2);
        let mention = fills.messages["--message-mentioned-background-default"];
        assert_eq!(
            mention.background(std::convert::identity),
            gpui::linear_gradient(
                90.,
                gpui::linear_color_stop(rgba(0x00ff001a), 0.4),
                gpui::linear_color_stop(rgba(0x00ff0000), 1.),
            )
        );
        let reply = fills.messages["--message-highlight-background-default"];
        assert_eq!(
            reply.background(std::convert::identity),
            gpui::linear_gradient(
                270.,
                gpui::linear_color_stop(rgba(0xaabbcc00), 0.),
                gpui::linear_color_stop(rgba(0xaabbccff), 1.),
            )
        );
    }

    #[test]
    fn diagonal_projection_and_transparent_stops_use_the_entire_tile() {
        let grad =
            dc_themes::parse_linear_gradient("linear-gradient(135deg, red, transparent)").unwrap();
        let image = build_gradient_render_image::<5>(&grad).unwrap();
        let pixels = image.as_bytes(0).unwrap();
        assert_eq!(&pixels[6 * 4..7 * 4], &[0, 0, 255, 191]);
        assert_eq!(&pixels[12 * 4..13 * 4], &[0, 0, 255, 128]);
    }

    #[test]
    fn gradient_render_image_builds_clean_bgra_frame() {
        let grad = GradientSpec {
            angle_deg: 135.0,
            stops: vec![(0x1e1e_2eff, 0.0), (0xcba6_f7ff, 1.0)],
        };
        let img = build_gradient_render_image::<256>(&grad);
        assert!(img.is_some());
    }

    #[test]
    fn migrates_legacy_css_theme_url_and_quick_css() {
        let legacy = LegacyCssTheme {
            enabled: true,
            source: "https://clearvision.github.io/ClearVision-v7/ClearVision_v7.theme.css".into(),
            raw_css: String::new(),
            quick_css: ":root { --main-color: #ff0000; }".into(),
        };
        let mut cfg = ThemesConfig::default();
        assert!(migrate_legacy_css_theme_into(&legacy, &mut cfg, None));
        assert!(cfg.enabled);
        assert_eq!(
            cfg.online_urls,
            vec!["https://clearvision.github.io/ClearVision-v7/ClearVision_v7.theme.css"]
        );
        assert!(cfg.quick_css_enabled);
        assert_eq!(cfg.quick_css, ":root { --main-color: #ff0000; }");
    }

    #[test]
    fn migrates_legacy_local_css_theme_to_themes_dir() {
        let dir = std::env::temp_dir().join(format!("gc-legacy-theme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let legacy = LegacyCssTheme {
            enabled: true,
            source: r"C:\Users\Test\ClearVision.theme.css".into(),
            raw_css: ":root { --main-color: #2780e6; }".into(),
            quick_css: String::new(),
        };
        let mut cfg = ThemesConfig::default();
        assert!(migrate_legacy_css_theme_into(&legacy, &mut cfg, Some(&dir)));
        assert_eq!(cfg.enabled_files, vec!["ClearVision.theme.css"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("ClearVision.theme.css")).unwrap(),
            ":root { --main-color: #2780e6; }"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backdrop_transform_rotates_crops_and_deserializes_legacy_config() {
        let legacy_json = br#"{"enabled":true,"enabled_files":[],"online_urls":[]}"#;
        let parsed: ThemesConfig = serde_json::from_slice(legacy_json).unwrap();
        assert_eq!(parsed.backdrop_transform, BackdropTransform::default());

        let img = image::DynamicImage::new_rgba8(200, 100);
        let rotated = apply_backdrop_transform(
            img.clone(),
            BackdropTransform {
                fit: BackdropFit::Stretch,
                rotation_deg: 90,
                ..Default::default()
            },
            16.0 / 9.0,
        );
        assert_eq!((rotated.width(), rotated.height()), (100, 200));

        let covered = apply_backdrop_transform(
            img.clone(),
            BackdropTransform {
                fit: BackdropFit::Cover,
                ..Default::default()
            },
            1.0,
        );
        assert_eq!((covered.width(), covered.height()), (100, 100));

        let zoomed = apply_backdrop_transform(
            img,
            BackdropTransform {
                fit: BackdropFit::Cover,
                zoom_percent: 200,
                offset_x: 50,
                offset_y: -50,
                ..Default::default()
            },
            1.0,
        );
        assert_eq!((zoomed.width(), zoomed.height()), (50, 50));
    }

    #[test]
    fn store_entry_has_real_preview_distinguishes_screenshots_from_og_cards() {
        let mk = |preview: Option<&str>| StoreEntry {
            id: "t".into(),
            name: "T".into(),
            author: "A".into(),
            version: "1.0".into(),
            description: String::new(),
            download_url: "https://example.com/t.theme.css".into(),
            preview_url: preview.map(str::to_owned),
            repo: None,
            default_branch: None,
            tags: Vec::new(),
            curated: false,
            source: StoreSource::BetterDiscord,
            downloads: 0,
            stars: 0,
        };
        assert!(mk(Some("https://betterdiscord.app/image/1234.png")).has_real_preview());
        assert!(!mk(None).has_real_preview());
        assert!(!mk(Some("https://opengraph.githubassets.com/1/catppuccin/discord")).has_real_preview());
    }

    #[test]
    fn oversized_font_is_marked_failed_and_unblocks_family() {
        let big_url = "https://example.org/oversized-font.woff2";
        let css = format!(
            r#"@font-face {{ font-family: 'OversizedFont'; src: url('{big_url}') format('woff2'); }}"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        assert!(has_font_faces_for(Theme::Darker, "OversizedFont"));

        let oversized = vec![0u8; MAX_FONT_BYTES + 1];
        assert!(handle_fetched_bytes(
            &format!("theme:font:{big_url}"),
            Some(&oversized),
            None,
        ));
        assert!(lock_rt().failed_urls.contains_key(big_url));
        // Failed face no longer claims a usable face and is not re-queued for fetching.
        assert!(!has_font_faces_for(Theme::Darker, "OversizedFont"));
        assert!(take_pending_fetches(Theme::Darker).is_empty());
        // No pending wait remains for the family.
        let (bytes, wait) = take_unregistered_font_bytes(Theme::Darker);
        assert!(bytes.is_empty());
        assert_eq!(wait, None);
    }

    #[test]
    fn has_usable_font_face_requires_safe_https_and_non_failed_urls() {
        let face = |url: &str| FontFaceSpec {
            family: "DemoFont".to_owned(),
            url: url.to_owned(),
            weight: 400,
            italic: false,
            covers_basic_latin: true,
        };
        let empty = HashMap::new();
        // Relative, http:, and data: URLs are not usable by the remote font fetcher.
        assert!(!has_usable_font_face(
            &[
                face("/local/demo.woff2"),
                face("http://example.org/demo.woff2"),
                face("data:font/woff2;base64,AAAA"),
            ],
            "DemoFont",
            &empty,
        ));

        // One safe https face alongside unusable faces counts as usable until it fails.
        let url = "https://example.org/demo.woff2";
        let faces = vec![face("data:font/woff2;base64,AAAA"), face(url)];
        assert!(has_usable_font_face(&faces, "demofont", &empty));

        let mut failed = HashMap::new();
        failed.insert(url.to_owned(), "404".to_owned());
        assert!(!has_usable_font_face(&faces, "DemoFont", &failed));

        // End-to-end check through the theme runtime: when the last face fails, fallback becomes eligible.
        let css = format!(
            r#"@font-face {{ font-family: 'FailingFont'; src: url('{url}') format('woff2'); }}"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        assert!(has_font_faces_for(Theme::Darker, "FailingFont"));
        assert!(handle_fetched_bytes(
            &format!("theme:font:{url}"),
            None,
            Some("network error"),
        ));
        assert!(!has_font_faces_for(Theme::Darker, "FailingFont"));
    }

    #[test]
    fn family_font_wait_is_bounded_and_orders_basic_latin_first() {
        let mk = |url: &str, weight: u16, italic: bool, latin: bool| FontFaceSpec {
            family: "Demo".to_owned(),
            url: url.to_owned(),
            weight,
            italic,
            covers_basic_latin: latin,
        };
        let faces = vec![
            mk("https://example.org/cyrillic.woff2", 400, false, false),
            mk("https://example.org/italic.woff2", 400, true, true),
            mk("https://example.org/latin.woff2", 400, false, true),
            mk("https://example.org/bold-ext.woff2", 700, false, false),
        ];
        let t0 = Instant::now();

        // While one face is still downloading and within the wait bound, hold registration.
        let cached_subset = |u: &str| u != "https://example.org/bold-ext.woff2";
        let d0 = select_ready_family_faces(&faces, |_| false, cached_subset, None, t0);
        assert_eq!(
            d0,
            FamilyFontReady::Wait {
                started: t0,
                remaining: FONT_FAMILY_WAIT_TIMEOUT,
            }
        );

        let d1 = select_ready_family_faces(
            &faces,
            |_| false,
            cached_subset,
            Some(t0),
            t0 + Duration::from_secs(1),
        );
        assert_eq!(
            d1,
            FamilyFontReady::Wait {
                started: t0,
                remaining: FONT_FAMILY_WAIT_TIMEOUT - Duration::from_secs(1),
            }
        );

        // Once the bound elapses, emit what has arrived with Basic Latin upright first, then italic,
        // then non-Latin subsets.
        let d2 = select_ready_family_faces(
            &faces,
            |_| false,
            cached_subset,
            Some(t0),
            t0 + FONT_FAMILY_WAIT_TIMEOUT,
        );
        let FamilyFontReady::Ready {
            faces: ready,
            still_pending,
        } = d2
        else {
            panic!("expected Ready after wait timeout");
        };
        assert!(still_pending);
        let urls: Vec<&str> = ready.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.org/latin.woff2",
                "https://example.org/italic.woff2",
                "https://example.org/cyrillic.woff2",
            ]
        );

        // When the slow face either fails or finishes, the family is no longer pending.
        let d3 = select_ready_family_faces(
            &faces,
            |u| u == "https://example.org/bold-ext.woff2",
            cached_subset,
            Some(t0),
            t0 + Duration::from_millis(100),
        );
        assert!(matches!(
            d3,
            FamilyFontReady::Ready {
                still_pending: false,
                ..
            }
        ));
    }

    fn minimal_woff1_bytes() -> Vec<u8> {
        // Minimal valid WOFF1 container with 1 uncompressed 4-byte SFNT table (`head`).
        let table_data = [0x01u8, 0x02, 0x03, 0x04];
        let header_len: u32 = 44;
        let dir_len: u32 = 20;
        let data_offset = header_len + dir_len;
        let total_woff_len = data_offset + table_data.len() as u32;
        let total_sfnt_size: u32 = 12 + 16 + table_data.len() as u32;
        let mut buf = Vec::with_capacity(total_woff_len as usize);
        buf.extend_from_slice(b"wOFF");
        buf.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // flavor (TrueType)
        buf.extend_from_slice(&total_woff_len.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes()); // numTables
        buf.extend_from_slice(&0u16.to_be_bytes()); // reserved
        buf.extend_from_slice(&total_sfnt_size.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes()); // majorVersion
        buf.extend_from_slice(&0u16.to_be_bytes()); // minorVersion
        buf.extend_from_slice(&0u32.to_be_bytes()); // metaOffset
        buf.extend_from_slice(&0u32.to_be_bytes()); // metaLength
        buf.extend_from_slice(&0u32.to_be_bytes()); // metaOrigLength
        buf.extend_from_slice(&0u32.to_be_bytes()); // privOffset
        buf.extend_from_slice(&0u32.to_be_bytes()); // privLength
        // TableDirectoryEntry (20 bytes)
        buf.extend_from_slice(b"head");
        buf.extend_from_slice(&data_offset.to_be_bytes());
        buf.extend_from_slice(&(table_data.len() as u32).to_be_bytes()); // compLength
        buf.extend_from_slice(&(table_data.len() as u32).to_be_bytes()); // origLength
        buf.extend_from_slice(&0x0102_0304u32.to_be_bytes()); // origChecksum
        buf.extend_from_slice(&table_data);
        buf
    }

    #[test]
    fn decode_font_bytes_handles_woff1_sfnt_and_rejects_invalid_data() {
        let woff1 = minimal_woff1_bytes();
        let sfnt = decode_font_bytes(&woff1).expect("WOFF1 should decompress to SFNT");
        assert_eq!(&sfnt[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(decode_font_bytes(&sfnt).as_deref(), Some(sfnt.as_slice()));
        assert!(decode_font_bytes(b"<!doctype html><html>404</html>").is_none());
        assert!(decode_font_bytes(b"wOFFtruncated").is_none());
        // One table that claims 4 GB.
        let mut huge = minimal_woff1_bytes();
        huge[44 + 12..44 + 16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(decode_font_bytes(&huge).is_none());
        assert!(decode_font_bytes(b"wOF2truncated").is_none());
    }

    #[test]
    fn cached_woff1_is_healed_and_corrupt_cache_is_rejected() {
        let woff_url = "https://example.org/test-woff1-cached.woff";
        let bad_url = "https://example.org/test-woff1-corrupt.woff";
        let css = format!(
            r#"
@font-face {{ font-family: 'TestWoff1'; src: url('{woff_url}') format('woff'); }}
@font-face {{ font-family: 'TestCorrupt'; src: url('{bad_url}') format('woff'); }}
"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        let woff_path = cached_font_path(woff_url).expect("woff cache path");
        let bad_path = cached_font_path(bad_url).expect("bad cache path");
        let _ = write_atomic(&woff_path, &minimal_woff1_bytes());
        let _ = write_atomic(&bad_path, b"not a font");

        let (fonts, _) = take_unregistered_font_bytes(Theme::Darker);
        assert_eq!(fonts.len(), 1);
        assert_eq!(&fonts[0][..4], &[0x00, 0x01, 0x00, 0x00]);

        let healed = std::fs::read(&woff_path).expect("healed file");
        assert_eq!(&healed[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert!(!bad_path.exists());
        assert!(!has_font_faces_for(Theme::Darker, "TestCorrupt"));

        let _ = std::fs::remove_file(&woff_path);
    }

    #[test]
    fn fetched_woff1_is_decompressed_and_invalid_font_is_marked_failed() {
        let woff_url = "https://example.org/test-woff1-fetched.woff";
        let bad_url = "https://example.org/test-woff1-fetched-404.woff";
        let css = format!(
            r#"
@font-face {{ font-family: 'FetchedWoff1'; src: url('{woff_url}') format('woff'); }}
@font-face {{ font-family: 'FetchedBad'; src: url('{bad_url}') format('woff'); }}
"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        let woff_path = cached_font_path(woff_url).expect("woff cache path");
        let bad_path = cached_font_path(bad_url).expect("bad cache path");
        let _ = std::fs::remove_file(&woff_path);
        let _ = std::fs::remove_file(&bad_path);

        assert!(handle_fetched_bytes(
            &format!("theme:font:{woff_url}"),
            Some(&minimal_woff1_bytes()),
            None,
        ));
        assert!(handle_fetched_bytes(
            &format!("theme:font:{bad_url}"),
            Some(b"<!doctype html>404"),
            None,
        ));

        let stored = std::fs::read(&woff_path).expect("decoded SFNT should be cached");
        assert_eq!(&stored[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert!(!bad_path.exists());
        assert!(has_font_faces_for(Theme::Darker, "FetchedWoff1"));
        assert!(!has_font_faces_for(Theme::Darker, "FetchedBad"));

        let _ = std::fs::remove_file(&woff_path);
    }
}
