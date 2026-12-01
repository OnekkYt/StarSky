//! Native Rust rewrite of Mag Book (`OnekkYt/mag-book`) integrated into StarSky✨.
//!
//! Converts PDFs (via Android's native `PdfRenderer` or host `pdftoppm`), manga archives
//! (`.cbz` / `.zip`), folders of images, and single images into book-proportioned PNG pages,
//! renders them in an HD reader, exports vanilla Unicode Braille Book & Quill volumes for
//! unmodded multiplayer servers, syncs HD pages through the Mag Book Cloud Backend, and speaks
//! the Fabric/Paper Mag Book companion plugin wire protocol.
use horizon_protocol::buf::{Reader, write_varint};
use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage, imageops::FilterType};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_BACKEND_URL: &str = "http://141.147.6.91/mangabook";
pub const COVER_HEADER: &str = "[Mag Book]";
pub const LEGACY_COVER_HEADER: &str = "[MangaBook]";
pub const ID_PREFIX: &str = "ID: ";
pub const MAX_IMAGE_PAGES_PER_VOLUME: usize = 99;
pub const MAX_VANILLA_TITLE_LEN: usize = 16;
pub const DEFAULT_MAX_PAGE_HEIGHT: u32 = 1024;
pub const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
pub const CHUNK_SIZE: usize = 24 * 1024;

const KEY_ENABLED: &str = "magBookEnabled";

const TARGET_PAGE_ASPECT: f64 = 1.42;
const TALL_STRIP_ASPECT_THRESHOLD: f64 = 2.25;
const DOUBLE_SPREAD_RATIO_THRESHOLD: f64 = 1.28;

// Braille cell = 2x4 dots. 17 cols x 13 rows = 34x52 sub-pixels (~233 chars/page).
const BRAILLE_CHAR_COLS: usize = 17;
const BRAILLE_CHAR_ROWS: usize = 13;
const BRAILLE_PIXEL_W: u32 = (BRAILLE_CHAR_COLS * 2) as u32;
const BRAILLE_PIXEL_H: u32 = (BRAILLE_CHAR_ROWS * 4) as u32;
const BRAILLE_BITS: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];

pub type PdfRenderFn = fn(&Path, &Path, u32) -> Result<usize, String>;

#[derive(Clone, Copy, Debug)]
struct ToggleState {
    enabled: bool,
    loaded: bool,
}

impl Default for ToggleState {
    fn default() -> Self {
        Self {
            enabled: true,
            loaded: false,
        }
    }
}

fn toggle_store() -> &'static Mutex<ToggleState> {
    static STORE: OnceLock<Mutex<ToggleState>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(ToggleState::default()))
}

fn pdf_renderer_slot() -> &'static Mutex<Option<PdfRenderFn>> {
    static RENDERER: OnceLock<Mutex<Option<PdfRenderFn>>> = OnceLock::new();
    RENDERER.get_or_init(|| Mutex::new(None))
}

/// Registers a platform PDF-to-PNG-directory renderer (used by Android's native `PdfRenderer`).
pub fn register_pdf_renderer(renderer: PdfRenderFn) {
    *pdf_renderer_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(renderer);
}

/// Reads an explicitly saved Mag Book enable flag from `dir/horizon.txt`, if present.
pub fn saved_enabled_in(dir: &Path) -> Option<bool> {
    crate::ui_theme::preference(dir, KEY_ENABLED)
        .map(|v| !(v.eq_ignore_ascii_case("false") || v == "0"))
}

/// Loads whether Mag Book is enabled from `dir/horizon.txt` (default `true`).
pub fn load_enabled_from(dir: &Path) -> bool {
    saved_enabled_in(dir).unwrap_or(true)
}

/// Returns whether Mag Book is currently enabled in the active game directory.
pub fn enabled() -> bool {
    let mut state = toggle_store().lock().unwrap_or_else(|e| e.into_inner());
    if !state.loaded {
        if let Ok(dir) = std::env::current_dir() {
            state.enabled = load_enabled_from(&dir);
        }
        state.loaded = true;
    }
    state.enabled
}

/// Updates Mag Book's enabled state and persists it to `dir/horizon.txt`.
pub fn set_enabled_in(dir: &Path, next: bool) {
    crate::ui_theme::set_preference(dir, KEY_ENABLED, Some(if next { "true" } else { "false" }));
    let mut state = toggle_store().lock().unwrap_or_else(|e| e.into_inner());
    state.enabled = next;
    state.loaded = true;
}

/// Updates Mag Book's enabled state in the active game directory.
pub fn set_enabled(next: bool) {
    if let Ok(dir) = std::env::current_dir() {
        set_enabled_in(&dir, next);
    } else {
        let mut state = toggle_store().lock().unwrap_or_else(|e| e.into_inner());
        state.enabled = next;
        state.loaded = true;
    }
}

/// Book metadata matching Fabric/Paper Mag Book's `MangaBookData` & `book.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MagBookData {
    #[serde(rename = "bookId")]
    pub book_id: String,
    pub title: String,
    #[serde(default = "default_author")]
    pub author: String,
    #[serde(rename = "pageCount")]
    pub page_count: u32,
    #[serde(rename = "rightToLeft", default = "default_true")]
    pub right_to_left: bool,
    #[serde(rename = "twoPageSpread", default = "default_true")]
    pub two_page_spread: bool,
    #[serde(rename = "currentPage", default)]
    pub current_page: u32,
}

fn default_author() -> String {
    "Unknown".to_owned()
}

fn default_true() -> bool {
    true
}

impl MagBookData {
    pub fn is_valid(&self) -> bool {
        !self.book_id.trim().is_empty() && self.page_count > 0
    }

    pub fn with_reading_state(&self, new_page: u32, rtl: bool, spread: bool) -> Self {
        let clamped = if self.page_count == 0 {
            0
        } else {
            new_page.min(self.page_count - 1)
        };
        Self {
            book_id: self.book_id.clone(),
            title: self.title.clone(),
            author: self.author.clone(),
            page_count: self.page_count,
            right_to_left: rtl,
            two_page_spread: spread,
            current_page: clamped,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BookManifest {
    #[serde(rename = "bookId")]
    book_id: String,
    title: String,
    #[serde(default = "default_author")]
    author: String,
    #[serde(rename = "pageCount")]
    page_count: u32,
    #[serde(rename = "rightToLeft", default = "default_true")]
    right_to_left: bool,
    #[serde(rename = "twoPageSpread", default = "default_true")]
    two_page_spread: bool,
    #[serde(rename = "currentPage", default)]
    current_page: u32,
    #[serde(rename = "createdAt", default)]
    created_at: u64,
}

/// Persistent Cloud Backend configuration stored in `<game_dir>/mangabook/config.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudConfig {
    #[serde(rename = "backendUrl", default = "default_backend_url")]
    pub backend_url: String,
    #[serde(rename = "cloudEnabled", default = "default_true")]
    pub cloud_enabled: bool,
}

fn default_backend_url() -> String {
    DEFAULT_BACKEND_URL.to_owned()
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            backend_url: DEFAULT_BACKEND_URL.to_owned(),
            cloud_enabled: true,
        }
    }
}

