//! Native Rust rewrite of Mag Book v2.1.1 (`OnekkYt/mag-book`) integrated into StarSky✨.
//!
//! Features:
//! - High-DPI PDF conversion (2400px + smart whitespace trimming via Android `PdfRenderer` or `pdftoppm`),
//!   manga archives (`.cbz`/`.zip`), image folders, single images, MP4 video books (`.mbv`), and Code Books
//! - Backwards-compatible v2 storage (`mangabook/books_v2/`) with automatic legacy v1 (`mangabook/books/`) fallback
//! - Live sandboxed execution engine for PHP, HTML/CSS, and JavaScript inside books
//! - Vanilla Unicode Braille & Code Book & Quill export with `[Mag Book v2]` headers
//! - Mag Book Cloud Backend v2 (`/api/v2/...` with legacy `/api/books/...` fallback & VIP MP4 limits)
//! - Fabric/Paper companion plugin v2 (& legacy v1) custom payload wire protocol

pub mod code;
pub mod sandbox;
pub mod video;

use horizon_protocol::buf::{Reader, write_varint};
use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage, imageops::FilterType};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const FORMAT_VERSION: u32 = 2;
pub const TYPE_PAGES: &str = "PAGES";
pub const TYPE_VIDEO: &str = "VIDEO";
pub const TYPE_CODE: &str = "CODE";

pub const DEFAULT_BACKEND_URL: &str = "http://141.147.6.91/mangabook";
pub const DOWNLOAD_URL: &str = "https://github.com/OnekkYt/mag-book";
pub const COVER_HEADER_V2: &str = "[Mag Book v2]";
pub const COVER_HEADER: &str = "[Mag Book]";
pub const LEGACY_COVER_HEADER: &str = "[MangaBook]";
pub const ID_PREFIX: &str = "ID: ";
pub const MAX_IMAGE_PAGES_PER_VOLUME: usize = 99;
pub const MAX_VANILLA_TITLE_LEN: usize = 16;
pub const DEFAULT_MAX_PAGE_HEIGHT: u32 = 1024;
pub const DEFAULT_PDF_PAGE_HEIGHT: u32 = 2400;
pub const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CODE_BYTES: usize = 512 * 1024;
pub const CHUNK_SIZE: usize = 24 * 1024;

pub const DEFAULT_NORMAL_MP4_LIMIT_MB: u32 = 20;
pub const DEFAULT_VIP_MP4_LIMIT_MB: u32 = 250;
pub const FALLBACK_VIPS: &[&str] = &[
    "lubieloki",
    "adammickiewicz",
    "onekk_",
    "empik",
    "bzimienny",
    "ertiii21",
];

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

#[derive(Clone, Debug)]
pub struct VipInfo {
    pub vip_users: HashSet<String>,
    pub normal_limit_mb: u32,
    pub vip_limit_mb: u32,
}

impl Default for VipInfo {
    fn default() -> Self {
        Self {
            vip_users: FALLBACK_VIPS.iter().map(|s| (*s).to_owned()).collect(),
            normal_limit_mb: DEFAULT_NORMAL_MP4_LIMIT_MB,
            vip_limit_mb: DEFAULT_VIP_MP4_LIMIT_MB,
        }
    }
}

fn vip_store() -> &'static Mutex<VipInfo> {
    static VIP: OnceLock<Mutex<VipInfo>> = OnceLock::new();
    VIP.get_or_init(|| Mutex::new(VipInfo::default()))
}

pub fn is_player_vip(player_name: &str) -> bool {
    let trimmed = player_name.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return false;
    }
    vip_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .vip_users
        .contains(&trimmed)
}

pub fn mp4_limit_mb(player_name: &str) -> u32 {
    let info = vip_store().lock().unwrap_or_else(|e| e.into_inner());
    let trimmed = player_name.trim().to_ascii_lowercase();
    if !trimmed.is_empty() && info.vip_users.contains(&trimmed) {
        info.vip_limit_mb
    } else {
        info.normal_limit_mb
    }
}

pub fn mp4_limit_bytes(player_name: &str) -> u64 {
    mp4_limit_mb(player_name) as u64 * 1024 * 1024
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

fn default_format_version_v1() -> u32 {
    1
}

fn default_author() -> String {
    "Unknown".to_owned()
}

fn default_true() -> bool {
    true
}

fn default_content_type() -> String {
    TYPE_PAGES.to_owned()
}

/// Book metadata matching Fabric/Paper Mag Book v2 `MangaBookData` & `book.json`
/// (with seamless backwards compatibility for v1 manifests).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MagBookData {
    #[serde(rename = "formatVersion", default = "default_format_version_v1")]
    pub format_version: u32,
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
    #[serde(rename = "contentType", default = "default_content_type")]
    pub content_type: String,
    #[serde(rename = "codeLanguage", default)]
    pub code_language: String,
}

