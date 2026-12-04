//! Integrated Mag Book v2.1.1 creator, library, cloud sync, HD reader (500% zoom),
//! MP4 (`MBV2`) video player, and Code Book viewer + live PHP/HTML/CSS/JS sandbox inside StarSky's Android launcher.
use super::pages::{Action, button_rounded};
use crate::ha_launcher::client::{
    hud::rgba,
    ui_theme::{Face, Ui, active_theme, color},
};
use crate::magbook::{
    self, ConversionOptions, MagBookData,
    code::{self, argb_to_rgba_f32, tokenize_line},
    decode_page_rgba,
    sandbox::{self, BlockKind, HtmlBookEngine, RuntimeContext},
    video::{MbvBundle, VideoPlayer},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

const PAGE_SLOT_MAX_W: u32 = 460;
const PAGE_SLOT_MAX_H: u32 = 660;
const VIDEO_SLOT_MAX_W: u32 = 512;
const VIDEO_SLOT_MAX_H: u32 = 320;
const THUMB_MAX_W: u32 = 52;
const THUMB_MAX_H: u32 = 72;

struct DecodedPage {
    revision: u64,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

enum WorkerMsg {
    Progress(String),
    Converted {
        created: usize,
        message: String,
    },
    CloudDone(String),
    PageLoaded {
        book_id: String,
        page_index: u32,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
    },
    PageMissing {
        book_id: String,
        page_index: u32,
    },
    VideoLoaded {
        book_id: String,
        result: Result<MbvBundle, String>,
    },
    CodeLoaded {
        book_id: String,
        language: String,
        code: Option<String>,
    },
}

struct PageReaderState {
    book: MagBookData,
    current_page: u32,
    right_to_left: bool,
    two_page_spread: bool,
    dark_theme: bool,
    zoom: f32,
}

impl PageReaderState {
    fn open(book: MagBookData) -> Self {
        let mut s = Self {
            current_page: book.current_page,
            right_to_left: book.right_to_left,
            two_page_spread: book.two_page_spread,
            dark_theme: true,
            zoom: 1.0,
            book,
        };
        s.current_page = s.clamp_page(s.current_page);
        s
    }

    fn page_step(&self) -> u32 {
        if self.two_page_spread { 2 } else { 1 }
    }

    fn clamp_page(&self, page: u32) -> u32 {
        if self.book.page_count == 0 {
            return 0;
        }
        let mut p = page.min(self.book.page_count - 1);
        if self.two_page_spread && p % 2 == 1 {
            p = p.saturating_sub(1);
        }
        p
    }

    fn can_forward(&self) -> bool {
        self.current_page + self.page_step() < self.book.page_count
    }

    fn can_back(&self) -> bool {
        self.current_page > 0
    }

    fn step_forward(&mut self) -> bool {
        if !self.can_forward() {
            return false;
        }
        self.current_page = self.clamp_page(self.current_page + self.page_step());
        true
    }

    fn step_back(&mut self) -> bool {
        if !self.can_back() {
            return false;
        }
        self.current_page = self.clamp_page(self.current_page.saturating_sub(self.page_step()));
        true
    }

    fn turn_left(&mut self) -> bool {
        if self.right_to_left {
            self.step_forward()
        } else {
            self.step_back()
        }
    }

    fn turn_right(&mut self) -> bool {
        if self.right_to_left {
            self.step_back()
        } else {
            self.step_forward()
        }
    }

    fn go_left_edge(&mut self) -> bool {
        let target = if self.right_to_left {
            self.clamp_page(self.book.page_count.saturating_sub(1))
        } else {
            0
        };
        if target != self.current_page {
            self.current_page = target;
            true
        } else {
            false
        }
    }

    fn go_right_edge(&mut self) -> bool {
        let target = if self.right_to_left {
            0
        } else {
            self.clamp_page(self.book.page_count.saturating_sub(1))
        };
        if target != self.current_page {
            self.current_page = target;
            true
        } else {
            false
        }
    }

    fn visible_pages(&self) -> Vec<u32> {
        if self.book.page_count == 0 {
            return Vec::new();
        }
        if !self.two_page_spread {
            return vec![self.current_page];
        }
        let first = self.current_page;
        let second = first + 1;
        if second < self.book.page_count {
            if self.right_to_left {
                vec![second, first]
            } else {
                vec![first, second]
            }
        } else {
            vec![first]
        }
    }
}

struct VideoReaderState {
    book: MagBookData,
    player: Option<VideoPlayer>,
    loading: bool,
    status: String,
}

struct CodeReaderState {
    book: MagBookData,
    language: String,
    raw_code: String,
    lines: Vec<String>,
    loading: bool,
    status: String,
    run_mode: bool,
    engine: Option<HtmlBookEngine>,
    scroll_line: usize,
    run_scroll: f32,
    player_name: String,
}

impl CodeReaderState {
    fn apply_code(&mut self, language: String, source: String) {
        if !language.trim().is_empty() {
            self.language = code::normalize_language(&language);
        }
        let norm = source
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ");
        self.lines = norm.split('\n').map(str::to_owned).collect();
        self.raw_code = source;
        self.scroll_line = 0;
        self.loading = false;
        if self.run_mode {
            self.run_sandbox();
        }
    }

    fn run_sandbox(&mut self) {
        let ctx = RuntimeContext {
            player_name: self.player_name.clone(),
            x: 0,
            y: 64,
            z: 0,
            dimension: "overworld".to_owned(),
        };
        self.engine = Some(HtmlBookEngine::run(&self.language, &self.raw_code, &ctx));
        self.run_scroll = 0.0;
        self.status = format!("Executed {} in sandbox", self.language.to_ascii_uppercase());
    }
}

enum ActiveReader {
    Pages(PageReaderState),
    Video(VideoReaderState),
    Code(Box<CodeReaderState>),
}

impl ActiveReader {
    fn book_id(&self) -> &str {
        match self {
            Self::Pages(p) => &p.book.book_id,
            Self::Video(v) => &v.book.book_id,
            Self::Code(c) => &c.book.book_id,
        }
    }
}

pub(super) struct MagBookUi {
    pub books: Vec<MagBookData>,
    pub import_count: usize,
    pub status: String,
    pub busy: bool,
    pub opt_rtl: bool,
    pub opt_spread: bool,
    pub opt_split_tall: bool,
    pub opt_split_wide: bool,
    pub opt_trim_margins: bool,
    cancel_flag: Arc<AtomicBool>,
    reader: Option<ActiveReader>,
    thumbs: HashMap<String, Option<(u32, u32, Vec<u8>)>>,
    pages: HashMap<(String, u32), DecodedPage>,
    loading_pages: HashMap<(String, u32), bool>,
    missing_pages: HashMap<(String, u32), bool>,
    revision: u64,
    tx: mpsc::Sender<WorkerMsg>,
    rx: mpsc::Receiver<WorkerMsg>,
    pub view: [f32; 3],
}

impl Default for MagBookUi {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            books: Vec::new(),
            import_count: 0,
            status: String::new(),
            busy: false,
            opt_rtl: true,
            opt_spread: true,
            opt_split_tall: true,
            opt_split_wide: false,
            opt_trim_margins: false,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            reader: None,
            thumbs: HashMap::new(),
            pages: HashMap::new(),
            loading_pages: HashMap::new(),
            missing_pages: HashMap::new(),
            revision: 1,
            tx,
            rx,
            view: [0.0; 3],
        }
    }
}

impl MagBookUi {
    pub fn is_reading(&self) -> bool {
        self.reader.is_some()
    }

    pub fn is_busy(&self) -> bool {
        let video_active = matches!(
            &self.reader,
            Some(ActiveReader::Video(v))
                if v.loading || v.player.as_ref().is_some_and(VideoPlayer::is_playing)
        );
        self.busy || !self.loading_pages.is_empty() || video_active
    }