impl CloudConfig {
    pub fn is_active(&self) -> bool {
        self.cloud_enabled && !self.backend_url.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversionOptions {
    pub title: String,
    pub author: String,
    pub right_to_left: bool,
    pub two_page_spread: bool,
    pub auto_split_tall_strips: bool,
    pub auto_split_double_spreads: bool,
    pub trim_margins: bool,
    pub max_page_height: u32,
}

impl ConversionOptions {
    pub fn defaults(title: impl Into<String>, author: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            author: author.into(),
            right_to_left: true,
            two_page_spread: true,
            auto_split_tall_strips: true,
            auto_split_double_spreads: false,
            trim_margins: false,
            max_page_height: DEFAULT_MAX_PAGE_HEIGHT,
        }
    }
}

/// Natural alphanumeric ordering (`page_2.png` < `page_10.png`), ported from `NaturalOrderComparator`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut ia, mut ib) = (0usize, 0usize);
    while ia < ab.len() && ib < bb.len() {
        let ca = ab[ia];
        let cb = bb[ib];
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let sa = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            let sb = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let na = trim_leading_zeros(&ab[sa..ia]);
            let nb = trim_leading_zeros(&bb[sb..ib]);
            match na.len().cmp(&nb.len()).then_with(|| na.cmp(nb)) {
                Ordering::Equal => {
                    if (ia - sa) != (ib - sb) {
                        return (ia - sa).cmp(&(ib - sb));
                    }
                }
                non_eq => return non_eq,
            }
        } else {
            let la = ca.to_ascii_lowercase();
            let lb = cb.to_ascii_lowercase();
            if la != lb {
                return la.cmp(&lb);
            }
            ia += 1;
            ib += 1;
        }
    }
    ab.len().cmp(&bb.len())
}

fn trim_leading_zeros(digits: &[u8]) -> &[u8] {
    let first_non_zero = digits
        .iter()
        .position(|&b| b != b'0')
        .unwrap_or(digits.len().saturating_sub(1));
    &digits[first_non_zero..]
}

pub fn sanitize_book_id(raw: &str) -> String {
    if raw.trim().is_empty() {
        return "book".to_owned();
    }
    let mut out = String::with_capacity(raw.len().min(48));
    let mut prev_underscore = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '-' || lower == '_' {
            if lower == '_' {
                if !out.is_empty() && !prev_underscore {
                    out.push('_');
                    prev_underscore = true;
                }
            } else {
                out.push(lower);
                prev_underscore = false;
            }
        } else if !out.is_empty() && !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        return "book".to_owned();
    }
    if out.len() > 48 {
        out.truncate(48);
        while out.ends_with('_') {
            out.pop();
        }
    }
    if out.is_empty() {
        "book".to_owned()
    } else {
        out
    }
}

pub fn root_dir(game_dir: &Path) -> PathBuf {
    let dir = game_dir.join("mangabook");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn books_dir(game_dir: &Path) -> PathBuf {
    let dir = root_dir(game_dir).join("books");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn import_dir(game_dir: &Path) -> PathBuf {
    let dir = root_dir(game_dir).join("import");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn ensure_directories(game_dir: &Path) {
    let _ = books_dir(game_dir);
    let _ = import_dir(game_dir);
}

pub fn book_dir(game_dir: &Path, book_id: &str) -> PathBuf {
    books_dir(game_dir).join(sanitize_book_id(book_id))
}

pub fn page_file(game_dir: &Path, book_id: &str, page_index: u32) -> PathBuf {
    book_dir(game_dir, book_id).join(format!("page_{:04}.png", page_index + 1))
}

pub fn has_page(game_dir: &Path, book_id: &str, page_index: u32) -> bool {
    !book_id.trim().is_empty() && page_file(game_dir, book_id, page_index).is_file()
}

pub fn read_page_bytes(game_dir: &Path, book_id: &str, page_index: u32) -> Option<Vec<u8>> {
    fs::read(page_file(game_dir, book_id, page_index)).ok()
}

pub fn write_page_bytes(
    game_dir: &Path,
    book_id: &str,
    page_index: u32,
    png_bytes: &[u8],
) -> std::io::Result<()> {
    let dir = book_dir(game_dir, book_id);
    fs::create_dir_all(&dir)?;
    fs::write(page_file(game_dir, book_id, page_index), png_bytes)
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn save_metadata(game_dir: &Path, data: &MagBookData) -> std::io::Result<()> {
    let dir = book_dir(game_dir, &data.book_id);
    fs::create_dir_all(&dir)?;
    let meta_path = dir.join("book.json");
    let existing_created = fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str::<BookManifest>(&s).ok())
        .map(|m| m.created_at)
        .filter(|&t| t > 0)
        .unwrap_or_else(now_millis);
    let manifest = BookManifest {
        book_id: sanitize_book_id(&data.book_id),
        title: data.title.clone(),
        author: if data.author.trim().is_empty() {
            "Unknown".to_owned()
        } else {
            data.author.clone()
        },
        page_count: data.page_count,
        right_to_left: data.right_to_left,
        two_page_spread: data.two_page_spread,
        current_page: data.current_page,
        created_at: existing_created,
    };
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(meta_path, json)
}

pub fn load_metadata(game_dir: &Path, book_id: &str) -> Option<MagBookData> {
    let path = book_dir(game_dir, book_id).join("book.json");
    let raw = fs::read_to_string(path).ok()?;
    let m: BookManifest = serde_json::from_str(&raw).ok()?;
    if m.book_id.trim().is_empty() || m.page_count == 0 {
        return None;
    }
    Some(MagBookData {
        book_id: sanitize_book_id(&m.book_id),
        title: if m.title.is_empty() {
            m.book_id
        } else {
            m.title
        },
        author: if m.author.is_empty() {
            "Unknown".to_owned()
        } else {
            m.author
        },
        page_count: m.page_count,
        right_to_left: m.right_to_left,
        two_page_spread: m.two_page_spread,
        current_page: m.current_page.min(m.page_count.saturating_sub(1)),
    })
}

pub fn list_books(game_dir: &Path) -> Vec<MagBookData> {
    let dir = books_dir(game_dir);
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut manifests = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let meta_path = path.join("book.json");
        if let Ok(raw) = fs::read_to_string(meta_path)
            && let Ok(m) = serde_json::from_str::<BookManifest>(&raw)
            && !m.book_id.trim().is_empty()
            && m.page_count > 0
        {
            manifests.push(m);
        }
    }
    manifests.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| natural_cmp(&a.title, &b.title))
    });
    manifests
        .into_iter()
        .map(|m| MagBookData {
            book_id: sanitize_book_id(&m.book_id),
            title: if m.title.is_empty() {
                m.book_id
            } else {
                m.title
            },
            author: if m.author.is_empty() {
                "Unknown".to_owned()
            } else {
                m.author
            },
            page_count: m.page_count,
            right_to_left: m.right_to_left,
            two_page_spread: m.two_page_spread,
            current_page: m.current_page.min(m.page_count.saturating_sub(1)),
        })
        .collect()
}