impl MagBookData {
    pub fn pages(
        book_id: impl Into<String>,
        title: impl Into<String>,
        author: impl Into<String>,
        page_count: u32,
        right_to_left: bool,
        two_page_spread: bool,
        current_page: u32,
    ) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            book_id: book_id.into(),
            title: title.into(),
            author: author.into(),
            page_count,
            right_to_left,
            two_page_spread,
            current_page,
            content_type: TYPE_PAGES.to_owned(),
            code_language: String::new(),
        }
    }

    pub fn video(
        book_id: impl Into<String>,
        title: impl Into<String>,
        author: impl Into<String>,
        preview_pages: u32,
    ) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            book_id: book_id.into(),
            title: title.into(),
            author: author.into(),
            page_count: preview_pages.max(1),
            right_to_left: false,
            two_page_spread: false,
            current_page: 0,
            content_type: TYPE_VIDEO.to_owned(),
            code_language: String::new(),
        }
    }

    pub fn code(
        book_id: impl Into<String>,
        title: impl Into<String>,
        author: impl Into<String>,
        language: impl Into<String>,
    ) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            book_id: book_id.into(),
            title: title.into(),
            author: author.into(),
            page_count: 1,
            right_to_left: false,
            two_page_spread: false,
            current_page: 0,
            content_type: TYPE_CODE.to_owned(),
            code_language: code::normalize_language(&language.into()),
        }
    }

    pub fn is_video(&self) -> bool {
        self.content_type.eq_ignore_ascii_case(TYPE_VIDEO)
    }

    pub fn is_code(&self) -> bool {
        self.content_type.eq_ignore_ascii_case(TYPE_CODE)
    }

    pub fn is_pages(&self) -> bool {
        !self.is_video() && !self.is_code()
    }

    pub fn is_valid(&self) -> bool {
        !self.book_id.trim().is_empty()
            && (self.page_count > 0 || self.is_video() || self.is_code())
    }

    pub fn kind_badge(&self) -> String {
        if self.is_video() {
            "MP4".to_owned()
        } else if self.is_code() {
            let lang = if self.code_language.is_empty() {
                "PHP".to_owned()
            } else {
                self.code_language.to_ascii_uppercase()
            };
            format!("CODE/{lang}")
        } else {
            format!("{}p", self.page_count)
        }
    }

    pub fn with_reading_state(&self, new_page: u32, rtl: bool, spread: bool) -> Self {
        let clamped = if self.page_count == 0 {
            0
        } else {
            new_page.min(self.page_count - 1)
        };
        Self {
            format_version: FORMAT_VERSION,
            book_id: self.book_id.clone(),
            title: self.title.clone(),
            author: self.author.clone(),
            page_count: self.page_count,
            right_to_left: rtl,
            two_page_spread: spread,
            current_page: clamped,
            content_type: self.content_type.clone(),
            code_language: self.code_language.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeDocument {
    #[serde(rename = "formatVersion", default = "default_format_version_v2")]
    pub format_version: u32,
    #[serde(rename = "bookId", default)]
    pub book_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_author")]
    pub author: String,
    #[serde(default = "default_php_lang")]
    pub language: String,
    #[serde(default)]
    pub code: String,
}

fn default_format_version_v2() -> u32 {
    FORMAT_VERSION
}

fn default_php_lang() -> String {
    "php".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BookManifest {
    #[serde(rename = "formatVersion", default = "default_format_version_v1")]
    format_version: u32,
    #[serde(rename = "bookId")]
    book_id: String,
    title: String,
    #[serde(default = "default_author")]
    author: String,
    #[serde(rename = "pageCount", default)]
    page_count: u32,
    #[serde(rename = "rightToLeft", default = "default_true")]
    right_to_left: bool,
    #[serde(rename = "twoPageSpread", default = "default_true")]
    two_page_spread: bool,
    #[serde(rename = "currentPage", default)]
    current_page: u32,
    #[serde(rename = "contentType", default = "default_content_type")]
    content_type: String,
    #[serde(rename = "codeLanguage", default)]
    code_language: String,
    #[serde(rename = "createdAt", default)]
    created_at: u64,
}

impl BookManifest {
    fn into_book_data(self) -> Option<MagBookData> {
        if self.book_id.trim().is_empty() {
            return None;
        }
        let ct = if self.content_type.trim().is_empty() {
            TYPE_PAGES.to_owned()
        } else {
            self.content_type.to_ascii_uppercase()
        };
        let is_video = ct == TYPE_VIDEO;
        let is_code = ct == TYPE_CODE;
        if self.page_count == 0 && !is_video && !is_code {
            return None;
        }
        let page_count = self.page_count.max(1);
        Some(MagBookData {
            format_version: self.format_version.max(1),
            book_id: sanitize_book_id(&self.book_id),
            title: if self.title.is_empty() {
                self.book_id
            } else {
                self.title
            },
            author: if self.author.is_empty() {
                "Unknown".to_owned()
            } else {
                self.author
            },
            page_count,
            right_to_left: self.right_to_left,
            two_page_spread: self.two_page_spread,
            current_page: self.current_page.min(page_count.saturating_sub(1)),
            content_type: ct,
            code_language: self.code_language,
        })
    }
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

// --- Storage (v2 primary `books_v2/` + legacy v1 `books/` fallback) ---

pub fn root_dir(game_dir: &Path) -> PathBuf {
    let dir = game_dir.join("mangabook");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn books_dir(game_dir: &Path) -> PathBuf {
    let dir = root_dir(game_dir).join("books_v2");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn legacy_books_dir(game_dir: &Path) -> PathBuf {
    root_dir(game_dir).join("books")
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

fn legacy_book_dir(game_dir: &Path, book_id: &str) -> PathBuf {
    legacy_books_dir(game_dir).join(sanitize_book_id(book_id))
}

fn resolve_existing_book_dir(game_dir: &Path, book_id: &str) -> PathBuf {
    let v2 = book_dir(game_dir, book_id);
    if v2.is_dir() {
        return v2;
    }
    let v1 = legacy_book_dir(game_dir, book_id);
    if v1.is_dir() {
        return v1;
    }
    v2
}

pub fn page_file(game_dir: &Path, book_id: &str, page_index: u32) -> PathBuf {
    let fname = format!("page_{:04}.png", page_index + 1);
    let v2 = book_dir(game_dir, book_id).join(&fname);
    if v2.is_file() {
        return v2;
    }
    let v1 = legacy_book_dir(game_dir, book_id).join(&fname);
    if v1.is_file() {
        return v1;
    }
    v2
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
    fs::write(
        dir.join(format!("page_{:04}.png", page_index + 1)),
        png_bytes,
    )
}

pub fn video_bundle_file(game_dir: &Path, book_id: &str) -> PathBuf {
    book_dir(game_dir, book_id).join("video.mbv")
}

pub fn audio_file(game_dir: &Path, book_id: &str) -> PathBuf {
    book_dir(game_dir, book_id).join("audio.wav")
}

pub fn has_video_bundle(game_dir: &Path, book_id: &str) -> bool {
    !book_id.trim().is_empty() && video_bundle_file(game_dir, book_id).is_file()
}

pub fn has_audio(game_dir: &Path, book_id: &str) -> bool {
    !book_id.trim().is_empty() && audio_file(game_dir, book_id).is_file()
}

pub fn code_file(game_dir: &Path, book_id: &str) -> PathBuf {
    resolve_existing_book_dir(game_dir, book_id).join("code.json")
}

pub fn save_code(
    game_dir: &Path,
    book_id: &str,
    title: &str,
    author: &str,
    language: &str,
    source: &str,
) -> std::io::Result<()> {
    let dir = book_dir(game_dir, book_id);
    fs::create_dir_all(&dir)?;
    let doc = CodeDocument {
        format_version: FORMAT_VERSION,
        book_id: sanitize_book_id(book_id),
        title: if title.trim().is_empty() {
            sanitize_book_id(book_id)
        } else {
            title.trim().to_owned()
        },
        author: if author.trim().is_empty() {
            "Unknown".to_owned()
        } else {
            author.trim().to_owned()
        },
        language: code::normalize_language(language),
        code: source.to_owned(),
    };
    let json = serde_json::to_string_pretty(&doc)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(dir.join("code.json"), json)
}

pub fn load_code(game_dir: &Path, book_id: &str) -> Option<CodeDocument> {
    if book_id.trim().is_empty() {
        return None;
    }
    let raw = fs::read_to_string(code_file(game_dir, book_id)).ok()?;
    let mut doc: CodeDocument = serde_json::from_str(&raw).ok()?;
    doc.language = code::normalize_language(&doc.language);
    Some(doc)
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
        format_version: FORMAT_VERSION,
        book_id: sanitize_book_id(&data.book_id),
        title: data.title.clone(),
        author: if data.author.trim().is_empty() {
            "Unknown".to_owned()
        } else {
            data.author.clone()
        },
        page_count: data.page_count.max(1),
        right_to_left: data.right_to_left,
        two_page_spread: data.two_page_spread,
        current_page: data.current_page,
        content_type: if data.content_type.trim().is_empty() {
            TYPE_PAGES.to_owned()
        } else {
            data.content_type.to_ascii_uppercase()
        },
        code_language: data.code_language.clone(),
        created_at: existing_created,
    };
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(meta_path, json)
}

pub fn load_metadata(game_dir: &Path, book_id: &str) -> Option<MagBookData> {
    if book_id.trim().is_empty() {
        return None;
    }
    let candidates = [
        book_dir(game_dir, book_id).join("book.json"),
        legacy_book_dir(game_dir, book_id).join("book.json"),
    ];
    for path in candidates {
        if let Ok(raw) = fs::read_to_string(path)
            && let Ok(m) = serde_json::from_str::<BookManifest>(&raw)
            && let Some(data) = m.into_book_data()
        {
            return Some(data);
        }
    }
    None
}

pub fn list_books(game_dir: &Path) -> Vec<MagBookData> {
    let mut manifests = Vec::new();
    let mut seen_ids = HashSet::new();

    for dir in [books_dir(game_dir), legacy_books_dir(game_dir)] {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let meta_path = path.join("book.json");
            if let Ok(raw) = fs::read_to_string(meta_path)
                && let Ok(m) = serde_json::from_str::<BookManifest>(&raw)
                && !m.book_id.trim().is_empty()
            {
                let safe = sanitize_book_id(&m.book_id);
                if seen_ids.insert(safe) {
                    manifests.push(m);
                }
            }
        }
    }

    manifests.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| natural_cmp(&a.title, &b.title))
    });
    manifests
        .into_iter()
        .filter_map(BookManifest::into_book_data)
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
    let mut deleted = false;
    for dir in [
        book_dir(game_dir, book_id),
        legacy_book_dir(game_dir, book_id),
    ] {
        if dir.exists() && fs::remove_dir_all(dir).is_ok() {
            deleted = true;
        }
    }
    deleted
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

// --- Converter & Code Book Creation ---

pub fn is_supported_image(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".bmp")
}

pub fn is_supported_archive(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.ends_with(".cbz") || lower.ends_with(".zip")
}

pub fn is_supported_pdf(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().ends_with(".pdf")
}

pub fn is_supported_video(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().ends_with(".mp4")
}

pub fn is_supported_code_file(file_name: &str) -> bool {
    code::is_supported_code_file(file_name)
}

pub fn derive_default_title(path: &Path) -> String {
    let Some(name_os) = path.file_name() else {
        return "Mag Book".to_owned();
    };
    let name = name_os.to_string_lossy();
    let stem = if is_supported_image(&name)
        || is_supported_archive(&name)
        || is_supported_pdf(&name)
        || is_supported_video(&name)
        || is_supported_code_file(&name)
    {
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
            || is_supported_video(&name)
            || is_supported_code_file(&name)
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

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|f| f.load(AtomicOrdering::Relaxed))
}

/// Creates and persists a Code Book (PHP, HTML, JS, Java, Python, etc.) locally in `books_v2/`.
pub fn create_code_book(
    game_dir: &Path,
    title: &str,
    author: &str,
    language: &str,
    source: &str,
) -> Result<MagBookData, String> {
    if source.trim().is_empty() {
        return Err("Code cannot be empty.".to_owned());
    }
    let lang = code::normalize_language(language);
    let clean_title = if title.trim().is_empty() {
        format!("{} Script", lang.to_ascii_uppercase())
    } else {
        title.trim().to_owned()
    };
    let clean_author = if author.trim().is_empty() {
        "Unknown".to_owned()
    } else {
        author.trim().to_owned()
    };
    let book_id = sanitize_book_id(&format!("{clean_title}_{}", random_short_hash()));
    let data = MagBookData::code(&book_id, &clean_title, &clean_author, &lang);
    save_metadata(game_dir, &data).map_err(|e| format!("Failed saving code book metadata: {e}"))?;
    save_code(
        game_dir,
        &book_id,
        &clean_title,
        &clean_author,
        &lang,
        source,
    )
    .map_err(|e| format!("Failed saving code book source: {e}"))?;
    Ok(data)
}

/// Imports a source code file (`.php`, `.html`, `.js`, `.py`, `.java`, etc.) as a Mag Book v2 Code Book.
pub fn import_code_file(
    game_dir: &Path,
    source_path: &Path,
    title: &str,
    author: &str,
) -> Result<MagBookData, String> {
    let file_name = source_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lang = code::detect_language_from_filename(&file_name);
    let raw = fs::read_to_string(source_path)
        .map_err(|e| format!("Failed reading code file {file_name}: {e}"))?;
    let clean_title = if title.trim().is_empty() {
        derive_default_title(source_path)
    } else {
        title.trim().to_owned()
    };
    create_code_book(game_dir, &clean_title, author, lang, &raw)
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

    let target_h = max_page_height
        .max(DEFAULT_PDF_PAGE_HEIGHT)
        .clamp(1200, 2800);

    if let Some(renderer) = *pdf_renderer_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
    {
        match renderer(pdf_path, &temp, target_h) {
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

    // Desktop fallback: try system `pdftoppm` at crisp 180-300 DPI.
    let prefix = temp.join("page");
    let dpi = ((target_h as f32 / 11.0).clamp(180.0, 300.0)).round() as u32;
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

/// Converts a PDF (high-DPI 2400px + smart whitespace trimming), `.cbz`/`.zip`, folder of images,
/// single image, `.mp4` (via Cloud Backend v2), or code file into a saved Mag Book v2.
pub fn convert_path(
    game_dir: &Path,
    source_path: &Path,
    options: &ConversionOptions,
    progress: Option<&mut dyn FnMut(usize, usize, &str)>,
) -> Result<MagBookData, String> {
    convert_path_cancellable(game_dir, source_path, options, None, progress)
}

pub fn convert_path_cancellable(
    game_dir: &Path,
    source_path: &Path,
    options: &ConversionOptions,
    cancel: Option<&AtomicBool>,
    mut progress: Option<&mut dyn FnMut(usize, usize, &str)>,
) -> Result<MagBookData, String> {
    if !source_path.exists() {
        return Err(format!("Path does not exist: {}", source_path.display()));
    }
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_owned());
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

    if source_path.is_file() && is_supported_video(&file_name) {
        return cloud_upload_mp4(
            game_dir,
            source_path,
            &title,
            &author,
            &author,
            cancel,
            progress,
        );
    }
    if source_path.is_file() && is_supported_code_file(&file_name) {
        if let Some(cb) = progress.as_deref_mut() {
            cb(0, 1, &format!("Importing code file {file_name}..."));
        }
        let data = import_code_file(game_dir, source_path, &title, &author)?;
        if let Some(cb) = progress.as_deref_mut() {
            cb(1, 1, "Code book saved!");
        }
        return Ok(data);
    }

    let is_pdf = source_path.is_file() && is_supported_pdf(&file_name);
    let temp_pdf_dir = if is_pdf {
        if let Some(cb) = progress.as_deref_mut() {
            cb(0, 1, "Rendering HD PDF pages (2400px)...");
        }
        Some(render_pdf_to_temp_dir(
            source_path,
            options.max_page_height.max(DEFAULT_PDF_PAGE_HEIGHT),
        )?)
    } else {
        None
    };

    if is_cancelled(cancel) {
        if let Some(t) = temp_pdf_dir {
            let _ = fs::remove_dir_all(t);
        }
        return Err("Cancelled.".to_owned());
    }

    let effective_source = temp_pdf_dir.as_deref().unwrap_or(source_path);
    let mut effective_opts = options.clone();
    if is_pdf {
        effective_opts.max_page_height = options.max_page_height.max(DEFAULT_PDF_PAGE_HEIGHT);
        effective_opts.trim_margins = false; // PDF uses smart whitespace trimming
    }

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
        &effective_opts,
        is_pdf,
        cancel,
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

#[allow(clippy::too_many_arguments)]
fn convert_non_pdf_into(
    game_dir: &Path,
    source_path: &Path,
    book_id: &str,
    title: &str,
    author: &str,
    options: &ConversionOptions,
    pdf_whitespace_trim: bool,
    cancel: Option<&AtomicBool>,
    mut progress: Option<&mut dyn FnMut(usize, usize, &str)>,
) -> Result<MagBookData, String> {
    let mut output_page_index: u32 = 0;

    if source_path.is_dir() {
        let mut files = Vec::new();
        collect_dir_images(source_path, source_path, &mut files);
        if files.is_empty() {
            return Err(format!(
                "No supported images (PNG, JPG, WEBP, GIF, BMP) found in {}",
                source_path.display()
            ));
        }
        files.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        let total = files.len();
        for (i, (rel, path)) in files.into_iter().enumerate() {
            if is_cancelled(cancel) {
                return Err("Cancelled.".to_owned());
            }
            if let Some(cb) = progress.as_deref_mut() {
                let msg = if pdf_whitespace_trim {
                    format!("Optimizing HD PDF page {}/{total}", i + 1)
                } else {
                    format!("Processing {rel} ({}/{total})", i + 1)
                };
                cb(i, total, &msg);
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(img) = image::load_from_memory(&bytes)
            {
                output_page_index = write_processed_pages(
                    game_dir,
                    book_id,
                    img,
                    options,
                    pdf_whitespace_trim,
                    output_page_index,
                )?;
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
                if is_cancelled(cancel) {
                    return Err("Cancelled.".to_owned());
                }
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
                            false,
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
                write_processed_pages(game_dir, book_id, img, options, false, output_page_index)?;
        } else {
            return Err(format!(
                "Unsupported file type: {name} (expected .pdf, .mp4, .cbz, .zip, code file, folder, or image)"
            ));
        }
    }

    if output_page_index == 0 {
        return Err("Failed to decode any images from source.".to_owned());
    }

    let data = MagBookData::pages(
        book_id,
        title,
        author,
        output_page_index,
        options.right_to_left,
        options.two_page_spread,
        0,
    );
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
    pdf_whitespace_trim: bool,
    mut output_page_index: u32,
) -> Result<u32, String> {
    let pages = process_image_into_pages(loaded, options, pdf_whitespace_trim);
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

fn process_image_into_pages(
    input: DynamicImage,
    options: &ConversionOptions,
    pdf_whitespace_trim: bool,
) -> Vec<RgbaImage> {
    let mut img = flatten_on_white(input.to_rgba8());
    if pdf_whitespace_trim {
        img = trim_pdf_whitespace(&img);
    } else if options.trim_margins {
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

/// Smart PDF margin trimmer (Mag Book v2.1.1): removes excessive white margins while keeping a clean ~3% border.
pub fn trim_pdf_whitespace(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w < 120 || h < 120 {
        return img.clone();
    }
    let corner = *img.get_pixel(4, 4);
    if corner[0] < 230 || corner[1] < 230 || corner[2] < 230 {
        return img.clone();
    }

    let (mut min_x, mut min_y) = (w, h);
    let (mut max_x, mut max_y) = (0u32, 0u32);
    let mut found = false;

    let mut y = 0u32;
    while y < h {
        let mut x = 0u32;
        while x < w {
            let p = img.get_pixel(x, y);
            if p[0] < 242 || p[1] < 242 || p[2] < 242 {
                found = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
            x += 2;
        }
        y += 2;
    }

    if !found || max_x <= min_x || max_y <= min_y {
        return img.clone();
    }
    let content_w = max_x - min_x;
    let content_h = max_y - min_y;
    if (content_w as f64) < (w as f64 * 0.30) || (content_h as f64) < (h as f64 * 0.25) {
        return img.clone();
    }

    let pad_x = (w / 28).max(24);
    let pad_y = (h / 28).max(28);
    let crop_x0 = min_x.saturating_sub(pad_x);
    let crop_y0 = min_y.saturating_sub(pad_y);
    let crop_x1 = (max_x + pad_x).min(w - 1);
    let crop_y1 = (max_y + pad_y).min(h - 1);

    let new_w = crop_x1 - crop_x0 + 1;
    let new_h = crop_y1 - crop_y0 + 1;
    if (new_w as f64) >= (w as f64 * 0.94) && (new_h as f64) >= (h as f64 * 0.94) {
        return img.clone();
    }
    crop_rgba(img, crop_x0, crop_y0, new_w, new_h)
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
    let max_dim = max_height.clamp(256, 2800);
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

// --- Vanilla Braille & Code Written Book Exporter & Detector ---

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
    if data.is_code() {
        let source = load_code(game_dir, &data.book_id)
            .map(|d| d.code)
            .unwrap_or_default();
        return Ok(build_code_volumes(data, &data.code_language, &source));
    }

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
        if data.is_video() {
            // MP4 books with no preview keyframes still get a valid tagged cover volume.
            return Ok(vec![VanillaVolume {
                title: build_safe_title(&data.title, 1, 1),
                pages: vec![build_cover_page(data, 1, 1, 1, 1)],
                start_page_index: 0,
                end_page_index: 0,
            }]);
        }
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

/// Wraps source code cleanly into vanilla Written Book pages (18 chars/line × 13 lines/page)
/// so unmodded friends can read code books while modded/StarSky players get syntax colors & live execution.
pub fn build_code_volumes(
    data: &MagBookData,
    language: &str,
    code_text: &str,
) -> Vec<VanillaVolume> {
    let lang = if language.trim().is_empty() {
        "PHP".to_owned()
    } else {
        language.trim().to_ascii_uppercase()
    };
    let norm = code_text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "  ")
        .replace('§', "");

    let mut wrapped_lines = Vec::new();
    for raw_line in norm.split('\n') {
        if raw_line.is_empty() {
            wrapped_lines.push(String::new());
            continue;
        }
        let chars: Vec<char> = raw_line.chars().collect();
        let mut idx = 0;
        while idx < chars.len() {
            let end = (idx + 18).min(chars.len());
            wrapped_lines.push(chars[idx..end].iter().collect());
            idx = end;
        }
    }

    let mut code_pages = Vec::new();
    let lines_per_page = 13usize;
    let mut i = 0;
    while i < wrapped_lines.len() {
        let end = (i + lines_per_page).min(wrapped_lines.len());
        code_pages.push(wrapped_lines[i..end].join("\n"));
        i = end;
    }
    if code_pages.is_empty() {
        code_pages.push("(empty code)".to_owned());
    }

    let total_vols = code_pages.len().div_ceil(MAX_IMAGE_PAGES_PER_VOLUME);
    let mut volumes = Vec::with_capacity(total_vols);
    for vol in 0..total_vols {
        let from = vol * MAX_IMAGE_PAGES_PER_VOLUME;
        let to = code_pages.len().min(from + MAX_IMAGE_PAGES_PER_VOLUME);
        let title = build_safe_title(&data.title, vol + 1, total_vols);
        let mut cover = String::new();
        cover.push_str(COVER_HEADER_V2);
        cover.push('\n');
        cover.push_str(&data.title);
        cover.push('\n');
        cover.push_str(&format!("Code: {lang}\n"));
        if total_vols > 1 {
            cover.push_str(&format!("Part {}/{total_vols}\n", vol + 1));
        }
        cover.push_str("\nTurn page to read code.\nModded: syntax colors\n+ live sandbox run!\n\nGet Mag Book:\n");
        cover.push_str(DOWNLOAD_URL);
        cover.push_str("\n\n");
        cover.push_str(ID_PREFIX);
        cover.push_str(&data.book_id);

        let mut pages = Vec::with_capacity((to - from) + 1);
        pages.push(cover);
        pages.extend(code_pages[from..to].iter().cloned());
        volumes.push(VanillaVolume {
            title,
            pages,
            start_page_index: from,
            end_page_index: to - 1,
        });
    }
    volumes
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
    s.push_str(COVER_HEADER_V2);
    s.push('\n');
    s.push_str(&data.title);
    s.push('\n');
    if data.is_video() {
        s.push_str("Type: MP4 Video\n");
        s.push_str("\nInstall Mag Book to\nwatch full video + audio!\n\nGet Mag Book:\n");
        s.push_str(DOWNLOAD_URL);
        s.push_str("\n\n");
        s.push_str(ID_PREFIX);
        s.push_str(&data.book_id);
        return s;
    }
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
    s.push_str("\n\nTurn page to read.\nInstall Mag Book for\nfull HD pages!\n\nGet Mag Book:\n");
    s.push_str(DOWNLOAD_URL);
    s.push_str("\n\n");
    s.push_str(ID_PREFIX);
    s.push_str(&data.book_id);
    s
}

/// Extracts a Mag Book `book_id` from page 1 of a signed vanilla Written Book, if tagged.
/// Recognizes `[Mag Book v2]`, `[Mag Book]`, and legacy `[MangaBook]` headers.
pub fn extract_book_id_from_text(page_zero_text: &str) -> Option<String> {
    if !page_zero_text.contains(COVER_HEADER_V2)
        && !page_zero_text.contains(COVER_HEADER)
        && !page_zero_text.contains(LEGACY_COVER_HEADER)
    {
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

// --- Cloud Backend v2 HTTP Client (with v1 fallback) ---

#[derive(Serialize, Deserialize)]
struct CloudMeta {
    #[serde(rename = "formatVersion", default = "default_format_version_v1")]
    format_version: u32,
    #[serde(rename = "bookId")]
    book_id: String,
    title: String,
    #[serde(default = "default_author")]
    author: String,
    #[serde(rename = "pageCount", default)]
    page_count: u32,
    #[serde(rename = "rightToLeft", default = "default_true")]
    right_to_left: bool,
    #[serde(rename = "twoPageSpread", default = "default_true")]
    two_page_spread: bool,
    #[serde(rename = "contentType", default = "default_content_type")]
    content_type: String,
    #[serde(rename = "codeLanguage", default)]
    code_language: String,
}

#[derive(Deserialize)]
struct VipResponse {
    #[serde(rename = "vipUsers", default)]
    vip_users: Vec<String>,
    #[serde(rename = "normalLimitMb", default)]
    normal_limit_mb: u32,
    #[serde(rename = "vipLimitMb", default)]
    vip_limit_mb: u32,
}

#[derive(Serialize)]
struct CloudCodeUpload<'a> {
    title: &'a str,
    author: &'a str,
    language: &'a str,
    code: &'a str,
}

fn cloud_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(30))
        .build()
}

fn cloud_media_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(280))
        .timeout_write(Duration::from_secs(280))
        .build()
}

fn sanitize_header(raw: &str) -> String {
    raw.chars()
        .filter_map(|c| {
            let code = c as u32;
            if (32..=126).contains(&code) {
                Some(c)
            } else if code > 126 {
                Some('_')
            } else {
                None
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Refreshes the live VIP list and MP4 size limits from `GET /api/v2/vip`.
pub fn cloud_refresh_vip_info(game_dir: &Path) {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() {
        return;
    }
    let url = format!("{}/api/v2/vip", cfg.backend_url);
    let Ok(resp) = cloud_agent().get(&url).call() else {
        return;
    };
    let Ok(body) = resp.into_string() else {
        return;
    };
    let Ok(info) = serde_json::from_str::<VipResponse>(&body) else {
        return;
    };
    let mut store = vip_store().lock().unwrap_or_else(|e| e.into_inner());
    if !info.vip_users.is_empty() {
        store.vip_users = info
            .vip_users
            .into_iter()
            .map(|u| u.trim().to_ascii_lowercase())
            .filter(|u| !u.is_empty())
            .collect();
    }
    if info.normal_limit_mb > 0 {
        store.normal_limit_mb = info.normal_limit_mb;
    }
    if info.vip_limit_mb > 0 {
        store.vip_limit_mb = info.vip_limit_mb;
    }
}

pub fn cloud_upload_book(game_dir: &Path, data: &MagBookData) -> Result<String, String> {
    if data.is_code() {
        let doc = load_code(game_dir, &data.book_id)
            .ok_or_else(|| "Code document not found locally.".to_owned())?;
        return cloud_upload_code(game_dir, data, &doc.language, &doc.code);
    }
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
        format_version: FORMAT_VERSION,
        book_id: safe_id.clone(),
        title: data.title.clone(),
        author: data.author.clone(),
        page_count: data.page_count,
        right_to_left: data.right_to_left,
        two_page_spread: data.two_page_spread,
        content_type: data.content_type.clone(),
        code_language: data.code_language.clone(),
    };
    let meta_json = serde_json::to_string(&meta).map_err(|e| e.to_string())?;
    let meta_url = format!("{}/api/v2/books/{safe_id}/meta", cfg.backend_url);
    agent
        .post(&meta_url)
        .set("Content-Type", "application/json")
        .send_string(&meta_json)
        .map_err(|e| format!("Cloud v2 meta upload failed: {e}"))?;

    let mut uploaded = 0u32;
    for i in 0..data.page_count {
        let Some(png) = read_page_bytes(game_dir, &safe_id, i) else {
            continue;
        };
        if png.is_empty() {
            continue;
        }
        let page_url = format!("{}/api/v2/books/{safe_id}/pages/{i}", cfg.backend_url);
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
        "Synced '{}' ({uploaded}/{} HD pages) to Mag Book v2 cloud.",
        data.title, data.page_count
    ))
}

pub fn cloud_upload_code(
    game_dir: &Path,
    data: &MagBookData,
    language: &str,
    source: &str,
) -> Result<String, String> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() {
        return Err("Cloud Backend is disabled.".to_owned());
    }
    let safe_id = sanitize_book_id(&data.book_id);
    let lang = code::normalize_language(language);
    let payload = CloudCodeUpload {
        title: &data.title,
        author: &data.author,
        language: &lang,
        code: source,
    };
    let body = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let url = format!("{}/api/v2/books/{safe_id}/code", cfg.backend_url);
    cloud_agent()
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| format!("Cloud code upload failed: {e}"))?;
    Ok(format!(
        "Synced Code Book '{}' ({}) to cloud.",
        data.title,
        lang.to_ascii_uppercase()
    ))
}

pub fn cloud_fetch_code(game_dir: &Path, book_id: &str) -> Option<CodeDocument> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() || book_id.trim().is_empty() {
        return None;
    }
    let safe_id = sanitize_book_id(book_id);
    let url = format!("{}/api/v2/books/{safe_id}/code", cfg.backend_url);
    let resp = cloud_agent().get(&url).call().ok()?;
    let body = resp.into_string().ok()?;
    let mut doc: CodeDocument = serde_json::from_str(&body).ok()?;
    doc.language = code::normalize_language(&doc.language);
    let _ = save_code(
        game_dir,
        &safe_id,
        &doc.title,
        &doc.author,
        &doc.language,
        &doc.code,
    );
    Some(doc)
}

pub fn cloud_download_video_bundle(game_dir: &Path, book_id: &str) -> bool {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() || book_id.trim().is_empty() {
        return false;
    }
    let safe_id = sanitize_book_id(book_id);
    let url = format!("{}/api/v2/books/{safe_id}/video_bundle", cfg.backend_url);
    let Ok(resp) = cloud_media_agent().get(&url).call() else {
        return false;
    };
    let mut buf = Vec::new();
    if resp.into_reader().read_to_end(&mut buf).is_err() || buf.len() <= 16 {
        return false;
    }
    let out = video_bundle_file(game_dir, &safe_id);
    if let Some(parent) = out.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(out, buf).is_ok()
}

pub fn cloud_download_audio(game_dir: &Path, book_id: &str) -> bool {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() || book_id.trim().is_empty() {
        return false;
    }
    let safe_id = sanitize_book_id(book_id);
    let url = format!("{}/api/v2/books/{safe_id}/audio", cfg.backend_url);
    let Ok(resp) = cloud_agent().get(&url).call() else {
        return false;
    };
    let mut buf = Vec::new();
    if resp.into_reader().read_to_end(&mut buf).is_err() || buf.len() <= 44 {
        return false;
    }
    let out = audio_file(game_dir, &safe_id);
    if let Some(parent) = out.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(out, buf).is_ok()
}

/// Uploads an MP4 video to the Mag Book v2 Cloud Backend (enforcing 20 MB normal / 250 MB VIP limits),
/// downloads `video.mbv`, optional `audio.wav`, and preview PNG keyframes, and saves `book.json`.
pub fn cloud_upload_mp4(
    game_dir: &Path,
    mp4_path: &Path,
    title: &str,
    author: &str,
    player_name: &str,
    cancel: Option<&AtomicBool>,
    mut progress: Option<&mut dyn FnMut(usize, usize, &str)>,
) -> Result<MagBookData, String> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() {
        return Err("Cloud Backend must be enabled to transcode MP4 videos.".to_owned());
    }
    if !mp4_path.is_file() {
        return Err(format!("MP4 file does not exist: {}", mp4_path.display()));
    }
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_owned());
    }

    cloud_refresh_vip_info(game_dir);

    let file_size = fs::metadata(mp4_path)
        .map_err(|e| format!("Failed reading MP4 metadata: {e}"))?
        .len();
    let vip = is_player_vip(player_name);
    let limit_bytes = mp4_limit_bytes(player_name);
    let limit_mb = mp4_limit_mb(player_name);
    if file_size > limit_bytes {
        let size_mb = file_size as f64 / (1024.0 * 1024.0);
        return Err(format!(
            "MP4 is {size_mb:.1} MB! {} players are limited to {limit_mb} MB.",
            if vip { "VIP" } else { "Normal" }
        ));
    }

    let clean_title = if title.trim().is_empty() {
        derive_default_title(mp4_path)
    } else {
        title.trim().to_owned()
    };
    let clean_author = if author.trim().is_empty() {
        if player_name.trim().is_empty() {
            "Unknown".to_owned()
        } else {
            player_name.trim().to_owned()
        }
    } else {
        author.trim().to_owned()
    };
    let book_id = sanitize_book_id(&format!("{clean_title}_{}", random_short_hash()));

    if let Some(cb) = progress.as_deref_mut() {
        let size_mb = file_size as f64 / (1024.0 * 1024.0);
        cb(
            1,
            5,
            &format!(
                "Uploading MP4 ({size_mb:.1} MB{}) & transcoding...",
                if vip { " VIP" } else { "" }
            ),
        );
    }
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_owned());
    }

    let mp4_bytes = fs::read(mp4_path).map_err(|e| format!("Failed reading MP4 file: {e}"))?;
    let url = format!("{}/api/v2/books/{book_id}/media", cfg.backend_url);
    let resp = cloud_media_agent()
        .post(&url)
        .set("Content-Type", "video/mp4")
        .set("X-MC-Player", &sanitize_header(player_name))
        .set("X-Book-Title", &sanitize_header(&clean_title))
        .set("X-Book-Author", &sanitize_header(&clean_author))
        .send_bytes(&mp4_bytes)
        .map_err(|e| format!("MP4 upload failed: {e}"))?;

    if is_cancelled(cancel) {
        return Err("Cancelled.".to_owned());
    }

    let body = resp.into_string().unwrap_or_default();
    let mut preview_pages = 1u32;
    let mut has_audio_track = false;
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body)
        && let Some(meta) = val.get("meta")
    {
        if let Some(pc) = meta.get("pageCount").and_then(|v| v.as_u64()) {
            preview_pages = (pc as u32).max(1);
        }
        if let Some(ha) = meta.get("hasAudio").and_then(|v| v.as_bool()) {
            has_audio_track = ha;
        }
    }

    if let Some(cb) = progress.as_deref_mut() {
        cb(3, 5, "Downloading playable video bundle...");
    }
    if is_cancelled(cancel) {
        return Err("Cancelled.".to_owned());
    }
    if !cloud_download_video_bundle(game_dir, &book_id) {
        return Err("Transcoded video bundle could not be downloaded.".to_owned());
    }

    if has_audio_track && !is_cancelled(cancel) {
        if let Some(cb) = progress.as_deref_mut() {
            cb(4, 5, "Downloading audio track...");
        }
        let _ = cloud_download_audio(game_dir, &book_id);
    }

    for i in 0..preview_pages {
        if is_cancelled(cancel) {
            let _ = delete_book(game_dir, &book_id);
            return Err("Cancelled.".to_owned());
        }
        let _ = cloud_fetch_page_bytes(game_dir, &book_id, i);
    }

    let data = MagBookData::video(&book_id, &clean_title, &clean_author, preview_pages);
    save_metadata(game_dir, &data).map_err(|e| format!("Failed saving video metadata: {e}"))?;

    if let Some(cb) = progress.as_deref_mut() {
        cb(5, 5, "MP4 ready!");
    }
    Ok(data)
}

/// Fetches book metadata from Cloud Backend v2 (`/api/v2/books/{id}/meta`), falling back to legacy v1 (`/api/books/{id}/meta`).
pub fn cloud_fetch_metadata(game_dir: &Path, book_id: &str) -> Option<MagBookData> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() || book_id.trim().is_empty() {
        return None;
    }
    let safe_id = sanitize_book_id(book_id);
    let endpoints = [
        format!("{}/api/v2/books/{safe_id}/meta", cfg.backend_url),
        format!("{}/api/books/{safe_id}/meta", cfg.backend_url),
    ];
    let agent = cloud_agent();
    for url in endpoints {
        let Ok(resp) = agent.get(&url).call() else {
            continue;
        };
        let Ok(body) = resp.into_string() else {
            continue;
        };
        let Ok(m) = serde_json::from_str::<CloudMeta>(&body) else {
            continue;
        };
        let ct = if m.content_type.trim().is_empty() {
            TYPE_PAGES.to_owned()
        } else {
            m.content_type.to_ascii_uppercase()
        };
        if m.page_count == 0 && ct == TYPE_PAGES {
            continue;
        }
        let data = MagBookData {
            format_version: FORMAT_VERSION,
            book_id: safe_id.clone(),
            title: if m.title.is_empty() {
                safe_id.clone()
            } else {
                m.title
            },
            author: if m.author.is_empty() {
                "Unknown".to_owned()
            } else {
                m.author
            },
            page_count: m.page_count.max(1),
            right_to_left: m.right_to_left,
            two_page_spread: m.two_page_spread,
            current_page: 0,
            content_type: ct,
            code_language: m.code_language,
        };
        let _ = save_metadata(game_dir, &data);
        return Some(data);
    }
    None
}