    pub fn refresh(&mut self, game_home: &Path) {
        magbook::ensure_directories(game_home);
        self.books = magbook::list_books(game_home);
        self.import_count = magbook::find_importable_items(game_home).len();
        for book in &self.books {
            if !self.thumbs.contains_key(&book.book_id) {
                let decoded = magbook::read_page_bytes(game_home, &book.book_id, 0)
                    .and_then(|bytes| decode_page_rgba(&bytes, THUMB_MAX_W, THUMB_MAX_H));
                self.thumbs.insert(book.book_id.clone(), decoded);
            }
        }
    }

    pub fn poll(&mut self, game_home: &Path) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                WorkerMsg::Progress(text) => {
                    self.status = text;
                }
                WorkerMsg::Converted { created, message } => {
                    self.busy = false;
                    self.status = message;
                    if created > 0 {
                        self.thumbs.clear();
                    }
                    self.refresh(game_home);
                }
                WorkerMsg::CloudDone(message) => {
                    self.busy = false;
                    self.status = message;
                }
                WorkerMsg::PageLoaded {
                    book_id,
                    page_index,
                    w,
                    h,
                    rgba,
                } => {
                    self.loading_pages.remove(&(book_id.clone(), page_index));
                    self.missing_pages.remove(&(book_id.clone(), page_index));
                    self.revision = self.revision.wrapping_add(1).max(1);
                    if self.pages.len() > 8 {
                        self.pages.clear();
                    }
                    self.pages.insert(
                        (book_id, page_index),
                        DecodedPage {
                            revision: self.revision,
                            w,
                            h,
                            rgba,
                        },
                    );
                }
                WorkerMsg::PageMissing {
                    book_id,
                    page_index,
                } => {
                    self.loading_pages.remove(&(book_id.clone(), page_index));
                    self.missing_pages.insert((book_id, page_index), true);
                }
                WorkerMsg::VideoLoaded { book_id, result } => {
                    if let Some(ActiveReader::Video(v)) = self.reader.as_mut()
                        && v.book.book_id == book_id
                    {
                        v.loading = false;
                        match result {
                            Ok(bundle) => {
                                v.status.clear();
                                v.player = Some(VideoPlayer::start(
                                    bundle,
                                    VIDEO_SLOT_MAX_W,
                                    VIDEO_SLOT_MAX_H,
                                ));
                            }
                            Err(err) => {
                                v.status = err;
                            }
                        }
                    }
                }
                WorkerMsg::CodeLoaded {
                    book_id,
                    language,
                    code,
                } => {
                    if let Some(ActiveReader::Code(c)) = self.reader.as_mut()
                        && c.book.book_id == book_id
                    {
                        c.loading = false;
                        if let Some(src) = code {
                            c.apply_code(language, src);
                        } else if c.raw_code.is_empty() {
                            c.status = "Code not found locally or on Mag Book v2 cloud.".to_owned();
                        }
                    }
                }
            }
        }
        if let Some(ActiveReader::Video(v)) = self.reader.as_mut()
            && let Some(player) = v.player.as_mut()
            && player.advance()
        {
            changed = true;
        }
        changed
    }

    pub fn import_file(&mut self, game_home: &Path) {
        let target = magbook::import_dir(game_home);
        match crate::ha_launcher::documents::begin_into_dir(target) {
            Ok(()) => {
                self.status =
                    "Pick a .pdf, .mp4, .cbz, .zip, code file (.php/.html/.js), or image.".into();
            }
            Err(err) => {
                self.status = err;
            }
        }
    }

    pub fn cancel_operation(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        if self.busy {
            self.status = "Cancelling active operation...".into();
        }
    }

    pub fn create_sample_php_book(&mut self, game_home: &Path, author: &str) {
        match magbook::create_code_book(
            game_home,
            "Interactive PHP Demo",
            author,
            "php",
            code::SAMPLE_LIVE_PHP,
        ) {
            Ok(book) => {
                self.status = format!("Created '{}' — live sandbox ready!", book.title);
                self.refresh(game_home);
                self.open_book(game_home, &book.book_id, author);
                if let Some(ActiveReader::Code(c)) = self.reader.as_mut() {
                    c.run_mode = true;
                    c.run_sandbox();
                }
            }
            Err(err) => {
                self.status = err;
            }
        }
    }

    pub fn convert_import_folder(&mut self, game_home: PathBuf, author: String) {
        if self.busy {
            return;
        }
        let items = magbook::find_importable_items(&game_home);
        if items.is_empty() {
            self.status = format!(
                "Import folder is empty. Tap Import File or place .pdf/.mp4/.cbz/.zip/code/images in {}",
                magbook::import_dir(&game_home).display()
            );
            return;
        }
        self.cancel_flag.store(false, Ordering::Relaxed);
        self.busy = true;
        self.status = format!("Converting {} item(s)...", items.len());
        let tx = self.tx.clone();
        let cancel = Arc::clone(&self.cancel_flag);
        let rtl = self.opt_rtl;
        let spread = self.opt_spread;
        let split_tall = self.opt_split_tall;
        let split_wide = self.opt_split_wide;
        let trim = self.opt_trim_margins;
        std::thread::spawn(move || {
            let mut created = 0usize;
            let mut last_err = None;
            let mut cancelled = false;
            let total_items = items.len();
            for (idx, path) in items.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let title = magbook::derive_default_title(&path);
                let opts = ConversionOptions {
                    title,
                    author: if author.trim().is_empty() {
                        "Player".to_owned()
                    } else {
                        author.clone()
                    },
                    right_to_left: rtl,
                    two_page_spread: spread,
                    auto_split_tall_strips: split_tall,
                    auto_split_double_spreads: split_wide,
                    trim_margins: trim,
                    max_page_height: magbook::DEFAULT_MAX_PAGE_HEIGHT,
                };
                let tx_prog = tx.clone();
                let mut cb = move |_done: usize, _tot: usize, status: &str| {
                    let _ = tx_prog.send(WorkerMsg::Progress(format!(
                        "[{}/{}] {}",
                        idx + 1,
                        total_items,
                        status
                    )));
                };
                match magbook::convert_path_cancellable(
                    &game_home,
                    &path,
                    &opts,
                    Some(cancel.as_ref()),
                    Some(&mut cb),
                ) {
                    Ok(_) => created += 1,
                    Err(err) => {
                        if err == "Cancelled." {
                            cancelled = true;
                            break;
                        }
                        last_err = Some(err);
                    }
                }
            }
            let message = if cancelled {
                if created > 0 {
                    format!("Cancelled after converting {created} book(s).")
                } else {
                    "Cancelled.".to_owned()
                }
            } else if created > 0 {
                format!("Converted {created} book(s) into your Mag Book v2 library!")
            } else {
                last_err.unwrap_or_else(|| "No valid items found in import folder.".into())
            };
            let _ = tx.send(WorkerMsg::Converted { created, message });
        });
    }

    pub fn open_book(&mut self, game_home: &Path, book_id: &str, player_name: &str) {
        let Some(book) = self
            .books
            .iter()
            .find(|b| b.book_id == book_id)
            .cloned()
            .or_else(|| magbook::load_metadata(game_home, book_id))
        else {
            self.status = "Book not found.".into();
            return;
        };
        self.pages.clear();
        self.loading_pages.clear();
        self.missing_pages.clear();

        if book.is_video() {
            let id = book.book_id.clone();
            self.reader = Some(ActiveReader::Video(VideoReaderState {
                book,
                player: None,
                loading: true,
                status: "Loading MP4 video bundle...".to_owned(),
            }));
            let dir = game_home.to_path_buf();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                if !magbook::has_video_bundle(&dir, &id) {
                    let _ = magbook::cloud_download_video_bundle(&dir, &id);
                }
                let path = magbook::video_bundle_file(&dir, &id);
                let result = if path.is_file() {
                    MbvBundle::load(&path)
                } else {
                    Err("Video bundle not found locally or on Mag Book v2 cloud.".to_owned())
                };
                let _ = tx.send(WorkerMsg::VideoLoaded {
                    book_id: id,
                    result,
                });
            });
            return;
        }

        if book.is_code() {
            let id = book.book_id.clone();
            let lang = code::normalize_language(&book.code_language);
            let mut st = Box::new(CodeReaderState {
                book,
                language: lang.clone(),
                raw_code: String::new(),
                lines: Vec::new(),
                loading: false,
                status: String::new(),
                run_mode: false,
                engine: None,
                scroll_line: 0,
                run_scroll: 0.0,
                player_name: if player_name.trim().is_empty() {
                    "Player".to_owned()
                } else {
                    player_name.to_owned()
                },
            });
            if let Some(doc) = magbook::load_code(game_home, &id) {
                st.apply_code(doc.language, doc.code);
            } else {
                st.loading = true;
                let dir = game_home.to_path_buf();
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let fetched = magbook::cloud_fetch_code(&dir, &id);
                    let (flang, fcode) = match fetched {
                        Some(doc) => (doc.language, Some(doc.code)),
                        None => (lang, None),
                    };
                    let _ = tx.send(WorkerMsg::CodeLoaded {
                        book_id: id,
                        language: flang,
                        code: fcode,
                    });
                });
            }
            self.reader = Some(ActiveReader::Code(st));
            return;
        }

        self.reader = Some(ActiveReader::Pages(PageReaderState::open(book)));
        self.prefetch_visible(game_home);
    }

    pub fn close_reader(&mut self, game_home: &Path) {
        self.save_reader_state(game_home);
        self.reader = None;
        self.refresh(game_home);
    }

    fn save_reader_state(&self, game_home: &Path) {
        if let Some(ActiveReader::Pages(r)) = &self.reader {
            let updated =
                r.book
                    .with_reading_state(r.current_page, r.right_to_left, r.two_page_spread);
            let _ = magbook::save_metadata(game_home, &updated);
        }
    }

    pub fn delete_book(&mut self, game_home: &Path, book_id: &str) {
        if self.reader.as_ref().is_some_and(|r| r.book_id() == book_id) {
            self.reader = None;
        }
        if magbook::delete_book(game_home, book_id) {
            self.thumbs.remove(book_id);
            self.status = "Deleted book from library.".into();
        }
        self.refresh(game_home);
    }

    pub fn sync_book_to_cloud(&mut self, game_home: PathBuf, book_id: String) {
        if self.busy {
            return;
        }
        let Some(book) = self
            .books
            .iter()
            .find(|b| b.book_id == book_id)
            .cloned()
            .or_else(|| magbook::load_metadata(&game_home, &book_id))
        else {
            self.status = "Book not found.".into();
            return;
        };
        self.busy = true;
        self.status = format!("Uploading '{}' to Mag Book v2 Cloud...", book.title);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let msg = match magbook::cloud_upload_book(&game_home, &book) {
                Ok(ok) => ok,
                Err(err) => err,
            };
            let _ = tx.send(WorkerMsg::CloudDone(msg));
        });
    }

    pub fn reader_nav(&mut self, game_home: &Path, dir: i8) {
        let changed = if let Some(ActiveReader::Pages(r)) = &mut self.reader {
            match dir {
                -2 => r.go_left_edge(),
                -1 => r.turn_left(),
                1 => r.turn_right(),
                2 => r.go_right_edge(),
                _ => false,
            }
        } else {
            false
        };
        if changed {
            self.save_reader_state(game_home);
            self.prefetch_visible(game_home);
        }
    }

    pub fn reader_toggle_spread(&mut self, game_home: &Path) {
        if let Some(ActiveReader::Pages(r)) = &mut self.reader {
            r.two_page_spread = !r.two_page_spread;
            r.current_page = r.clamp_page(r.current_page);
            r.zoom = 1.0;
        }
        self.save_reader_state(game_home);
        self.prefetch_visible(game_home);
    }

    pub fn reader_toggle_rtl(&mut self, game_home: &Path) {
        if let Some(ActiveReader::Pages(r)) = &mut self.reader {
            r.right_to_left = !r.right_to_left;
        }
        self.save_reader_state(game_home);
        self.prefetch_visible(game_home);
    }

    pub fn reader_toggle_theme(&mut self) {
        if let Some(ActiveReader::Pages(r)) = &mut self.reader {
            r.dark_theme = !r.dark_theme;
        }
    }

    pub fn reader_zoom(&mut self, delta: f32) {
        if let Some(ActiveReader::Pages(r)) = &mut self.reader {
            if delta == 0.0 {
                r.zoom = 1.0;
            } else {
                // Mag Book v2.1.1: up to 500% zoom for crisp small text & footnotes!
                r.zoom = (r.zoom + delta).clamp(1.0, 5.0);
            }
        }
    }

    pub fn video_toggle_play(&mut self) {
        if let Some(ActiveReader::Video(v)) = &mut self.reader
            && let Some(p) = v.player.as_mut()
        {
            p.toggle_play_pause();
        }
    }

    pub fn video_restart(&mut self) {
        if let Some(ActiveReader::Video(v)) = &mut self.reader
            && let Some(p) = v.player.as_mut()
        {
            p.seek_frame(0);
        }
    }

    pub fn video_toggle_loop(&mut self) {
        if let Some(ActiveReader::Video(v)) = &mut self.reader
            && let Some(p) = v.player.as_mut()
        {
            p.toggle_loop();
        }
    }

    pub fn video_seek_ratio(&mut self, ratio: f32) {
        if let Some(ActiveReader::Video(v)) = &mut self.reader
            && let Some(p) = v.player.as_mut()
        {
            p.seek_ratio(ratio);
        }
    }

    pub fn code_toggle_run(&mut self) {
        if let Some(ActiveReader::Code(c)) = &mut self.reader
            && sandbox::is_executable_language(&c.language)
        {
            c.run_mode = !c.run_mode;
            if c.run_mode && c.engine.is_none() {
                c.run_sandbox();
            }
        }
    }

    pub fn code_rerun(&mut self) {
        if let Some(ActiveReader::Code(c)) = &mut self.reader
            && sandbox::is_executable_language(&c.language)
        {
            c.run_mode = true;
            c.run_sandbox();
        }
    }

    pub fn code_scroll(&mut self, delta: i32) {
        if let Some(ActiveReader::Code(c)) = &mut self.reader {
            if c.run_mode {
                c.run_scroll = (c.run_scroll + delta as f32 * 24.0).max(0.0);
            } else {
                let max = c.lines.len().saturating_sub(8);
                let next = (c.scroll_line as isize + delta as isize * 4).clamp(0, max as isize);
                c.scroll_line = next as usize;
            }
        }
    }

    pub fn code_click_dom(&mut self, idx: usize) {
        if let Some(ActiveReader::Code(c)) = &mut self.reader
            && let Some(eng) = c.engine.as_mut()
        {
            eng.trigger_element_click(idx);
        }
    }

    fn prefetch_visible(&mut self, game_home: &Path) {
        let Some(ActiveReader::Pages(r)) = &self.reader else {
            return;
        };
        let book_id = r.book.book_id.clone();
        let total = r.book.page_count;
        let mut to_load = r.visible_pages();
        let next_start = r.current_page + r.page_step();
        if next_start < total {
            to_load.push(next_start);
            if r.two_page_spread && next_start + 1 < total {
                to_load.push(next_start + 1);
            }
        }
        for page_index in to_load {
            let key = (book_id.clone(), page_index);
            if self.pages.contains_key(&key)
                || self.loading_pages.contains_key(&key)
                || self.missing_pages.contains_key(&key)
            {
                continue;
            }
            self.loading_pages.insert(key, true);
            let dir = game_home.to_path_buf();
            let id = book_id.clone();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let bytes = magbook::read_page_bytes(&dir, &id, page_index)
                    .or_else(|| magbook::cloud_fetch_page_bytes(&dir, &id, page_index));
                if let Some((w, h, rgba)) =
                    bytes.and_then(|b| decode_page_rgba(&b, PAGE_SLOT_MAX_W, PAGE_SLOT_MAX_H))
                {
                    let _ = tx.send(WorkerMsg::PageLoaded {
                        book_id: id,
                        page_index,
                        w,
                        h,
                        rgba,
                    });
                } else {
                    let _ = tx.send(WorkerMsg::PageMissing {
                        book_id: id,
                        page_index,
                    });
                }
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        targets: &mut Vec<([f32; 4], Action)>,
        list_targets: &mut Vec<([f32; 4], Action)>,
        game_home: &Path,
        scroll: f32,
        x: f32,
        w: f32,
        top_y: f32,
    ) {
        match &self.reader {
            Some(ActiveReader::Pages(_)) => {
                self.prefetch_visible(game_home);
                self.draw_page_reader(ui, targets, x, w, top_y);
            }
            Some(ActiveReader::Video(_)) => {
                self.draw_video_player(ui, targets, x, w, top_y);
            }
            Some(ActiveReader::Code(_)) => {
                self.draw_code_reader(ui, targets, x, w, top_y);
            }
            None => {
                self.draw_library(ui, targets, list_targets, scroll, x, w, top_y);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_library(
        &mut self,
        ui: &mut Ui,
        targets: &mut Vec<([f32; 4], Action)>,
        list_targets: &mut Vec<([f32; 4], Action)>,
        scroll: f32,
        x: f32,
        w: f32,
        top_y: f32,
    ) {
        let theme = active_theme();
        ui.text(
            Face::SemiBold,
            19.0,
            x,
            top_y,
            theme.text_primary,
            "Mag Book v2",
        );
        ui.text_clipped(
            Face::Regular,
            12.0,
            x,
            top_y + 24.0,
            w,
            theme.text_muted,
            "HD 2400px PDFs, .cbz/.zip manga, MP4 video books & live PHP/HTML/JS code books",
        );

        // Top action bar: Import File | Convert (or Cancel) | PHP Demo | Refresh
        let bar_y = top_y + 48.0;
        let btn_h = 34.0;
        let gap = 6.0;
        let import_w = (w * 0.27).clamp(92.0, 146.0);
        let conv_w = (w * 0.30).clamp(100.0, 168.0);
        let demo_w = (w * 0.23).clamp(80.0, 124.0);
        let ref_w = (w - import_w - conv_w - demo_w - gap * 3.0).max(58.0);

        button_rounded(
            ui,
            targets,
            [x, bar_y, import_w, btn_h],
            "Import File",
            Action::MagBookImportFile,
            true,
            10.0,
        );
        let conv_x = x + import_w + gap;
        if self.busy {
            ui.rounded(
                conv_x,
                bar_y,
                conv_w,
                btn_h,
                10.0,
                color::with_alpha(theme.danger, 0.28),
            );
            ui.border(conv_x, bar_y, conv_w, btn_h, 10.0, theme.danger);
            let txt = ui.fit_text(Face::Medium, 12.0, "Cancel Job", conv_w - 12.0);
            let tw = ui.measure(Face::Medium, 12.0, &txt);
            ui.text(
                Face::Medium,
                12.0,
                conv_x + (conv_w - tw) * 0.5,
                bar_y + 9.0,
                theme.text_primary,
                &txt,
            );
            targets.push(([conv_x, bar_y, conv_w, btn_h], Action::MagBookCancel));
        } else {
            let conv_label = if self.import_count > 0 {
                format!("Convert ({})", self.import_count)
            } else {
                "Convert Folder".to_owned()
            };
            button_rounded(
                ui,
                targets,
                [conv_x, bar_y, conv_w, btn_h],
                &conv_label,
                Action::MagBookConvertImport,
                self.import_count > 0,
                10.0,
            );
        }
        let demo_x = conv_x + conv_w + gap;
        button_rounded(
            ui,
            targets,
            [demo_x, bar_y, demo_w, btn_h],
            "PHP Demo",
            Action::MagBookCreateDemo,
            false,
            10.0,
        );
        button_rounded(
            ui,
            targets,
            [demo_x + demo_w + gap, bar_y, ref_w, btn_h],
            "Refresh",
            Action::MagBookRefresh,
            false,
            10.0,
        );

        // Conversion options pill strip
        let opt_y = bar_y + btn_h + 10.0;
        let opt_h = 28.0;
        let pills: [(&str, bool, Action); 5] = [
            (
                if self.opt_rtl {
                    "RTL Manga"
                } else {
                    "LTR Comic"
                },
                self.opt_rtl,
                Action::MagBookOptRtl,
            ),
            (
                if self.opt_spread { "2-Page" } else { "1-Page" },
                self.opt_spread,
                Action::MagBookOptSpread,
            ),
            ("Webtoon Split", self.opt_split_tall, Action::MagBookOptTall),
            ("Split Spreads", self.opt_split_wide, Action::MagBookOptWide),
            (
                "Trim Margins",
                self.opt_trim_margins,
                Action::MagBookOptTrim,
            ),
        ];
        let pill_gap = 6.0;
        let pill_w = ((w - pill_gap * 4.0) / 5.0).max(54.0);
        for (i, (label, on, action)) in pills.into_iter().enumerate() {
            let px = x + i as f32 * (pill_w + pill_gap);
            let bg = if on {
                color::with_alpha(theme.accent, 0.25)
            } else {
                theme.surface_dim
            };
            let border = if on { theme.accent } else { theme.border };
            ui.rounded(px, opt_y, pill_w, opt_h, 8.0, bg);
            ui.border(px, opt_y, pill_w, opt_h, 8.0, border);
            let txt = ui.fit_text(Face::Medium, 11.0, label, pill_w - 10.0);
            let tw = ui.measure(Face::Medium, 11.0, &txt);
            ui.text(
                Face::Medium,
                11.0,
                px + (pill_w - tw) * 0.5,
                opt_y + 7.0,
                if on {
                    theme.text_primary
                } else {
                    theme.text_muted
                },
                &txt,
            );
            targets.push(([px, opt_y, pill_w, opt_h], action));
        }

        // Status banner
        let status_y = opt_y + opt_h + 8.0;
        let status_text = if !self.status.is_empty() {
            self.status.as_str()
        } else if self.import_count > 0 {
            "Files ready in mangabook/import/ — tap Convert to build Mag Book v2 books."
        } else {
            "In-game: /magbook, /magbook code, /magbook cancel, or right-click a Mag Book."
        };
        ui.text_clipped(
            Face::Regular,
            11.5,
            x,
            status_y,
            w,
            if self.busy {
                theme.accent
            } else {
                theme.text_muted
            },
            status_text,
        );

        // Library list
        let list_top = status_y + 22.0;
        let list_bottom = (ui.h - 14.0).max(list_top + 60.0);
        let card_h = 84.0;
        let step_y = card_h + 8.0;
        let total_h = self.books.len() as f32 * step_y;
        let max_scroll = (total_h - (list_bottom - list_top)).max(0.0);
        let scroll = scroll.clamp(0.0, max_scroll);
        self.view = [list_top, list_bottom, max_scroll];

        if self.books.is_empty() {
            let empty_h = 96.0;
            ui.rounded(x, list_top, w, empty_h, 14.0, theme.surface_dim);
            ui.border(x, list_top, w, empty_h, 14.0, theme.border);
            ui.text(
                Face::SemiBold,
                14.0,
                x + 16.0,
                list_top + 20.0,
                theme.text_primary,
                "Your Mag Book v2 library is empty",
            );
            ui.text_clipped(
                Face::Regular,
                12.0,
                x + 16.0,
                list_top + 44.0,
                w - 32.0,
                theme.text_muted,
                "Tap Import File for .pdf/.mp4/.cbz/.zip/code/images, or tap PHP Demo to test live code!",
            );
            return;
        }

        ui.set_clip(Some([
            x - 2.0,
            list_top,
            w + 4.0,
            (list_bottom - list_top).max(1.0),
        ]));
        for (i, book) in self.books.iter().enumerate() {
            let cy = list_top + i as f32 * step_y - scroll;
            if cy + card_h < list_top || cy > list_bottom {
                continue;
            }
            ui.rounded(x, cy, w, card_h, 14.0, theme.surface_dim);
            ui.border(x, cy, w, card_h, 14.0, theme.border);

            // Cover thumbnail or type badge tile
            let tx = x + 10.0;
            let ty = cy + 8.0;
            let tw = 48.0;
            let th = 68.0;
            let tile_bg = if book.is_video() {
                rgba(28, 48, 86, 255)
            } else if book.is_code() {
                rgba(22, 42, 34, 255)
            } else {
                theme.surface
            };
            ui.rounded(tx, ty, tw, th, 8.0, tile_bg);
            if let Some(Some((iw, ih, rgba_px))) = self.thumbs.get(&book.book_id) {
                let key = format!("mb_thumb_{}", book.book_id);
                let _ = ui.image(&key, *iw, *ih, rgba_px, tx, ty, tw, th);
            } else {
                let badge = if book.is_video() {
                    "MP4"
                } else if book.is_code() {
                    "CODE"
                } else {
                    "BOOK"
                };
                let bw = ui.measure(Face::SemiBold, 11.0, badge);
                ui.text(
                    Face::SemiBold,
                    11.0,
                    tx + (tw - bw) * 0.5,
                    ty + 26.0,
                    theme.text_primary,
                    badge,
                );
            }

            // Action buttons on right
            let del_w = 54.0;
            let cloud_w = 60.0;
            let read_w = 64.0;
            let bh = 32.0;
            let by = cy + (card_h - bh) * 0.5;
            let del_x = x + w - 10.0 - del_w;
            let cloud_x = del_x - 6.0 - cloud_w;
            let read_x = cloud_x - 6.0 - read_w;

            let info_x = tx + tw + 12.0;
            let info_w = (read_x - info_x - 10.0).max(60.0);
            ui.text_clipped(
                Face::SemiBold,
                14.5,
                info_x,
                cy + 14.0,
                info_w,
                theme.text_primary,
                &book.title,
            );
            let meta = if book.is_video() {
                format!("{} · MP4 Video Book", book.author)
            } else if book.is_code() {
                let lang = if book.code_language.is_empty() {
                    "PHP".to_owned()
                } else {
                    book.code_language.to_ascii_uppercase()
                };
                format!("{} · Code Book ({lang})", book.author)
            } else {
                format!(
                    "{} · {} page(s) · {}",
                    book.author,
                    book.page_count,
                    if book.right_to_left { "RTL" } else { "LTR" }
                )
            };
            ui.text_clipped(
                Face::Regular,
                11.5,
                info_x,
                cy + 36.0,
                info_w,
                theme.text_muted,
                &meta,
            );
            let progress_line = if book.is_video() {
                "24 FPS MBV2 Stream".to_owned()
            } else if book.is_code() {
                if sandbox::is_executable_language(&book.code_language) {
                    "Syntax Highlight + Live Sandbox".to_owned()
                } else {
                    "Syntax Highlighted Code".to_owned()
                }
            } else {
                format!(
                    "Page {}/{} · {}",
                    (book.current_page + 1).min(book.page_count),
                    book.page_count,
                    if book.two_page_spread {
                        "2-Page"
                    } else {
                        "1-Page"
                    }
                )
            };
            ui.text_clipped(
                Face::Regular,
                11.0,
                info_x,
                cy + 55.0,
                info_w,
                theme.text_muted,
                &progress_line,
            );

            let open_lbl = if book.is_video() {
                "Play"
            } else if book.is_code() {
                "Open"
            } else {
                "Read"
            };
            button_rounded(
                ui,
                list_targets,
                [read_x, by, read_w, bh],
                open_lbl,
                Action::MagBookRead(i),
                true,
                9.0,
            );
            button_rounded(
                ui,
                list_targets,
                [cloud_x, by, cloud_w, bh],
                "Cloud",
                Action::MagBookCloudSync(i),
                false,
                9.0,
            );
            ui.rounded(
                del_x,
                by,
                del_w,
                bh,
                9.0,
                color::with_alpha(theme.danger, 0.22),
            );
            ui.border(
                del_x,
                by,
                del_w,
                bh,
                9.0,
                color::with_alpha(theme.danger, 0.6),
            );
            let dtw = ui.measure(Face::Medium, 12.0, "Del");
            ui.text(
                Face::Medium,
                12.0,
                del_x + (del_w - dtw) * 0.5,
                by + 8.0,
                theme.text_primary,
                "Del",
            );
            list_targets.push(([del_x, by, del_w, bh], Action::MagBookDelete(i)));
        }
        ui.set_clip(None);
    }

    fn draw_page_reader(
        &mut self,
        ui: &mut Ui,
        targets: &mut Vec<([f32; 4], Action)>,
        x: f32,
        w: f32,
        top_y: f32,
    ) {
        let Some(ActiveReader::Pages(reader)) = &self.reader else {
            return;
        };
        let theme = active_theme();
        let bottom_y = (ui.h - 10.0).max(top_y + 180.0);
        let header_h = 36.0;
        let footer_h = 40.0;

        button_rounded(
            ui,
            targets,
            [x, top_y, 76.0, 30.0],
            "< Back",
            Action::MagBookCloseReader,
            false,
            9.0,
        );
        let spread_lbl = if reader.two_page_spread {
            "2-Page"
        } else {
            "1-Page"
        };
        let dir_lbl = if reader.right_to_left { "RTL" } else { "LTR" };
        let th_lbl = if reader.dark_theme { "Dark" } else { "Book" };
        let right_w = 56.0;
        let spread_x = x + w - right_w;
        let dir_x = spread_x - 6.0 - 44.0;
        let th_x = dir_x - 6.0 - 50.0;

        button_rounded(
            ui,
            targets,
            [th_x, top_y, 50.0, 30.0],
            th_lbl,
            Action::MagBookReaderTheme,
            false,
            9.0,
        );
        button_rounded(
            ui,
            targets,
            [dir_x, top_y, 44.0, 30.0],
            dir_lbl,
            Action::MagBookReaderRtl,
            false,
            9.0,
        );
        button_rounded(
            ui,
            targets,
            [spread_x, top_y, right_w, 30.0],
            spread_lbl,
            Action::MagBookReaderSpread,
            false,
            9.0,
        );

        let title_x = x + 84.0;
        let title_w = (th_x - title_x - 8.0).max(60.0);
        let page_str = if reader.two_page_spread && reader.current_page + 1 < reader.book.page_count
        {
            format!(
                "{} · {}-{}/{}",
                reader.book.title,
                reader.current_page + 1,
                reader.current_page + 2,
                reader.book.page_count
            )
        } else {
            format!(
                "{} · {}/{}",
                reader.book.title,
                reader.current_page + 1,
                reader.book.page_count
            )
        };
        ui.text_clipped(
            Face::SemiBold,
            13.5,
            title_x,
            top_y + 6.0,
            title_w,
            theme.text_primary,
            &page_str,
        );

        let vp_y = top_y + header_h;
        let vp_h = (bottom_y - footer_h - vp_y - 6.0).max(120.0);
        let vp_bg = if reader.dark_theme {
            rgba(14, 15, 20, 255)
        } else {
            rgba(232, 218, 190, 255)
        };
        ui.rounded(x, vp_y, w, vp_h, 12.0, vp_bg);
        ui.border(x, vp_y, w, vp_h, 12.0, theme.border);

        let half_w = w * 0.5;
        targets.push(([x, vp_y, half_w, vp_h], Action::MagBookReaderNav(-1)));
        targets.push((
            [x + half_w, vp_y, half_w, vp_h],
            Action::MagBookReaderNav(1),
        ));

        let visible = reader.visible_pages();
        let book_id = reader.book.book_id.clone();
        let zoom = reader.zoom;
        let dark = reader.dark_theme;
        let pad = 10.0;
        let inner_w = (w - pad * 2.0).max(40.0);
        let inner_h = (vp_h - pad * 2.0).max(40.0);

        ui.set_clip(Some([x + 2.0, vp_y + 2.0, w - 4.0, vp_h - 4.0]));
        if visible.len() == 2 {
            let gutter = 6.0;
            let slot_w = (inner_w - gutter) * 0.5;
            if !dark {
                ui.rounded(
                    x + w * 0.5 - 2.0,
                    vp_y + pad,
                    4.0,
                    inner_h,
                    2.0,
                    rgba(110, 92, 65, 90),
                );
            }
            for (slot_idx, page_index) in visible.into_iter().enumerate() {
                let sx = x + pad + slot_idx as f32 * (slot_w + gutter);
                self.draw_page_in_box(
                    ui,
                    &book_id,
                    page_index,
                    if slot_idx == 0 {
                        "magbook_p0"
                    } else {
                        "magbook_p1"
                    },
                    [sx, vp_y + pad, slot_w, inner_h],
                    zoom,
                    dark,
                );
            }
        } else if let Some(&page_index) = visible.first() {
            self.draw_page_in_box(
                ui,
                &book_id,
                page_index,
                "magbook_p0",
                [x + pad, vp_y + pad, inner_w, inner_h],
                zoom,
                dark,
            );
        }
        ui.set_clip(None);

        // Footer controls: |<  <  >  >|   and   -  100%..500%  +
        let fy = bottom_y - footer_h + 4.0;
        let nav_w = 40.0;
        let nav_gap = 6.0;
        let nav_total = nav_w * 4.0 + nav_gap * 3.0;
        let nav_x = (x + (w - nav_total) * 0.5 - 48.0).max(x);
        button_rounded(
            ui,
            targets,
            [nav_x, fy, nav_w, 32.0],
            "|<",
            Action::MagBookReaderNav(-2),
            false,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [nav_x + (nav_w + nav_gap), fy, nav_w, 32.0],
            "<",
            Action::MagBookReaderNav(-1),
            true,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [nav_x + (nav_w + nav_gap) * 2.0, fy, nav_w, 32.0],
            ">",
            Action::MagBookReaderNav(1),
            true,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [nav_x + (nav_w + nav_gap) * 3.0, fy, nav_w, 32.0],
            ">|",
            Action::MagBookReaderNav(2),
            false,
            8.0,
        );

        let z_plus_x = x + w - 32.0;
        let z_pct_x = z_plus_x - 54.0;
        let z_minus_x = z_pct_x - 36.0;
        let zoom_lbl = format!("{}%", (zoom * 100.0).round() as i32);
        button_rounded(
            ui,
            targets,
            [z_minus_x, fy, 32.0, 32.0],
            "-",
            Action::MagBookReaderZoom(-50),
            false,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [z_pct_x, fy, 50.0, 32.0],
            &zoom_lbl,
            Action::MagBookReaderZoom(0),
            false,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [z_plus_x, fy, 32.0, 32.0],
            "+",
            Action::MagBookReaderZoom(50),
            false,
            8.0,
        );
        self.view = [0.0; 3];
    }

    fn draw_video_player(
        &mut self,
        ui: &mut Ui,
        targets: &mut Vec<([f32; 4], Action)>,
        x: f32,
        w: f32,
        top_y: f32,
    ) {
        let Some(ActiveReader::Video(video)) = &self.reader else {
            return;
        };
        let theme = active_theme();
        let bottom_y = (ui.h - 10.0).max(top_y + 180.0);
        let header_h = 36.0;
        let footer_h = 58.0;

        button_rounded(
            ui,
            targets,
            [x, top_y, 76.0, 30.0],
            "< Back",
            Action::MagBookCloseReader,
            false,
            9.0,
        );

        let badge = video.player.as_ref().map(|p| {
            let (vw, vh) = p.video_dims();
            format!("{} FPS · {vw}x{vh}", p.fps())
        });
        let title = format!("[MP4] {}", video.book.title);
        let badge_w = badge
            .as_deref()
            .map(|b| ui.measure(Face::Regular, 11.0, b) + 12.0)
            .unwrap_or(0.0);
        ui.text_clipped(
            Face::SemiBold,
            13.5,
            x + 84.0,
            top_y + 6.0,
            (w - 92.0 - badge_w).max(60.0),
            theme.text_primary,
            &title,
        );
        if let Some(b) = &badge {
            ui.text(
                Face::Regular,
                11.0,
                x + w - badge_w + 6.0,
                top_y + 9.0,
                theme.text_muted,
                b,
            );
        }

        // Video viewport
        let vp_y = top_y + header_h;
        let vp_h = (bottom_y - footer_h - vp_y - 6.0).max(120.0);
        ui.rounded(x, vp_y, w, vp_h, 12.0, rgba(10, 12, 18, 255));
        ui.border(x, vp_y, w, vp_h, 12.0, theme.border);
        targets.push(([x, vp_y, w, vp_h], Action::MagBookVideoTogglePlay));

        if let Some(player) = &video.player
            && let Some(frame) = &player.last_frame
        {
            let pad = 8.0;
            let iw = (w - pad * 2.0).max(40.0);
            let ih = (vp_h - pad * 2.0).max(40.0);
            let scale = (iw / frame.w as f32).min(ih / frame.h as f32);
            let dw = frame.w as f32 * scale;
            let dh = frame.h as f32 * scale;
            let dx = x + (w - dw) * 0.5;
            let dy = vp_y + (vp_h - dh) * 0.5;
            let _ = ui.image_slot(
                "magbook_video",
                VIDEO_SLOT_MAX_W,
                VIDEO_SLOT_MAX_H,
                frame.revision,
                frame.w,
                frame.h,
                &frame.rgba,
                dx,
                dy,
                dw,
                dh,
            );
        } else {
            let msg = if video.status.is_empty() {
                "Loading video..."
            } else {
                video.status.as_str()
            };
            let tw = ui.measure(Face::Medium, 13.0, msg);
            ui.text(
                Face::Medium,
                13.0,
                x + (w - tw) * 0.5,
                vp_y + vp_h * 0.5 - 8.0,
                theme.text_muted,
                msg,
            );
        }

        // Footer: Seekbar + Play/Pause | Restart | Loop | Timecode
        let seek_y = bottom_y - footer_h + 2.0;
        let time_lbl = video
            .player
            .as_ref()
            .map(VideoPlayer::time_label)
            .unwrap_or_else(|| "00:00 / 00:00".to_owned());
        let time_w = 88.0;
        let seek_w = (w - time_w - 10.0).max(80.0);
        let seek_h = 10.0;
        ui.rounded(x, seek_y + 4.0, seek_w, seek_h, 5.0, rgba(37, 45, 61, 255));
        let ratio = video
            .player
            .as_ref()
            .map(VideoPlayer::progress_ratio)
            .unwrap_or(0.0);
        ui.rounded(
            x,
            seek_y + 4.0,
            (seek_w * ratio).max(4.0),
            seek_h,
            5.0,
            rgba(76, 168, 255, 255),
        );
        // 20 clickable seek segments across seekbar
        let segs = 20usize;
        let seg_w = seek_w / segs as f32;
        for s in 0..segs {
            let pct = ((s * 100) / (segs - 1)) as u8;
            targets.push((
                [x + s as f32 * seg_w, seek_y, seg_w, 18.0],
                Action::MagBookVideoSeekPct(pct),
            ));
        }
        ui.text(
            Face::Medium,
            11.5,
            x + seek_w + 10.0,
            seek_y + 1.0,
            theme.text_primary,
            &time_lbl,
        );

        let btn_y = seek_y + 22.0;
        let playing = video.player.as_ref().is_some_and(VideoPlayer::is_playing);
        let looping = video.player.as_ref().is_some_and(VideoPlayer::is_looping);
        button_rounded(
            ui,
            targets,
            [x, btn_y, 76.0, 32.0],
            if playing { "Pause" } else { "Play" },
            Action::MagBookVideoTogglePlay,
            true,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [x + 82.0, btn_y, 78.0, 32.0],
            "Restart",
            Action::MagBookVideoRestart,
            false,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [x + 166.0, btn_y, 88.0, 32.0],
            if looping { "Loop: ON" } else { "Loop: OFF" },
            Action::MagBookVideoToggleLoop,
            false,
            8.0,
        );
        self.view = [0.0; 3];
    }

    fn draw_code_reader(
        &mut self,
        ui: &mut Ui,
        targets: &mut Vec<([f32; 4], Action)>,
        x: f32,
        w: f32,
        top_y: f32,
    ) {
        let Some(ActiveReader::Code(code_state)) = &self.reader else {
            return;
        };
        let theme = active_theme();
        let bottom_y = (ui.h - 10.0).max(top_y + 180.0);
        let header_h = 36.0;
        let footer_h = 40.0;
        let executable = sandbox::is_executable_language(&code_state.language);

        button_rounded(
            ui,
            targets,
            [x, top_y, 76.0, 30.0],
            "< Back",
            Action::MagBookCloseReader,
            false,
            9.0,
        );

        let mut right_edge = x + w;
        if executable {
            if code_state.run_mode {
                let rr_w = 68.0;
                right_edge -= rr_w;
                button_rounded(
                    ui,
                    targets,
                    [right_edge, top_y, rr_w, 30.0],
                    "Re-run",
                    Action::MagBookCodeRerun,
                    false,
                    9.0,
                );
                right_edge -= 6.0;
            }
            let run_w = 88.0;
            right_edge -= run_w;
            button_rounded(
                ui,
                targets,
                [right_edge, top_y, run_w, 30.0],
                if code_state.run_mode {
                    "View Code"
                } else {
                    "Run Live"
                },
                Action::MagBookCodeToggleRun,
                !code_state.run_mode,
                9.0,
            );
            right_edge -= 8.0;
        }

        let tag = if code_state.run_mode {
            format!("[LIVE {}] ", code_state.language.to_ascii_uppercase())
        } else {
            format!("[{}] ", code_state.language.to_ascii_uppercase())
        };
        let header_title = format!("{tag}{}", code_state.book.title);
        ui.text_clipped(
            Face::SemiBold,
            13.5,
            x + 84.0,
            top_y + 6.0,
            (right_edge - (x + 84.0)).max(50.0),
            if code_state.run_mode {
                rgba(126, 231, 135, 255)
            } else {
                theme.text_primary
            },
            &header_title,
        );

        let vp_y = top_y + header_h;
        let vp_h = (bottom_y - footer_h - vp_y - 6.0).max(120.0);
        let border_col = if code_state.run_mode {
            rgba(63, 185, 80, 255)
        } else {
            rgba(48, 54, 61, 255)
        };

        if code_state.run_mode {
            let bg = code_state
                .engine
                .as_ref()
                .filter(|e| e.has_html_view)
                .map(|e| argb_to_u32_rgba(e.body_bg_color))
                .unwrap_or_else(|| rgba(11, 15, 23, 255));
            ui.rounded(x, vp_y, w, vp_h, 12.0, bg);
            ui.border(x, vp_y, w, vp_h, 12.0, border_col);

            ui.set_clip(Some([x + 4.0, vp_y + 4.0, w - 8.0, vp_h - 8.0]));
            if let Some(eng) = &code_state.engine {
                let mut cy = vp_y + 10.0 - code_state.run_scroll;
                let pad_x = x + 14.0;
                let cw = (w - 28.0).max(60.0);

                if !eng.last_alert.is_empty() {
                    ui.rounded(pad_x, cy, cw, 24.0, 6.0, rgba(59, 46, 18, 255));
                    ui.border(pad_x, cy, cw, 24.0, 6.0, rgba(210, 153, 34, 255));
                    let al = format!("Alert: {}", eng.last_alert);
                    ui.text_clipped(
                        Face::Medium,
                        12.0,
                        pad_x + 8.0,
                        cy + 5.0,
                        cw - 16.0,
                        rgba(255, 224, 136, 255),
                        &al,
                    );
                    cy += 30.0;
                }

                if eng.has_html_view {
                    for (idx, el) in eng.elements.iter().enumerate() {
                        cy = draw_dom_element_launcher(
                            ui,
                            targets,
                            idx,
                            el,
                            eng.body_text_color,
                            pad_x,
                            cy,
                            cw,
                            vp_y,
                            vp_y + vp_h,
                        );
                    }
                    if !eng.console_logs().is_empty() || !eng.errors.is_empty() {
                        cy += 6.0;
                        ui.rounded(pad_x, cy, cw, 1.0, 0.0, rgba(48, 54, 61, 255));
                        cy += 6.0;
                        ui.text(
                            Face::SemiBold,
                            11.0,
                            pad_x,
                            cy,
                            rgba(139, 148, 158, 255),
                            "Console:",
                        );
                        cy += 15.0;
                        for err in &eng.errors {
                            let line = format!("! {err}");
                            ui.text_clipped(
                                Face::Regular,
                                11.0,
                                pad_x,
                                cy,
                                cw,
                                rgba(255, 123, 114, 255),
                                &line,
                            );
                            cy += 14.0;
                        }
                        for log in eng.console_logs().iter().rev().take(5).rev() {
                            let col = match log.level.as_str() {
                                "error" => rgba(255, 123, 114, 255),
                                "warn" => rgba(242, 204, 96, 255),
                                _ => rgba(121, 192, 255, 255),
                            };
                            let line = format!("> {}", log.text);
                            ui.text_clipped(Face::Regular, 11.0, pad_x, cy, cw, col, &line);
                            cy += 14.0;
                        }
                    }
                } else {
                    for line in &eng.plain_output_lines {
                        ui.text_clipped(
                            Face::Regular,
                            12.0,
                            pad_x,
                            cy,
                            cw,
                            rgba(230, 237, 243, 255),
                            line,
                        );
                        cy += 16.0;
                    }
                    for log in eng.console_logs() {
                        let col = match log.level.as_str() {
                            "error" => rgba(255, 123, 114, 255),
                            "warn" => rgba(242, 204, 96, 255),
                            "alert" => rgba(255, 211, 61, 255),
                            _ => rgba(121, 192, 255, 255),
                        };
                        let line = format!("> {}", log.text);
                        ui.text_clipped(Face::Regular, 12.0, pad_x, cy, cw, col, &line);
                        cy += 16.0;
                    }
                    for err in &eng.errors {
                        let line = format!("ERROR: {err}");
                        ui.text_clipped(
                            Face::Regular,
                            12.0,
                            pad_x,
                            cy,
                            cw,
                            rgba(255, 123, 114, 255),
                            &line,
                        );
                        cy += 16.0;
                    }
                }
            }
            ui.set_clip(None);
        } else {
            // Dark IDE Syntax-Highlighted Code View
            ui.rounded(x, vp_y, w, vp_h, 12.0, rgba(13, 17, 23, 255));
            ui.border(x, vp_y, w, vp_h, 12.0, border_col);
            let gutter_w = 38.0;
            ui.rounded(
                x + 1.0,
                vp_y + 1.0,
                gutter_w,
                vp_h - 2.0,
                10.0,
                rgba(19, 24, 32, 255),
            );

            if code_state.loading && code_state.lines.is_empty() {
                let msg = "Loading code from Mag Book v2 cloud...";
                let tw = ui.measure(Face::Medium, 12.5, msg);
                ui.text(
                    Face::Medium,
                    12.5,
                    x + (w - tw) * 0.5,
                    vp_y + vp_h * 0.5 - 8.0,
                    rgba(139, 148, 158, 255),
                    msg,
                );
            } else {
                let line_h = 16.0;
                let visible = ((vp_h - 16.0) / line_h).floor().max(1.0) as usize;
                let max_x = x + w - 10.0;
                ui.set_clip(Some([x + 2.0, vp_y + 4.0, w - 4.0, vp_h - 8.0]));
                let mut ly = vp_y + 8.0;
                for idx in code_state.scroll_line
                    ..(code_state.scroll_line + visible).min(code_state.lines.len())
                {
                    let num = format!("{}", idx + 1);
                    let nw = ui.measure(Face::Regular, 11.0, &num);
                    ui.text(
                        Face::Regular,
                        11.0,
                        x + gutter_w - nw - 6.0,
                        ly + 1.0,
                        rgba(110, 118, 129, 255),
                        &num,
                    );
                    let toks = tokenize_line(&code_state.lines[idx], &code_state.language);
                    let mut cx = x + gutter_w + 8.0;
                    for tok in toks {
                        if cx >= max_x {
                            break;
                        }
                        let col = argb_to_u32_rgba(tok.dark_color);
                        let fitted = ui.fit_text(Face::Regular, 11.5, &tok.text, max_x - cx);
                        if !fitted.is_empty() {
                            let tw = ui.measure(Face::Regular, 11.5, &fitted);
                            ui.text(Face::Regular, 11.5, cx, ly, col, &fitted);
                            cx += tw;
                        }
                    }
                    ly += line_h;
                }
                ui.set_clip(None);
            }
        }

        // Footer: Scroll Up / Down + status
        let fy = bottom_y - footer_h + 4.0;
        button_rounded(
            ui,
            targets,
            [x, fy, 74.0, 32.0],
            "Scroll Up",
            Action::MagBookCodeScroll(-1),
            false,
            8.0,
        );
        button_rounded(
            ui,
            targets,
            [x + 80.0, fy, 84.0, 32.0],
            "Scroll Dn",
            Action::MagBookCodeScroll(1),
            false,
            8.0,
        );
        let info = if !code_state.status.is_empty() {
            code_state.status.clone()
        } else if code_state.run_mode {
            "Sandbox Active · Tap buttons to interact".to_owned()
        } else {
            format!("{} line(s)", code_state.lines.len())
        };
        ui.text_clipped(
            Face::Regular,
            11.5,
            x + 174.0,
            fy + 9.0,
            (w - 178.0).max(40.0),
            theme.text_muted,
            &info,
        );
        self.view = [0.0; 3];
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_page_in_box(
        &self,
        ui: &mut Ui,
        book_id: &str,
        page_index: u32,
        slot_key: &str,
        box_rect: [f32; 4],
        zoom: f32,
        dark: bool,
    ) {
        let [bx, by, bw, bh] = box_rect;
        let key = (book_id.to_owned(), page_index);
        if let Some(page) = self.pages.get(&key) {
            let scale = (bw / page.w as f32).min(bh / page.h as f32) * zoom;
            let dw = page.w as f32 * scale;
            let dh = page.h as f32 * scale;
            let dx = bx + (bw - dw) * 0.5;
            let dy = by + (bh - dh) * 0.5;
            let _ = ui.image_slot(
                slot_key,
                PAGE_SLOT_MAX_W,
                PAGE_SLOT_MAX_H,
                page.revision,
                page.w,
                page.h,
                &page.rgba,
                dx,
                dy,
                dw,
                dh,
            );
        } else {
            let msg = if self.missing_pages.contains_key(&key) {
                "Page not available"
            } else {
                "Loading page..."
            };
            let fg = if dark {
                rgba(200, 204, 214, 255)
            } else {
                rgba(60, 48, 34, 255)
            };
            let tw = ui.measure(Face::Medium, 12.5, msg);
            ui.text(
                Face::Medium,
                12.5,
                bx + (bw - tw) * 0.5,
                by + bh * 0.5 - 8.0,
                fg,
                msg,
            );
        }
    }
}

fn argb_to_u32_rgba(argb: u32) -> u32 {
    let [r, g, b, a] = argb_to_rgba_f32(argb);
    rgba(
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
        (a * 255.0).round() as u8,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_dom_element_launcher(
    ui: &mut Ui,
    targets: &mut Vec<([f32; 4], Action)>,
    idx: usize,
    el: &sandbox::DomElement,
    body_fg: u32,
    x: f32,
    y: f32,
    max_w: f32,
    clip_top: f32,
    clip_bottom: f32,
) -> f32 {
    if el.kind == BlockKind::Rule {
        if y + 6.0 >= clip_top && y <= clip_bottom {
            ui.rounded(x, y + 4.0, max_w, 1.5, 0.0, rgba(61, 72, 92, 255));
        }
        return y + 12.0;
    }

    let custom_fg = el.get_style("color").and_then(sandbox::parse_color);
    let custom_bg = el
        .get_style("background-color")
        .or_else(|| el.get_style("background"))
        .and_then(sandbox::parse_color);

    if el.kind == BlockKind::Button {
        let label = if el.text.is_empty() {
            "Button"
        } else {
            el.text.as_str()
        };
        let btn_w = (ui.measure(Face::SemiBold, 12.5, label) + 24.0).clamp(72.0, max_w);
        let btn_h = 28.0;
        let bx = if el.centered {
            x + (max_w - btn_w) * 0.5
        } else {
            x
        };
        let by = y + 2.0;
        if by + btn_h >= clip_top && by <= clip_bottom {
            let bg = custom_bg
                .map(argb_to_u32_rgba)
                .unwrap_or_else(|| rgba(31, 78, 130, 255));
            let fg = custom_fg
                .map(argb_to_u32_rgba)
                .unwrap_or_else(|| rgba(255, 255, 255, 255));
            ui.rounded(bx, by, btn_w, btn_h, 7.0, bg);
            ui.border(bx, by, btn_w, btn_h, 7.0, rgba(56, 139, 253, 255));
            let fitted = ui.fit_text(Face::SemiBold, 12.5, label, btn_w - 12.0);
            let tw = ui.measure(Face::SemiBold, 12.5, &fitted);
            ui.text(
                Face::SemiBold,
                12.5,
                bx + (btn_w - tw) * 0.5,
                by + 6.0,
                fg,
                &fitted,
            );
            targets.push(([bx, by, btn_w, btn_h], Action::MagBookCodeClickDom(idx)));
        }
        return by + btn_h + 6.0;
    }

    if el.kind == BlockKind::Link {
        let label = if el.text.is_empty() {
            el.href.as_str()
        } else {
            el.text.as_str()
        };
        let lw = ui.measure(Face::Medium, 12.5, label).min(max_w);
        let lx = if el.centered {
            x + (max_w - lw) * 0.5
        } else {
            x
        };
        if y + 18.0 >= clip_top && y <= clip_bottom {
            let fg = custom_fg
                .map(argb_to_u32_rgba)
                .unwrap_or_else(|| rgba(88, 166, 255, 255));
            ui.text_clipped(Face::Medium, 12.5, lx, y, max_w, fg, label);
            targets.push((
                [lx, y, lw.max(24.0), 18.0],
                Action::MagBookCodeClickDom(idx),
            ));
        }
        return y + 20.0;
    }

    let (face, size, default_fg) = match el.kind {
        BlockKind::Heading1 => (Face::SemiBold, 17.0, 0xFFFFD33D),
        BlockKind::Heading2 => (Face::SemiBold, 14.5, 0xFF79C0FF),
        BlockKind::Heading3 => (Face::SemiBold, 13.0, 0xFF7EE787),
        BlockKind::CodePre => (Face::Regular, 11.5, 0xFFA5D6FF),
        _ => (
            if el.bold {
                Face::SemiBold
            } else {
                Face::Regular
            },
            12.5,
            body_fg,
        ),
    };
    let fg = argb_to_u32_rgba(custom_fg.unwrap_or(default_fg));
    let pad = if custom_bg.is_some() || el.kind == BlockKind::CodePre {
        6.0
    } else {
        0.0
    };
    let line_step = size + 5.0;
    let lines: Vec<&str> = el.text.split('\n').collect();
    let block_h = lines.len().max(1) as f32 * line_step + pad * 2.0;

    if (custom_bg.is_some() || el.kind == BlockKind::CodePre)
        && y + block_h >= clip_top
        && y <= clip_bottom
    {
        let bg = custom_bg
            .map(argb_to_u32_rgba)
            .unwrap_or_else(|| rgba(22, 27, 34, 255));
        ui.rounded(x, y, max_w, block_h, 6.0, bg);
    }

    let inner_w = (max_w - pad * 2.0).max(40.0);
    let mut cur_y = y + pad;
    for line in lines {
        if cur_y + line_step >= clip_top && cur_y <= clip_bottom {
            let fitted = ui.fit_text(face, size, line, inner_w);
            let tx = if el.centered {
                let tw = ui.measure(face, size, &fitted);
                x + pad + (inner_w - tw).max(0.0) * 0.5
            } else {
                x + pad
            };
            ui.text(face, size, tx, cur_y, fg, &fitted);
        }
        cur_y += line_step;
    }

    y + block_h + 5.0
}