pub fn find_book(game_dir: &Path, query: &str) -> Option<MagBookData> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = load_metadata(game_dir, trimmed) {
        return Some(exact);
    }
    let needle = trimmed.to_ascii_lowercase();
    let books = list_books(game_dir);
    books
        .iter()
        .find(|b| b.book_id.eq_ignore_ascii_case(trimmed) || b.title.eq_ignore_ascii_case(trimmed))
        .or_else(|| {
            books.iter().find(|b| {
                b.title.to_ascii_lowercase().contains(&needle)
                    || b.book_id.to_ascii_lowercase().contains(&needle)
            })
        })
        .cloned()
}

pub fn delete_book(game_dir: &Path, book_id: &str) -> bool {
    let dir = book_dir(game_dir, book_id);
    if !dir.exists() {
        return false;
    }
    fs::remove_dir_all(dir).is_ok()
}

fn cloud_config_path(game_dir: &Path) -> PathBuf {
    root_dir(game_dir).join("config.json")
}

fn normalize_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

pub fn load_cloud_config(game_dir: &Path) -> CloudConfig {
    let path = cloud_config_path(game_dir);
    if let Ok(raw) = fs::read_to_string(&path)
        && let Ok(mut cfg) = serde_json::from_str::<CloudConfig>(&raw)
    {
        cfg.backend_url = normalize_url(&cfg.backend_url);
        if cfg.backend_url.is_empty() {
            cfg.backend_url = DEFAULT_BACKEND_URL.to_owned();
        }
        return cfg;
    }
    let cfg = CloudConfig::default();
    let _ = save_cloud_config(game_dir, &cfg);
    cfg
}

pub fn save_cloud_config(game_dir: &Path, cfg: &CloudConfig) -> std::io::Result<()> {
    let path = cloud_config_path(game_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(path, json)
}

pub fn set_cloud_enabled(game_dir: &Path, cloud_enabled: bool) {
    let mut cfg = load_cloud_config(game_dir);
    cfg.cloud_enabled = cloud_enabled;
    let _ = save_cloud_config(game_dir, &cfg);
}

pub fn set_backend_url(game_dir: &Path, url: &str) -> CloudConfig {
    let trimmed = url.trim();
    let mut cfg = load_cloud_config(game_dir);
    if trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("disable")
        || trimmed.is_empty()
    {
        cfg.cloud_enabled = false;
    } else if trimmed.eq_ignore_ascii_case("on") || trimmed.eq_ignore_ascii_case("enable") {
        cfg.cloud_enabled = true;
        if cfg.backend_url.is_empty() {
            cfg.backend_url = DEFAULT_BACKEND_URL.to_owned();
        }
    } else if trimmed.eq_ignore_ascii_case("default") || trimmed.eq_ignore_ascii_case("reset") {
        cfg.backend_url = DEFAULT_BACKEND_URL.to_owned();
        cfg.cloud_enabled = true;
    } else {
        cfg.backend_url = normalize_url(trimmed);
        cfg.cloud_enabled = true;
    }
    let _ = save_cloud_config(game_dir, &cfg);
    cfg
}

// --- Converter ---

pub fn is_supported_image(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

pub fn is_supported_archive(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".cbz") || lower.ends_with(".zip")
}

pub fn is_supported_pdf(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().ends_with(".pdf")
}

pub fn derive_default_title(path: &Path) -> String {
    let Some(name_os) = path.file_name() else {
        return "Mag Book".to_owned();
    };
    let name = name_os.to_string_lossy();
    let stem =
        if is_supported_image(&name) || is_supported_archive(&name) || is_supported_pdf(&name) {
            name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name)
        } else {
            &name
        };
    let cleaned = stem
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        "Mag Book".to_owned()
    } else {
        cleaned
    }
}

pub fn find_importable_items(game_dir: &Path) -> Vec<PathBuf> {
    let dir = import_dir(game_dir);
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir()
            || is_supported_pdf(&name)
            || is_supported_archive(&name)
            || is_supported_image(&name)
        {
            items.push(path);
        }
    }
    items.sort_by(|a, b| {
        let an = a
            .file_name()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let bn = b
            .file_name()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        natural_cmp(&an, &bn)
    });
    items
}

fn is_hidden_or_mac_meta(rel: &str) -> bool {
    let norm = rel.replace('\\', "/");
    if norm.contains("__MACOSX/") {
        return true;
    }
    norm.split('/').any(|part| part.starts_with('.'))
}

fn random_short_hash() -> String {
    let mut bytes = [0u8; 3];
    if getrandom::fill(&mut bytes).is_err() {
        let t = now_millis();
        bytes = [
            (t & 0xff) as u8,
            ((t >> 8) & 0xff) as u8,
            ((t >> 16) & 0xff) as u8,
        ];
    }
    format!("{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2])
}

fn collect_dir_images(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if is_hidden_or_mac_meta(&rel) {
            continue;
        }
        if path.is_dir() {
            collect_dir_images(root, &path, out);
        } else if path.is_file() && is_supported_image(&rel) {
            out.push((rel, path));
        }
    }
}

fn render_pdf_to_temp_dir(pdf_path: &Path, max_page_height: u32) -> Result<PathBuf, String> {
    let temp = std::env::temp_dir().join(format!("starsky-pdf-{}", random_short_hash()));
    fs::create_dir_all(&temp).map_err(|e| format!("Failed creating temp PDF dir: {e}"))?;

    if let Some(renderer) = *pdf_renderer_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
    {
        match renderer(pdf_path, &temp, max_page_height) {
            Ok(pages) if pages > 0 => return Ok(temp),
            Ok(_) => {
                let _ = fs::remove_dir_all(&temp);
                return Err("PDF has no renderable pages".to_owned());
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&temp);
                return Err(err);
            }
        }
    }

    // Desktop fallback: try system `pdftoppm` if installed.
    let prefix = temp.join("page");
    let dpi = ((max_page_height.clamp(256, 2048) as f32 / 11.0).clamp(96.0, 200.0)).round() as u32;
    let status = std::process::Command::new("pdftoppm")
        .arg("-png")
        .arg("-r")
        .arg(dpi.to_string())
        .arg(pdf_path)
        .arg(&prefix)
        .status();
    match status {
        Ok(st) if st.success() => Ok(temp),
        _ => {
            let _ = fs::remove_dir_all(&temp);
            Err(
                "PDF conversion requires Android's PdfRenderer (or pdftoppm on desktop)."
                    .to_owned(),
            )
        }
    }
}