/// Fetches page PNG bytes from Cloud Backend v2, falling back to legacy v1 endpoint.
pub fn cloud_fetch_page_bytes(game_dir: &Path, book_id: &str, page_index: u32) -> Option<Vec<u8>> {
    let cfg = load_cloud_config(game_dir);
    if !cfg.is_active() || book_id.trim().is_empty() {
        return None;
    }
    let safe_id = sanitize_book_id(book_id);
    let endpoints = [
        format!(
            "{}/api/v2/books/{safe_id}/pages/{page_index}",
            cfg.backend_url
        ),
        format!("{}/api/books/{safe_id}/pages/{page_index}", cfg.backend_url),
    ];
    let agent = cloud_agent();
    for url in endpoints {
        let Ok(resp) = agent.get(&url).call() else {
            continue;
        };
        let mut buf = Vec::new();
        if resp
            .into_reader()
            .take((MAX_PAGE_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .is_ok()
            && buf.len() > 16
            && buf.len() <= MAX_PAGE_BYTES
        {
            let _ = write_page_bytes(game_dir, &safe_id, page_index, &buf);
            return Some(buf);
        }
    }
    None
}

// --- Fabric & Paper Companion Plugin Wire Protocol (v2 primary + v1 backwards-compatible receive) ---

pub mod net {
    use super::*;

    pub const SERVER_MODE_FABRIC: i32 = 1;
    pub const SERVER_MODE_PAPER: i32 = 2;

    // v2 cross-platform channels (identical wire format for Fabric AND Paper plugins)
    pub const CH_SERVER_HELLO: &str = "mangabook:server_hello_v2";
    pub const CH_OPEN_BOOK: &str = "mangabook:open_book_v2";
    pub const CH_GIVE_MANGA_BOOK: &str = "mangabook:give_manga_book_v2";
    pub const CH_UPDATE_BOOK_PAGE: &str = "mangabook:update_book_page_v2";
    pub const CH_UPLOAD_PAGE_CHUNK: &str = "mangabook:upload_page_chunk_v2";
    pub const CH_UPLOAD_CODE_CHUNK: &str = "mangabook:upload_code_chunk_v2";
    pub const CH_REQUEST_PAGE: &str = "mangabook:request_page_v2";
    pub const CH_SEND_PAGE_CHUNK: &str = "mangabook:send_page_chunk_v2";

    // Legacy v1 channel names accepted on receive for backwards compatibility
    pub const CH_SERVER_HELLO_V1: &str = "mangabook:server_hello";
    pub const CH_OPEN_BOOK_V1: &str = "mangabook:open_book";
    pub const CH_SEND_PAGE_CHUNK_V1: &str = "mangabook:send_page_chunk";

    pub fn is_channel(channel: &str) -> bool {
        channel.starts_with("mangabook:")
    }

    fn write_string(buf: &mut Vec<u8>, s: &str) {
        write_varint(buf, s.len() as i32);
        buf.extend_from_slice(s.as_bytes());
    }

    pub fn encode_book_data(buf: &mut Vec<u8>, data: &MagBookData) {
        write_varint(buf, FORMAT_VERSION as i32);
        write_string(buf, &data.book_id);
        write_string(buf, &data.title);
        write_string(buf, &data.author);
        write_varint(buf, data.page_count.max(1) as i32);
        buf.push(u8::from(data.right_to_left));
        buf.push(u8::from(data.two_page_spread));
        write_varint(buf, data.current_page as i32);
        write_string(
            buf,
            if data.content_type.is_empty() {
                TYPE_PAGES
            } else {
                &data.content_type
            },
        );
        write_string(buf, &data.code_language);
    }

    pub fn decode_book_data(r: &mut Reader<'_>) -> Option<MagBookData> {
        let format_version = r.varint().ok()?.max(1) as u32;
        let book_id = sanitize_book_id(&r.string(256).ok()?);
        let title = r.string(512).ok()?;
        let author = r.string(256).ok()?;
        let page_count = r.varint().ok()?;
        let right_to_left = r.bool().ok()?;
        let two_page_spread = r.bool().ok()?;
        let current_page = r.varint().ok()?;
        let content_type = r.string(64).ok().unwrap_or_else(|| TYPE_PAGES.to_owned());
        let code_language = r.string(64).ok().unwrap_or_default();
        let ct = if content_type.trim().is_empty() {
            TYPE_PAGES.to_owned()
        } else {
            content_type.to_ascii_uppercase()
        };
        if page_count <= 0 && ct == TYPE_PAGES {
            return None;
        }
        Some(MagBookData {
            format_version,
            book_id,
            title,
            author,
            page_count: page_count.max(1) as u32,
            right_to_left,
            two_page_spread,
            current_page: current_page.max(0) as u32,
            content_type: ct,
            code_language,
        })
    }

    pub fn decode_book_data_v1(r: &mut Reader<'_>) -> Option<MagBookData> {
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
            format_version: 1,
            book_id,
            title,
            author,
            page_count: page_count as u32,
            right_to_left,
            two_page_spread,
            current_page: current_page.max(0) as u32,
            content_type: TYPE_PAGES.to_owned(),
            code_language: String::new(),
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

    pub fn decode_open_book_v1(payload: &[u8]) -> Option<MagBookData> {
        let mut r = Reader::new(payload);
        decode_book_data_v1(&mut r)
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

    pub fn encode_code_chunk(
        book_id: &str,
        language: &str,
        chunk_index: u32,
        total_chunks: u32,
        data: &[u8],
    ) -> Vec<u8> {
        let mut buf = Vec::with_capacity(data.len() + 64);
        write_string(&mut buf, book_id);
        write_string(&mut buf, if language.is_empty() { "php" } else { language });
        write_varint(&mut buf, chunk_index as i32);
        write_varint(&mut buf, total_chunks as i32);
        write_varint(&mut buf, data.len() as i32);
        buf.extend_from_slice(data);
        buf
    }

    #[derive(Clone, Debug)]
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

    pub fn split_chunks(data: &[u8]) -> Vec<&[u8]> {
        if data.is_empty() {
            return vec![&[]];
        }
        data.chunks(CHUNK_SIZE).collect()
    }

    #[derive(Default)]
    pub struct PageChunkAssembler {
        pending: HashMap<String, PendingEntry>,
    }

    struct PendingEntry {
        chunks: Vec<Option<Vec<u8>>>,
        received: usize,
        updated_at: u64,
    }

    impl PageChunkAssembler {
        pub fn accept_chunk(&mut self, chunk: PageChunk) -> Option<Vec<u8>> {
            let total = chunk.total_chunks as usize;
            let idx = chunk.chunk_index as usize;
            if total == 0 || total > 512 || idx >= total {
                return None;
            }
            let now = now_millis();
            self.pending
                .retain(|_, v| now.saturating_sub(v.updated_at) < 45_000);
            let key = format!("{}:{}", chunk.book_id, chunk.page_index);
            let entry = self
                .pending
                .entry(key.clone())
                .or_insert_with(|| PendingEntry {
                    chunks: vec![None; total],
                    received: 0,
                    updated_at: now,
                });
            if entry.chunks.len() != total {
                entry.chunks = vec![None; total];
                entry.received = 0;
            }
            entry.updated_at = now;
            if entry.chunks[idx].is_none() {
                entry.chunks[idx] = Some(chunk.data);
                entry.received += 1;
            }
            if entry.received < total {
                return None;
            }
            let done = self.pending.remove(&key)?;
            let total_len: usize = done
                .chunks
                .iter()
                .map(|c| c.as_ref().map_or(0, Vec::len))
                .sum();
            let mut merged = Vec::with_capacity(total_len);
            for part in done.chunks.into_iter().flatten() {
                merged.extend_from_slice(&part);
            }
            Some(merged)
        }

        pub fn clear(&mut self) {
            self.pending.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_game_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "starsky-magbook-test-{label}-{}",
            random_short_hash()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn natural_order_and_sanitize() {
        let mut names = vec!["page_10.png", "page_2.png", "page_1.png", "page_03.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            vec!["page_1.png", "page_2.png", "page_03.png", "page_10.png"]
        );
        assert_eq!(sanitize_book_id("One Piece Ch. 01!!"), "one_piece_ch_01");
        assert_eq!(sanitize_book_id("   "), "book");
    }

    #[test]
    fn v2_storage_reads_legacy_v1_books_seamlessly() {
        let dir = temp_game_dir("v1_compat");
        let legacy_dir = legacy_books_dir(&dir).join("classic_manga");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(
            legacy_dir.join("book.json"),
            r#"{
                "bookId": "classic_manga",
                "title": "Classic Manga",
                "author": "OldUser",
                "pageCount": 2,
                "rightToLeft": true,
                "twoPageSpread": true,
                "currentPage": 1
            }"#,
        )
        .unwrap();
        fs::write(legacy_dir.join("page_0001.png"), b"fake_png_bytes").unwrap();

        let loaded = load_metadata(&dir, "classic_manga").expect("legacy v1 book loads");
        assert_eq!(loaded.format_version, 1);
        assert!(loaded.is_pages());
        assert_eq!(loaded.title, "Classic Manga");
        assert!(has_page(&dir, "classic_manga", 0));
        assert_eq!(
            read_page_bytes(&dir, "classic_manga", 0).as_deref(),
            Some(&b"fake_png_bytes"[..])
        );

        let all = list_books(&dir);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].book_id, "classic_manga");

        assert!(delete_book(&dir, "classic_manga"));
        assert!(list_books(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn convert_zip_and_braille_cover_v2_roundtrip() {
        let dir = temp_game_dir("zip_braille");
        let zip_path = dir.join("test_chapter.cbz");
        {
            let file = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opt = zip::write::SimpleFileOptions::default();
            for (idx, shade) in [(1, 20u8), (2, 220u8)] {
                let mut img = RgbaImage::from_pixel(160, 240, image::Rgba([255, 255, 255, 255]));
                for y in 20..120 {
                    for x in 20..120 {
                        img.put_pixel(x, y, image::Rgba([shade, shade, shade, 255]));
                    }
                }
                let mut png = Vec::new();
                DynamicImage::ImageRgba8(img)
                    .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
                    .unwrap();
                zw.start_file(format!("page_{idx}.png"), opt).unwrap();
                zw.write_all(&png).unwrap();
            }
            zw.finish().unwrap();
        }

        let opts = ConversionOptions::defaults("Test Chapter", "Tester");
        let book = convert_path(&dir, &zip_path, &opts, None).unwrap();
        assert_eq!(book.format_version, FORMAT_VERSION);
        assert_eq!(book.page_count, 2);
        assert!(book.is_pages());
        assert!(has_page(&dir, &book.book_id, 0));

        let vols = build_vanilla_volumes(&dir, &book).unwrap();
        assert_eq!(vols.len(), 1);
        assert_eq!(vols[0].pages.len(), 3);
        assert!(vols[0].pages[0].contains(COVER_HEADER_V2));
        assert!(vols[0].pages[0].contains(DOWNLOAD_URL));
        assert_eq!(
            extract_book_id_from_text(&vols[0].pages[0]).as_deref(),
            Some(book.book_id.as_str())
        );
        // Backwards-compatible v1 headers still recognized
        assert_eq!(
            extract_book_id_from_text("[Mag Book]\nHi\n\nID: old_book_1").as_deref(),
            Some("old_book_1")
        );
        assert_eq!(
            extract_book_id_from_text("[MangaBook]\nHi\n\nID: older_1").as_deref(),
            Some("older_1")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_whitespace_trimmer_crops_wide_margins() {
        let mut img = RgbaImage::from_pixel(400, 500, image::Rgba([255, 255, 255, 255]));
        // Draw dark "text" block in middle [100..300, 120..380]
        for y in 120..380 {
            for x in 100..300 {
                img.put_pixel(x, y, image::Rgba([20, 20, 20, 255]));
            }
        }
        let trimmed = trim_pdf_whitespace(&img);
        assert!(trimmed.width() < img.width());
        assert!(trimmed.height() < img.height());
    }

    #[test]
    fn code_book_highlighting_wrapping_and_storage() {
        let dir = temp_game_dir("code_book");
        let src = "<?php\n$name = mc_player();\necho \"Hello $name!\";\n";
        let book = create_code_book(&dir, "Hello PHP", "Alice", "php", src).unwrap();
        assert!(book.is_code());
        assert_eq!(book.code_language, "php");

        let doc = load_code(&dir, &book.book_id).unwrap();
        assert_eq!(doc.code, src);

        let vols = build_vanilla_volumes(&dir, &book).unwrap();
        assert_eq!(vols.len(), 1);
        assert!(vols[0].pages[0].contains("Code: PHP"));
        assert!(vols[0].pages[1].contains("<?php"));

        let toks = code::tokenize_line("$x = 42; // hi", "php");
        assert!(
            toks.iter()
                .any(|t| t.text == "$x" && t.dark_color == 0xFF7DD3FC)
        );
        assert!(
            toks.iter()
                .any(|t| t.text == "42" && t.dark_color == 0xFFFBBF24)
        );
        assert!(
            toks.iter()
                .any(|t| t.text.starts_with("//") && t.dark_color == 0xFF7A889E)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sandbox_executes_php_html_css_and_interactive_js_safely() {
        let ctx = sandbox::RuntimeContext {
            player_name: "Onekk".to_owned(),
            x: 10,
            y: 64,
            z: -20,
            dimension: "overworld".to_owned(),
        };

        let mut engine = sandbox::HtmlBookEngine::run("php", code::SAMPLE_LIVE_PHP, &ctx);
        assert!(engine.has_html_view);
        assert!(engine.errors.is_empty(), "errors: {:?}", engine.errors);
        assert!(
            engine
                .elements
                .iter()
                .any(|e| e.kind == sandbox::BlockKind::Heading1
                    && e.text.contains("Welcome, Onekk!"))
        );
        assert!(
            engine
                .elements
                .iter()
                .any(|e| e.text.contains("10, 64, -20") && e.text.contains("overworld"))
        );
        assert!(
            engine
                .elements
                .iter()
                .any(|e| e.text.contains("Diamond Sword"))
        );

        // Click interactive JS button and verify DOM updates live!
        let btn_idx = engine
            .elements
            .iter()
            .position(|e| e.kind == sandbox::BlockKind::Button && e.onclick.contains("bump"))
            .expect("bump button exists");
        assert!(engine.trigger_element_click(btn_idx));
        assert!(engine.trigger_element_click(btn_idx));
        let status = engine
            .elements
            .iter()
            .find(|e| e.id == "status")
            .expect("status element");
        assert!(status.text.contains("Clicks: 2"));
        assert!(status.text.contains("Onekk"));

        // Verify unsafe PHP functions are strictly blocked!
        let blocked = sandbox::execute_php("<?php exec('rm -rf /'); echo 'safe'; ?>", &ctx);
        assert_eq!(blocked.output, "safe");
        assert!(
            blocked
                .errors
                .iter()
                .any(|e| e.contains("Sandbox blocked unsafe PHP function: exec()"))
        );

        // Verify infinite loops halt cleanly via step guard!
        let looped = sandbox::execute_php("<?php while (true) {} ?>", &ctx);
        assert!(looped.halted_by_limit);
    }

    #[test]
    fn mbv2_video_bundle_parses_cleanly() {
        let mut raw = Vec::new();
        raw.extend_from_slice(video::MBV_MAGIC);
        raw.extend_from_slice(&24i32.to_be_bytes()); // fps
        raw.extend_from_slice(&320i32.to_be_bytes()); // width
        raw.extend_from_slice(&180i32.to_be_bytes()); // height
        raw.extend_from_slice(&2i32.to_be_bytes()); // 2 frames
        let f1 = b"jpeg_frame_1";
        let f2 = b"jpeg_frame_two";
        raw.extend_from_slice(&(f1.len() as i32).to_be_bytes());
        raw.extend_from_slice(f1);
        raw.extend_from_slice(&(f2.len() as i32).to_be_bytes());
        raw.extend_from_slice(f2);

        let bundle = video::MbvBundle::parse(&raw).unwrap();
        assert_eq!(bundle.fps, 24);
        assert_eq!(bundle.width, 320);
        assert_eq!(bundle.height, 180);
        assert_eq!(bundle.frames.len(), 2);
        assert_eq!(bundle.frames[0], f1);
        assert_eq!(bundle.frames[1], f2);
    }

    #[test]
    fn wire_codec_v2_and_chunk_assembler_roundtrip() {
        let data = MagBookData::code("hello_php_1a2b", "Hello PHP", "Onekk", "php");
        let encoded = net::encode_give_manga_book(&data, true);
        let mut r = Reader::new(&encoded);
        let decoded = net::decode_book_data(&mut r).unwrap();
        let consume = r.bool().unwrap();
        assert_eq!(decoded, data);
        assert!(consume);

        let payload = vec![0x42u8; CHUNK_SIZE * 2 + 123];
        let parts = net::split_chunks(&payload);
        assert_eq!(parts.len(), 3);
        let mut asm = net::PageChunkAssembler::default();
        let mut merged = None;
        for (i, part) in parts.iter().enumerate() {
            let wire = net::encode_page_chunk(&data.book_id, 0, i as u32, parts.len() as u32, part);
            let ch = net::decode_page_chunk(&wire).unwrap();
            if let Some(done) = asm.accept_chunk(ch) {
                merged = Some(done);
            }
        }
        assert_eq!(merged.as_deref(), Some(payload.as_slice()));
    }

    #[test]
    fn vip_limits_match_v2_defaults() {
        assert!(is_player_vip("Onekk_"));
        assert_eq!(mp4_limit_mb("onekk_"), DEFAULT_VIP_MP4_LIMIT_MB);
        assert!(!is_player_vip("RandomGuest123"));
        assert_eq!(mp4_limit_mb("RandomGuest123"), DEFAULT_NORMAL_MP4_LIMIT_MB);
    }
}