/// Converts a PDF, `.cbz`/`.zip` archive, directory of images, or single image into a saved Mag Book.
pub fn convert_path(
    game_dir: &Path,
    source_path: &Path,
    options: &ConversionOptions,
    mut progress: Option<&mut dyn FnMut(usize, usize, &str)>,
) -> Result<MagBookData, String> {
    if !source_path.exists() {
        return Err(format!("Path does not exist: {}", source_path.display()));
    }

    let file_name = source_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let title = if options.title.trim().is_empty() {
        derive_default_title(source_path)
    } else {
        options.title.trim().to_owned()
    };
    let author = if options.author.trim().is_empty() {
        "Unknown".to_owned()
    } else {
        options.author.trim().to_owned()
    };

    // Handle PDFs by rendering into a temporary directory of PNGs, then running the same page pipeline.
    let temp_pdf_dir = if source_path.is_file() && is_supported_pdf(&file_name) {
        if let Some(cb) = progress.as_deref_mut() {
            cb(0, 1, "Rendering PDF pages...");
        }
        Some(render_pdf_to_temp_dir(
            source_path,
            options.max_page_height,
        )?)
    } else {
        None
    };

    let effective_source = temp_pdf_dir.as_deref().unwrap_or(source_path);
    let book_id = sanitize_book_id(&format!("{title}_{}", random_short_hash()));
    let out_dir = book_dir(game_dir, &book_id);
    if let Err(e) = fs::create_dir_all(&out_dir) {
        if let Some(t) = temp_pdf_dir {
            let _ = fs::remove_dir_all(t);
        }
        return Err(format!("Failed creating book folder: {e}"));
    }

    let result = convert_non_pdf_into(
        game_dir,
        effective_source,
        &book_id,
        &title,
        &author,
        options,
        progress,
    );

    if let Some(t) = temp_pdf_dir {
        let _ = fs::remove_dir_all(t);
    }

    if result.is_err() {
        let _ = delete_book(game_dir, &book_id);
    }
    result
}

fn convert_non_pdf_into(
    game_dir: &Path,
    source_path: &Path,
    book_id: &str,
    title: &str,
    author: &str,
    options: &ConversionOptions,
    mut progress: Option<&mut dyn FnMut(usize, usize, &str)>,
) -> Result<MagBookData, String> {
    let mut output_page_index: u32 = 0;

    if source_path.is_dir() {
        let mut files = Vec::new();
        collect_dir_images(source_path, source_path, &mut files);
        if files.is_empty() {
            return Err(format!(
                "No supported images (PNG, JPG, WEBP, GIF) found in {}",
                source_path.display()
            ));
        }
        files.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        let total = files.len();
        for (i, (rel, path)) in files.into_iter().enumerate() {
            if let Some(cb) = progress.as_deref_mut() {
                let msg = format!("Processing {rel} ({}/{total})", i + 1);
                cb(i, total, &msg);
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(img) = image::load_from_memory(&bytes)
            {
                output_page_index =
                    write_processed_pages(game_dir, book_id, img, options, output_page_index)?;
            }
        }
    } else if source_path.is_file() {
        let name = source_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_supported_archive(&name) {
            let file = fs::File::open(source_path)
                .map_err(|e| format!("Failed opening archive {name}: {e}"))?;
            let mut archive =
                zip::ZipArchive::new(file).map_err(|e| format!("Invalid ZIP/CBZ archive: {e}"))?;
            let mut names = Vec::new();
            for i in 0..archive.len() {
                if let Ok(entry) = archive.by_index(i)
                    && !entry.is_dir()
                    && let Ok(name_cow) = entry.name()
                {
                    let ename = name_cow.into_owned();
                    if !is_hidden_or_mac_meta(&ename) && is_supported_image(&ename) {
                        names.push(ename);
                    }
                }
            }
            if names.is_empty() {
                return Err(format!("No supported images found in archive {name}"));
            }
            names.sort_by(|a, b| natural_cmp(a, b));
            let total = names.len();
            for (i, ename) in names.into_iter().enumerate() {
                if let Some(cb) = progress.as_deref_mut() {
                    let short = ename.rsplit('/').next().unwrap_or(&ename);
                    let msg = format!("Processing {short} ({}/{total})", i + 1);
                    cb(i, total, &msg);
                }
                if let Ok(mut entry) = archive.by_name(&ename) {
                    let mut buf = Vec::new();
                    if entry.read_to_end(&mut buf).is_ok()
                        && let Ok(img) = image::load_from_memory(&buf)
                    {
                        output_page_index = write_processed_pages(
                            game_dir,
                            book_id,
                            img,
                            options,
                            output_page_index,
                        )?;
                    }
                }
            }
        } else if is_supported_image(&name) {
            if let Some(cb) = progress.as_deref_mut() {
                cb(0, 1, &format!("Processing {name}..."));
            }
            let bytes =
                fs::read(source_path).map_err(|e| format!("Failed reading image {name}: {e}"))?;
            let img = image::load_from_memory(&bytes)
                .map_err(|e| format!("Failed decoding image {name}: {e}"))?;
            output_page_index =
                write_processed_pages(game_dir, book_id, img, options, output_page_index)?;
        } else {
            return Err(format!(
                "Unsupported file type: {name} (expected .pdf, .cbz, .zip, folder, or PNG/JPG/WEBP/GIF)"
            ));
        }
    }

    if output_page_index == 0 {
        return Err("Failed to decode any images from source.".to_owned());
    }

    let data = MagBookData {
        book_id: book_id.to_owned(),
        title: title.to_owned(),
        author: author.to_owned(),
        page_count: output_page_index,
        right_to_left: options.right_to_left,
        two_page_spread: options.two_page_spread,
        current_page: 0,
    };
    save_metadata(game_dir, &data).map_err(|e| format!("Failed saving metadata: {e}"))?;

    if let Some(cb) = progress.as_deref_mut() {
        let msg = format!("Done! Created {output_page_index} page(s).");
        cb(output_page_index as usize, output_page_index as usize, &msg);
    }
    Ok(data)
}

fn write_processed_pages(
    game_dir: &Path,
    book_id: &str,
    loaded: DynamicImage,
    options: &ConversionOptions,
    mut output_page_index: u32,
) -> Result<u32, String> {
    let pages = process_image_into_pages(loaded, options);
    for page in pages {
        let scaled = scale_if_needed(&page, options.max_page_height);
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(scaled)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .map_err(|e| format!("Failed encoding PNG page: {e}"))?;
        write_page_bytes(game_dir, book_id, output_page_index, &png_bytes)
            .map_err(|e| format!("Failed writing page {}: {e}", output_page_index + 1))?;
        output_page_index += 1;
    }
    Ok(output_page_index)
}

fn process_image_into_pages(input: DynamicImage, options: &ConversionOptions) -> Vec<RgbaImage> {
    let mut img = flatten_on_white(input.to_rgba8());
    if options.trim_margins {
        img = trim_solid_margins(&img);
    }
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Vec::new();
    }

    if options.auto_split_tall_strips && (h as f64 / w as f64) >= TALL_STRIP_ASPECT_THRESHOLD {
        return split_tall_strip(&img);
    }

    if options.auto_split_double_spreads && (w as f64 / h as f64) >= DOUBLE_SPREAD_RATIO_THRESHOLD {
        let mid = w / 2;
        let left = crop_rgba(&img, 0, 0, mid, h);
        let right = crop_rgba(&img, mid, 0, w - mid, h);
        return if options.right_to_left {
            vec![right, left]
        } else {
            vec![left, right]
        };
    }

    vec![img]
}

fn flatten_on_white(mut img: RgbaImage) -> RgbaImage {
    for px in img.pixels_mut() {
        let a = px[3] as u32;
        if a < 255 {
            let inv = 255 - a;
            px[0] = ((px[0] as u32 * a + 255 * inv) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 255 * inv) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 255 * inv) / 255) as u8;
            px[3] = 255;
        }
    }
    img
}

fn crop_rgba(img: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> RgbaImage {
    image::imageops::crop_imm(img, x, y, w, h).to_image()
}

fn split_tall_strip(img: &RgbaImage) -> Vec<RgbaImage> {
    let (w, h) = img.dimensions();
    let ideal_h = ((w as f64 * TARGET_PAGE_ASPECT).round() as u32).max(200);
    let search_radius = ((ideal_h as f64 * 0.18) as u32).max(20);

    let mut slices = Vec::new();
    let mut y = 0u32;
    while y < h {
        let remaining = h - y;
        if (remaining as f64) <= (ideal_h as f64 * 1.25) {
            slices.push(crop_rgba(img, 0, y, w, remaining));
            break;
        }
        let target_cut = y + ideal_h;
        let min_y = (y + ideal_h / 2).max(target_cut.saturating_sub(search_radius));
        let max_y = h.saturating_sub(60).min(target_cut + search_radius);

        let mut best_cut = target_cut.min(h);
        let mut best_score = f64::MAX;
        let mut candidate = min_y;
        while candidate <= max_y {
            let variance = row_variance(img, candidate);
            let dist_penalty = (candidate as f64 - target_cut as f64).abs() * 0.02;
            let score = variance + dist_penalty;
            if score < best_score {
                best_score = score;
                best_cut = candidate;
            }
            candidate += 2;
        }
        let slice_h = best_cut.saturating_sub(y);
        if slice_h > 0 {
            slices.push(crop_rgba(img, 0, y, w, slice_h));
        }
        y = best_cut.max(y + 1);
    }
    slices
}

fn row_variance(img: &RgbaImage, y: u32) -> f64 {
    let w = img.width();
    let step = (w / 96).max(1);
    let (mut sum, mut sum_sq, mut count) = (0.0f64, 0.0f64, 0u32);
    let mut x = 0u32;
    while x < w {
        let p = img.get_pixel(x, y);
        let lum = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
        sum += lum;
        sum_sq += lum * lum;
        count += 1;
        x += step;
    }
    if count == 0 {
        return 0.0;
    }
    let mean = sum / count as f64;
    ((sum_sq / count as f64) - mean * mean).max(0.0)
}

fn trim_solid_margins(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w < 32 || h < 32 {
        return img.clone();
    }
    let bg = *img.get_pixel(0, 0);
    let mut top = 0u32;
    let mut bottom = h - 1;
    let mut left = 0u32;
    let mut right = w - 1;

    while top < h / 4 && is_uniform_row(img, top, bg) {
        top += 1;
    }
    while bottom > h * 3 / 4 && is_uniform_row(img, bottom, bg) {
        bottom -= 1;
    }
    while left < w / 4 && is_uniform_col(img, left, top, bottom, bg) {
        left += 1;
    }
    while right > w * 3 / 4 && is_uniform_col(img, right, top, bottom, bg) {
        right -= 1;
    }

    let pad = 4u32;
    top = top.saturating_sub(pad);
    left = left.saturating_sub(pad);
    bottom = (bottom + pad).min(h - 1);
    right = (right + pad).min(w - 1);

    let new_w = right - left + 1;
    let new_h = bottom - top + 1;
    if new_w < w / 2 || new_h < h / 2 || (new_w == w && new_h == h) {
        return img.clone();
    }
    crop_rgba(img, left, top, new_w, new_h)
}

fn is_uniform_row(img: &RgbaImage, y: u32, bg: image::Rgba<u8>) -> bool {
    let w = img.width();
    let step = (w / 64).max(1);
    let mut x = 0;
    while x < w {
        if !color_close(*img.get_pixel(x, y), bg) {
            return false;
        }
        x += step;
    }
    true
}

fn is_uniform_col(img: &RgbaImage, x: u32, top: u32, bottom: u32, bg: image::Rgba<u8>) -> bool {
    let step = ((bottom - top) / 64).max(1);
    let mut y = top;
    while y <= bottom {
        if !color_close(*img.get_pixel(x, y), bg) {
            return false;
        }
        y += step;
    }
    true
}

fn color_close(a: image::Rgba<u8>, b: image::Rgba<u8>) -> bool {
    let dr = (a[0] as i32 - b[0] as i32).abs();
    let dg = (a[1] as i32 - b[1] as i32).abs();
    let db = (a[2] as i32 - b[2] as i32).abs();
    dr + dg + db < 28
}

fn scale_if_needed(src: &RgbaImage, max_height: u32) -> RgbaImage {
    let max_dim = max_height.clamp(256, 2048);
    let (w, h) = src.dimensions();
    if w <= max_dim && h <= max_dim {
        return src.clone();
    }
    let scale = (max_dim as f64 / w as f64).min(max_dim as f64 / h as f64);
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    image::imageops::resize(src, nw, nh, FilterType::CatmullRom)
}

/// Decodes a PNG page into RGBA resized to fit inside `(max_w, max_h)` for GPU atlas display.
pub fn decode_page_rgba(png_bytes: &[u8], max_w: u32, max_h: u32) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(png_bytes).ok()?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || max_w == 0 || max_h == 0 {
        return None;
    }
    let rgba = if w <= max_w && h <= max_h {
        img.to_rgba8()
    } else {
        let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
        let nw = ((w as f64 * scale).round() as u32).clamp(1, max_w);
        let nh = ((h as f64 * scale).round() as u32).clamp(1, max_h);
        image::imageops::resize(&img.to_rgba8(), nw, nh, FilterType::Triangle)
    };
    let (rw, rh) = rgba.dimensions();
    Some((rw, rh, rgba.into_raw()))
}

// --- Vanilla Braille Written Book Exporter & Detector ---

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VanillaVolume {
    pub title: String,
    pub pages: Vec<String>,
    pub start_page_index: usize,
    pub end_page_index: usize,
}

pub fn build_vanilla_volumes(
    game_dir: &Path,
    data: &MagBookData,
) -> Result<Vec<VanillaVolume>, String> {
    let mut rendered = Vec::with_capacity(data.page_count as usize);
    for i in 0..data.page_count {
        let Some(png) = read_page_bytes(game_dir, &data.book_id, i) else {
            continue;
        };
        if let Ok(img) = image::load_from_memory(&png) {
            rendered.push(render_image_to_braille(&img));
        }
    }
    if rendered.is_empty() {
        return Ok(Vec::new());
    }
    let total_vols = rendered.len().div_ceil(MAX_IMAGE_PAGES_PER_VOLUME);
    let mut volumes = Vec::with_capacity(total_vols);
    for vol in 0..total_vols {
        let from = vol * MAX_IMAGE_PAGES_PER_VOLUME;
        let to = rendered.len().min(from + MAX_IMAGE_PAGES_PER_VOLUME);
        let title = build_safe_title(&data.title, vol + 1, total_vols);
        let mut pages = Vec::with_capacity((to - from) + 1);
        pages.push(build_cover_page(data, vol + 1, total_vols, from + 1, to));
        pages.extend(rendered[from..to].iter().cloned());
        volumes.push(VanillaVolume {
            title,
            pages,
            start_page_index: from,
            end_page_index: to - 1,
        });
    }
    Ok(volumes)
}

fn build_safe_title(raw_title: &str, vol_num: usize, total_vols: usize) -> String {
    let clean: String = raw_title
        .trim()
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\t' && c != '§')
        .collect();
    let clean = clean.trim();
    let base_src = if clean.is_empty() { "Mag Book" } else { clean };
    if total_vols <= 1 {
        return base_src
            .chars()
            .take(MAX_VANILLA_TITLE_LEN)
            .collect::<String>()
            .trim()
            .to_owned();
    }
    let suffix = format!(" #{vol_num}");
    let max_base = MAX_VANILLA_TITLE_LEN.saturating_sub(suffix.len()).max(1);
    let base: String = base_src.chars().take(max_base).collect();
    format!("{}{suffix}", base.trim())
}

fn build_cover_page(
    data: &MagBookData,
    vol_num: usize,
    total_vols: usize,
    first_page: usize,
    last_page: usize,
) -> String {
    let mut s = String::new();
    s.push_str(COVER_HEADER);
    s.push('\n');
    s.push_str(&data.title);
    s.push('\n');
    if total_vols > 1 {
        s.push_str(&format!("Volume {vol_num} / {total_vols}\n"));
        s.push_str(&format!(
            "Pages {first_page}-{last_page} of {}\n",
            data.page_count
        ));
    } else {
        s.push_str(&format!("Pages: {}\n", data.page_count));
    }
    s.push_str("Mode: ");
    s.push_str(if data.right_to_left {
        "Manga (RTL)"
    } else {
        "Comic (LTR)"
    });
    s.push_str("\n\nTurn page to read.\nInstall Mag Book for\nfull HD pages!\n\n");
    s.push_str(ID_PREFIX);
    s.push_str(&data.book_id);
    s
}

/// Extracts a Mag Book `book_id` from page 1 of a signed vanilla Written Book, if tagged.
pub fn extract_book_id_from_text(page_zero_text: &str) -> Option<String> {
    if !page_zero_text.contains(COVER_HEADER) && !page_zero_text.contains(LEGACY_COVER_HEADER) {
        return None;
    }
    let idx = page_zero_text.find(ID_PREFIX)?;
    let rest = page_zero_text[idx + ID_PREFIX.len()..].trim();
    let line = rest.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return None;
    }
    Some(sanitize_book_id(line))
}

/// Renders an image into a 17x13 Unicode Braille page with Floyd-Steinberg dithering.
pub fn render_image_to_braille(src: &DynamicImage) -> String {
    let (sw, sh) = src.dimensions();
    if sw == 0 || sh == 0 {
        return String::new();
    }
    let scale = (BRAILLE_PIXEL_W as f64 / sw as f64).min(BRAILLE_PIXEL_H as f64 / sh as f64);
    let draw_w = ((sw as f64 * scale).round() as u32).clamp(1, BRAILLE_PIXEL_W);
    let draw_h = ((sh as f64 * scale).round() as u32).clamp(1, BRAILLE_PIXEL_H);
    let off_x = (BRAILLE_PIXEL_W - draw_w) / 2;
    let off_y = (BRAILLE_PIXEL_H - draw_h) / 2;

    let resized = image::imageops::resize(
        &flatten_on_white(src.to_rgba8()),
        draw_w,
        draw_h,
        FilterType::Triangle,
    );
    let mut canvas = RgbaImage::from_pixel(
        BRAILLE_PIXEL_W,
        BRAILLE_PIXEL_H,
        image::Rgba([255, 255, 255, 255]),
    );
    image::imageops::overlay(&mut canvas, &resized, off_x as i64, off_y as i64);

    let w = BRAILLE_PIXEL_W as usize;
    let h = BRAILLE_PIXEL_H as usize;
    let mut lum = vec![vec![255.0f64; w]; h];
    for y in 0..h {
        for x in 0..w {
            let p = canvas.get_pixel(x as u32, y as u32);
            let v = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
            lum[y][x] = (128.0 + (v - 128.0) * 1.15).clamp(0.0, 255.0);
        }
    }

    let mut ink = vec![vec![false; w]; h];
    for y in 0..h {
        for x in 0..w {
            let old_val = lum[y][x];
            let is_dark = old_val < 138.0;
            ink[y][x] = is_dark;
            let new_val = if is_dark { 0.0 } else { 255.0 };
            let err = old_val - new_val;
            if x + 1 < w {
                lum[y][x + 1] += err * (7.0 / 16.0);
            }
            if y + 1 < h {
                if x > 0 {
                    lum[y + 1][x - 1] += err * (3.0 / 16.0);
                }
                lum[y + 1][x] += err * (5.0 / 16.0);
                if x + 1 < w {
                    lum[y + 1][x + 1] += err * (1.0 / 16.0);
                }
            }
        }
    }

    let mut out = String::with_capacity(BRAILLE_CHAR_ROWS * (BRAILLE_CHAR_COLS * 3 + 1));
    for row in 0..BRAILLE_CHAR_ROWS {
        for col in 0..BRAILLE_CHAR_COLS {
            let mut mask = 0u32;
            let base_y = row * 4;
            let base_x = col * 2;
            for (dy, bits_row) in BRAILLE_BITS.iter().enumerate() {
                for (dx, &bit) in bits_row.iter().enumerate() {
                    if ink[base_y + dy][base_x + dx] {
                        mask |= bit;
                    }
                }
            }
            if let Some(ch) = char::from_u32(0x2800 + mask) {
                out.push(ch);
            }
        }
        if row + 1 < BRAILLE_CHAR_ROWS {
            out.push('\n');
        }
    }
    out
}

// --- Cloud Backend HTTP Client ---

#[derive(Serialize, Deserialize)]
struct CloudMeta {
    #[serde(rename = "bookId")]
    book_id: String,
    title: String,
    #[serde(default = "default_author")]
    author: String,
    #[serde(rename = "pageCount")]
    page_count: u32,
    #[serde(rename = "rightToLeft", default = "default_true")]
    right_to_left: bool,
    #[serde(rename = "twoPageSpread", default = "default_true")]
    two_page_spread: bool,
}

fn cloud_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(25))
        .build()
}

pub fn cloud_upload_book(game_dir: &Path, data: &MagBookData) -> Result<String, String> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() {
        return Err("Cloud Backend is disabled.".to_owned());
    }
    if !data.is_valid() {
        return Err("Invalid book data.".to_owned());
    }
    let safe_id = sanitize_book_id(&data.book_id);
    let agent = cloud_agent();

    let meta = CloudMeta {
        book_id: safe_id.clone(),
        title: data.title.clone(),
        author: data.author.clone(),
        page_count: data.page_count,
        right_to_left: data.right_to_left,
        two_page_spread: data.two_page_spread,
    };
    let meta_json = serde_json::to_string(&meta).map_err(|e| e.to_string())?;
    let meta_url = format!("{}/api/books/{safe_id}/meta", cfg.backend_url);
    agent
        .post(&meta_url)
        .set("Content-Type", "application/json")
        .send_string(&meta_json)
        .map_err(|e| format!("Cloud meta upload failed: {e}"))?;

    let mut uploaded = 0u32;
    for i in 0..data.page_count {
        let Some(png) = read_page_bytes(game_dir, &safe_id, i) else {
            continue;
        };
        if png.is_empty() {
            continue;
        }
        let page_url = format!("{}/api/books/{safe_id}/pages/{i}", cfg.backend_url);
        if agent
            .post(&page_url)
            .set("Content-Type", "image/png")
            .send_bytes(&png)
            .is_ok()
        {
            uploaded += 1;
        }
    }

    Ok(format!(
        "Synced '{}' ({uploaded}/{} HD pages) to cloud.",
        data.title, data.page_count
    ))
}

pub fn cloud_fetch_metadata(game_dir: &Path, book_id: &str) -> Option<MagBookData> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() || book_id.trim().is_empty() {
        return None;
    }
    let safe_id = sanitize_book_id(book_id);
    let url = format!("{}/api/books/{safe_id}/meta", cfg.backend_url);
    let resp = cloud_agent().get(&url).call().ok()?;
    let body = resp.into_string().ok()?;
    let m: CloudMeta = serde_json::from_str(&body).ok()?;
    if m.page_count == 0 {
        return None;
    }
    let data = MagBookData {
        book_id: safe_id,
        title: if m.title.is_empty() {
            m.book_id
        } else {
            m.title
        },
        author: if m.author.is_empty() {
            "Unknown".to_owned()
        } else {
            m.author
        },
        page_count: m.page_count,
        right_to_left: m.right_to_left,
        two_page_spread: m.two_page_spread,
        current_page: 0,
    };
    let _ = save_metadata(game_dir, &data);
    Some(data)
}

pub fn cloud_fetch_page_bytes(game_dir: &Path, book_id: &str, page_index: u32) -> Option<Vec<u8>> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() || book_id.trim().is_empty() {
        return None;
    }
    let safe_id = sanitize_book_id(book_id);
    let url = format!("{}/api/books/{safe_id}/pages/{page_index}", cfg.backend_url);
    let resp = cloud_agent().get(&url).call().ok()?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take((MAX_PAGE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > 16 && buf.len() <= MAX_PAGE_BYTES {
        let _ = write_page_bytes(game_dir, &safe_id, page_index, &buf);
        Some(buf)
    } else {
        None
    }
}

// --- Fabric & Paper Companion Plugin Wire Protocol ---

pub mod net {
    use super::*;

    pub const SERVER_MODE_FABRIC: i32 = 1;
    pub const SERVER_MODE_PAPER: i32 = 2;

    pub const CH_SERVER_HELLO: &str = "mangabook:server_hello";
    pub const CH_OPEN_BOOK: &str = "mangabook:open_book";
    pub const CH_GIVE_MANGA_BOOK: &str = "mangabook:give_manga_book";
    pub const CH_UPDATE_BOOK_PAGE: &str = "mangabook:update_book_page";
    pub const CH_UPLOAD_PAGE_CHUNK: &str = "mangabook:upload_page_chunk";
    pub const CH_REQUEST_PAGE: &str = "mangabook:request_page";
    pub const CH_SEND_PAGE_CHUNK: &str = "mangabook:send_page_chunk";

    pub fn is_channel(channel: &str) -> bool {
        channel.starts_with("mangabook:")
    }

    fn write_string(buf: &mut Vec<u8>, s: &str) {
        write_varint(buf, s.len() as i32);
        buf.extend_from_slice(s.as_bytes());
    }

    pub fn encode_book_data(buf: &mut Vec<u8>, data: &MagBookData) {
        write_string(buf, &data.book_id);
        write_string(buf, &data.title);
        write_string(buf, &data.author);
        write_varint(buf, data.page_count as i32);
        buf.push(u8::from(data.right_to_left));
        buf.push(u8::from(data.two_page_spread));
        write_varint(buf, data.current_page as i32);
    }

    pub fn decode_book_data(r: &mut Reader<'_>) -> Option<MagBookData> {
        let book_id = sanitize_book_id(&r.string(256).ok()?);
        let title = r.string(512).ok()?;
        let author = r.string(256).ok()?;
        let page_count = r.varint().ok()?;
        let right_to_left = r.bool().ok()?;
        let two_page_spread = r.bool().ok()?;
        let current_page = r.varint().ok()?;
        if page_count <= 0 {
            return None;
        }
        Some(MagBookData {
            book_id,
            title,
            author,
            page_count: page_count as u32,
            right_to_left,
            two_page_spread,
            current_page: current_page.max(0) as u32,
        })
    }

    pub fn decode_server_hello(payload: &[u8]) -> Option<i32> {
        let mut r = Reader::new(payload);
        r.varint().ok()
    }

    pub fn decode_open_book(payload: &[u8]) -> Option<MagBookData> {
        let mut r = Reader::new(payload);
        decode_book_data(&mut r)
    }

    pub fn encode_give_manga_book(data: &MagBookData, consume_blank_book: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        encode_book_data(&mut buf, data);
        buf.push(u8::from(consume_blank_book));
        buf
    }

    pub fn encode_update_book_page(
        book_id: &str,
        current_page: u32,
        right_to_left: bool,
        two_page_spread: bool,
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        write_string(&mut buf, book_id);
        write_varint(&mut buf, current_page as i32);
        buf.push(u8::from(right_to_left));
        buf.push(u8::from(two_page_spread));
        buf
    }

    pub fn encode_request_page(book_id: &str, page_index: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        write_string(&mut buf, book_id);
        write_varint(&mut buf, page_index as i32);
        buf
    }

    pub fn encode_page_chunk(
        book_id: &str,
        page_index: u32,
        chunk_index: u32,
        total_chunks: u32,
        data: &[u8],
    ) -> Vec<u8> {
        let mut buf = Vec::with_capacity(data.len() + 64);
        write_string(&mut buf, book_id);
        write_varint(&mut buf, page_index as i32);
        write_varint(&mut buf, chunk_index as i32);
        write_varint(&mut buf, total_chunks as i32);
        write_varint(&mut buf, data.len() as i32);
        buf.extend_from_slice(data);
        buf
    }

    pub struct PageChunk {
        pub book_id: String,
        pub page_index: u32,
        pub chunk_index: u32,
        pub total_chunks: u32,
        pub data: Vec<u8>,
    }

    pub fn decode_page_chunk(payload: &[u8]) -> Option<PageChunk> {
        let mut r = Reader::new(payload);
        let book_id = sanitize_book_id(&r.string(256).ok()?);
        let page_index = r.varint().ok()?;
        let chunk_index = r.varint().ok()?;
        let total_chunks = r.varint().ok()?;
        let len = r.varint().ok()?;
        if page_index < 0
            || chunk_index < 0
            || total_chunks <= 0
            || len < 0
            || (len as usize) > CHUNK_SIZE + 1024
        {
            return None;
        }
        let data = r.bytes(len as usize).ok()?.to_vec();
        Some(PageChunk {
            book_id,
            page_index: page_index as u32,
            chunk_index: chunk_index as u32,
            total_chunks: total_chunks as u32,
            data,
        })
    }

    #[derive(Default)]
    pub struct PageChunkAssembler {
        pending: HashMap<(String, u32), PendingChunks>,
        completed_keys: HashSet<(String, u32)>,
    }

    struct PendingChunks {
        total: usize,
        chunks: Vec<Option<Vec<u8>>>,
        received: usize,
    }

    impl PageChunkAssembler {
        pub fn split(bytes: &[u8]) -> Vec<Vec<u8>> {
            if bytes.is_empty() {
                return Vec::new();
            }
            bytes.chunks(CHUNK_SIZE).map(|c| c.to_vec()).collect()
        }

        pub fn accept(&mut self, chunk: PageChunk) -> Option<Vec<u8>> {
            let total = chunk.total_chunks as usize;
            let idx = chunk.chunk_index as usize;
            if total == 0 || total > 256 || idx >= total {
                return None;
            }
            let key = (chunk.book_id, chunk.page_index);
            let entry = self
                .pending
                .entry(key.clone())
                .or_insert_with(|| PendingChunks {
                    total,
                    chunks: vec![None; total],
                    received: 0,
                });
            if entry.total != total {
                *entry = PendingChunks {
                    total,
                    chunks: vec![None; total],
                    received: 0,
                };
            }
            if entry.chunks[idx].is_none() {
                entry.chunks[idx] = Some(chunk.data);
                entry.received += 1;
            }
            if entry.received < entry.total {
                return None;
            }
            let finished = self.pending.remove(&key)?;
            let total_len: usize = finished
                .chunks
                .iter()
                .filter_map(|c| c.as_ref().map(Vec::len))
                .sum();
            if total_len > MAX_PAGE_BYTES {
                return None;
            }
            let mut full = Vec::with_capacity(total_len);
            for part in finished.chunks.into_iter().flatten() {
                full.extend_from_slice(&part);
            }
            self.completed_keys.insert(key);
            Some(full)
        }

        pub fn clear(&mut self) {
            self.pending.clear();
            self.completed_keys.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn sample_png(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba(color));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn sanitize_and_natural_sort_match_java_mod() {
        assert_eq!(sanitize_book_id("One Piece Ch. 02!"), "one_piece_ch_02");
        assert_eq!(sanitize_book_id("   "), "book");
        let mut names = vec!["page_10.png", "page_2.png", "page_1.png", "page_20.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["page_1.png", "page_2.png", "page_10.png", "page_20.png"]
        );
    }

    #[test]
    fn convert_cbz_and_roundtrip_braille_book() {
        let dir = std::env::temp_dir().join(format!("starsky-mb-test-{}", random_short_hash()));
        fs::create_dir_all(&dir).unwrap();

        let cbz = dir.join("my_manga.cbz");
        {
            let file = fs::File::create(&cbz).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("page_10.png", opts).unwrap();
            zip.write_all(&sample_png(120, 180, [40, 40, 40, 255]))
                .unwrap();
            zip.start_file("page_2.png", opts).unwrap();
            zip.write_all(&sample_png(120, 180, [220, 220, 220, 255]))
                .unwrap();
            zip.finish().unwrap();
        }

        let opts = ConversionOptions::defaults("Test Manga", "OnekkYt");
        let data = convert_path(&dir, &cbz, &opts, None).unwrap();
        assert_eq!(data.title, "Test Manga");
        assert_eq!(data.page_count, 2);
        assert!(has_page(&dir, &data.book_id, 0));
        assert!(has_page(&dir, &data.book_id, 1));
        assert_eq!(list_books(&dir).len(), 1);

        let vols = build_vanilla_volumes(&dir, &data).unwrap();
        assert_eq!(vols.len(), 1);
        assert_eq!(vols[0].pages.len(), 3); // cover + 2 Braille pages
        assert_eq!(
            extract_book_id_from_text(&vols[0].pages[0]).as_deref(),
            Some(data.book_id.as_str())
        );

        assert!(delete_book(&dir, &data.book_id));
        assert!(list_books(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tall_strip_and_double_spread_splitting_work() {
        let tall = DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            200,
            900,
            image::Rgba([255, 255, 255, 255]),
        ));
        let opts_tall = ConversionOptions::defaults("Webtoon", "Author");
        let pages = process_image_into_pages(tall, &opts_tall);
        assert!(pages.len() >= 3);

        let wide = DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            600,
            300,
            image::Rgba([200, 200, 200, 255]),
        ));
        let mut opts_wide = ConversionOptions::defaults("Spread", "Author");
        opts_wide.auto_split_double_spreads = true;
        let split = process_image_into_pages(wide, &opts_wide);
        assert_eq!(split.len(), 2);
    }

    #[test]
    fn wire_protocol_and_chunk_assembler_roundtrip() {
        let data = MagBookData {
            book_id: "naruto_01".into(),
            title: "Naruto Vol. 1".into(),
            author: "Kishimoto".into(),
            page_count: 180,
            right_to_left: true,
            two_page_spread: true,
            current_page: 5,
        };
        let mut encoded = Vec::new();
        net::encode_book_data(&mut encoded, &data);
        let decoded = net::decode_open_book(&encoded).unwrap();
        assert_eq!(decoded, data);

        let payload = vec![0xABu8; CHUNK_SIZE * 2 + 123];
        let chunks = net::PageChunkAssembler::split(&payload);
        assert_eq!(chunks.len(), 3);
        let mut assembler = net::PageChunkAssembler::default();
        let mut assembled = None;
        for (idx, bytes) in chunks.into_iter().enumerate() {
            let wire = net::encode_page_chunk("naruto_01", 0, idx as u32, 3, &bytes);
            let parsed = net::decode_page_chunk(&wire).unwrap();
            if let Some(full) = assembler.accept(parsed) {
                assembled = Some(full);
            }
        }
        assert_eq!(assembled.as_deref(), Some(payload.as_slice()));
    }

    #[test]
    fn enabled_setting_persists_in_horizon_txt() {
        let dir = std::env::temp_dir().join(format!("starsky-mb-cfg-{}", random_short_hash()));
        fs::create_dir_all(&dir).unwrap();
        assert!(load_enabled_from(&dir));
        set_enabled_in(&dir, false);
        assert!(!load_enabled_from(&dir));
        set_enabled_in(&dir, true);
        assert!(load_enabled_from(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
