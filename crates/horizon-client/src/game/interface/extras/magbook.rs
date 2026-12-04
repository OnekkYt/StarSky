//! In-game Mag Book v2.1.1 HD Reader (500% zoom), MP4 (`MBV2`) Video Player,
//! Code Book Viewer + Live PHP/HTML/CSS/JS Sandbox, Library overlay, `/magbook` commands,
//! vanilla Written Book interception, Cloud Backend v2 streaming, and Fabric/Paper v2/v1 wire support.
use super::super::{Game, books::BookScreen, chat::PLAYER_NAME};
use horizon_client::{
    android_control_theme::{Face, Ui, active_theme},
    clipboard::Clipboard,
    hud::{HudBatch, rgba},
    item_data::WrittenBook,
    items::ItemStack,
    magbook::{
        self, ConversionOptions, MagBookData, VanillaVolume,
        code::{self, argb_to_rgba_f32, tokenize_line},
        decode_page_rgba,
        net::{self as mb_net, PageChunkAssembler},
        sandbox::{self, BlockKind, HtmlBookEngine, RuntimeContext},
        video::{MbvBundle, VideoPlayer},
    },
    text::Text,
};
use horizon_protocol::packets::{
    configuration::CustomPayload,
    play::{self, Serverbound as S},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use winit::keyboard::KeyCode;

const PAGE_SLOT_MAX_W: u32 = 460;
const PAGE_SLOT_MAX_H: u32 = 660;
const VIDEO_SLOT_MAX_W: u32 = 512;
const VIDEO_SLOT_MAX_H: u32 = 320;
// Mag Book v2.0.0: generous 2.6s cooldown between ServerboundEditBookPackets so multi-volume books
// never trigger Paper/Spigot/Proxy "Book edited too quickly!".
const BOOK_EDIT_INTERVAL: Duration = Duration::from_millis(2600);
const OFFHAND_PACKET_SLOT: usize = 40;

#[derive(Clone, Debug)]
pub(in crate::game) enum MagBookAction {
    Close,
    BackToLibrary,
    OpenBook(String),
    WriteBook(String),
    CloudSync(String),
    ImportFolder,
    CreateDemoPhp,
    CancelJob,
    Nav(i8),
    ToggleSpread,
    ToggleRtl,
    ToggleTheme,
    Zoom(i32),
    OpenVanilla,
    ScrollLibrary(i32),
    // MP4 Video Player actions
    VideoTogglePlay,
    VideoRestart,
    VideoToggleLoop,
    VideoSeekPct(u8),
    // Code Viewer & Live Sandbox actions
    CodeToggleRun,
    CodeRerun,
    CodeCopy,
    CodeScroll(i32),
    CodeClickDom(usize),
}

pub(in crate::game) struct CodeViewState {
    pub language: String,
    pub raw_code: String,
    pub lines: Vec<String>,
    pub loading: bool,
    pub status: String,
    pub run_mode: bool,
    pub engine: Option<HtmlBookEngine>,
    pub scroll_line: usize,
    pub run_scroll: f32,
}

impl CodeViewState {
    fn new(language: &str) -> Self {
        Self {
            language: code::normalize_language(language),
            raw_code: String::new(),
            lines: Vec::new(),
            loading: false,
            status: String::new(),
            run_mode: false,
            engine: None,
            scroll_line: 0,
            run_scroll: 0.0,
        }
    }

    fn apply_code(&mut self, language: String, source: String, ctx: &RuntimeContext) {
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
            self.run_sandbox(ctx);
        }
    }

    fn run_sandbox(&mut self, ctx: &RuntimeContext) {
        self.engine = Some(HtmlBookEngine::run(&self.language, &self.raw_code, ctx));
        self.run_scroll = 0.0;
        self.status = format!("Executed {} in sandbox", self.language.to_ascii_uppercase());
    }
}

pub(in crate::game) struct VideoViewState {
    pub player: Option<VideoPlayer>,
    pub loading: bool,
    pub status: String,
}

pub(in crate::game) struct MagBookScreen {
    pub book: Option<MagBookData>,
    pub current_page: u32,
    pub right_to_left: bool,
    pub two_page_spread: bool,
    pub dark_theme: bool,
    pub zoom: f32,
    pub video: Option<VideoViewState>,
    pub code: Option<Box<CodeViewState>>,
    /// Optional vanilla pages when opened from a tagged `minecraft:written_book`.
    pub vanilla_pages: Option<Vec<Text>>,
    pub library: Vec<MagBookData>,
    pub library_scroll: usize,
    pub status: String,
    pub targets: Vec<([f32; 4], MagBookAction)>,
}

impl MagBookScreen {
    pub fn library(game_dir: &Path) -> Self {
        Self {
            book: None,
            current_page: 0,
            right_to_left: true,
            two_page_spread: true,
            dark_theme: true,
            zoom: 1.0,
            video: None,
            code: None,
            vanilla_pages: None,
            library: magbook::list_books(game_dir),
            library_scroll: 0,
            status: String::new(),
            targets: Vec::new(),
        }
    }

    pub fn reader(book: MagBookData, vanilla_pages: Option<Vec<Text>>) -> Self {
        let mut s = Self {
            current_page: book.current_page,
            right_to_left: book.right_to_left,
            two_page_spread: book.two_page_spread,
            dark_theme: true,
            zoom: 1.0,
            video: None,
            code: None,
            vanilla_pages,
            library: Vec::new(),
            library_scroll: 0,
            status: String::new(),
            targets: Vec::new(),
            book: Some(book),
        };
        s.current_page = s.clamp_page(s.current_page);
        s
    }

    fn page_step(&self) -> u32 {
        if self.two_page_spread { 2 } else { 1 }
    }

    fn clamp_page(&self, page: u32) -> u32 {
        let count = self.book.as_ref().map_or(0, |b| b.page_count);
        if count == 0 {
            return 0;
        }
        let mut p = page.min(count - 1);
        if self.two_page_spread && p % 2 == 1 {
            p = p.saturating_sub(1);
        }
        p
    }

    fn visible_pages(&self) -> Vec<u32> {
        let Some(book) = &self.book else {
            return Vec::new();
        };
        if !book.is_pages() || book.page_count == 0 {
            return Vec::new();
        }
        if !self.two_page_spread {
            return vec![self.current_page];
        }
        let first = self.current_page;
        let second = first + 1;
        if second < book.page_count {
            if self.right_to_left {
                vec![second, first]
            } else {
                vec![first, second]
            }
        } else {
            vec![first]
        }
    }

    fn navigate(&mut self, dir: i8) -> bool {
        let count = self.book.as_ref().map_or(0, |b| b.page_count);
        if count == 0 {
            return false;
        }
        let step = self.page_step();
        let next = match dir {
            -2 => {
                if self.right_to_left {
                    self.clamp_page(count - 1)
                } else {
                    0
                }
            }
            2 => {
                if self.right_to_left {
                    0
                } else {
                    self.clamp_page(count - 1)
                }
            }
            -1 => {
                if self.right_to_left {
                    if self.current_page + step < count {
                        self.clamp_page(self.current_page + step)
                    } else {
                        self.current_page
                    }
                } else {
                    self.clamp_page(self.current_page.saturating_sub(step))
                }
            }
            1 => {
                if self.right_to_left {
                    self.clamp_page(self.current_page.saturating_sub(step))
                } else if self.current_page + step < count {
                    self.clamp_page(self.current_page + step)
                } else {
                    self.current_page
                }
            }
            _ => self.current_page,
        };
        if next != self.current_page {
            self.current_page = next;
            self.zoom = 1.0;
            true
        } else {
            false
        }
    }
}

struct DecodedPage {
    revision: u64,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

struct QueuedBookEdit {
    slot: usize,
    title: String,
    pages: Vec<String>,
}

enum WorkerEvent {
    Chat(String),
    JobFinished,
    OpenCloudBook {
        book: Option<MagBookData>,
        fallback_pages: Vec<Text>,
    },
    PageDecoded {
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
    ReadyToBind {
        book: MagBookData,
        volumes: Vec<VanillaVolume>,
    },
}

pub(in crate::game) struct MagBookGameState {
    pub server_mode: i32,
    pub job_running: bool,
    cancel_flag: Arc<AtomicBool>,
    assembler: PageChunkAssembler,
    pages: HashMap<(String, u32), DecodedPage>,
    pending_pages: HashSet<(String, u32)>,
    missing_pages: HashSet<(String, u32)>,
    revision: u64,
    edit_queue: VecDeque<QueuedBookEdit>,
    last_edit_sent: Option<Instant>,
    tx: mpsc::Sender<WorkerEvent>,
    rx: mpsc::Receiver<WorkerEvent>,
}

impl Default for MagBookGameState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            server_mode: 0,
            job_running: false,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            assembler: PageChunkAssembler::default(),
            pages: HashMap::new(),
            pending_pages: HashSet::new(),
            missing_pages: HashSet::new(),
            revision: 1,
            edit_queue: VecDeque::new(),
            last_edit_sent: None,
            tx,
            rx,
        }
    }
}

impl MagBookGameState {
    pub fn reset_connection(&mut self) {
        self.server_mode = 0;
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.job_running = false;
        self.assembler.clear();
        self.edit_queue.clear();
    }
}

fn game_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

impl Game<'_> {
    fn magbook_chat(&mut self, msg: impl AsRef<str>) {
        self.system_message(Text::literal(format!("[Mag Book] {}", msg.as_ref())));
    }

    fn magbook_runtime_context(&self) -> RuntimeContext {
        let (x, y, z) = self
            .player
            .as_ref()
            .map(|p| {
                (
                    p.position.x.floor() as i32,
                    p.position.y.floor() as i32,
                    p.position.z.floor() as i32,
                )
            })
            .unwrap_or((0, 64, 0));
        let dim_id = &self.dimension_type().id;
        let dimension = dim_id
            .strip_prefix("minecraft:")
            .unwrap_or(dim_id)
            .to_owned();
        RuntimeContext {
            player_name: PLAYER_NAME.to_owned(),
            x,
            y,
            z,
            dimension,
        }
    }

    pub(in crate::game) fn cancel_magbook_operation(&mut self) {
        self.extras
            .magbook
            .cancel_flag
            .store(true, Ordering::Relaxed);
        self.extras.magbook.job_running = false;
        let dropped = self.extras.magbook.edit_queue.len();
        self.extras.magbook.edit_queue.clear();
        if dropped > 0 {
            self.magbook_chat(format!(
                "Cancelled active operation and cleared {dropped} queued book volume(s)."
            ));
        } else {
            self.magbook_chat("Cancelled active operation.");
        }
    }

    pub(in crate::game) fn tick_magbook(&mut self) {
        let ctx = self.magbook_runtime_context();
        while let Ok(ev) = self.extras.magbook.rx.try_recv() {
            match ev {
                WorkerEvent::Chat(msg) => self.magbook_chat(msg),
                WorkerEvent::JobFinished => {
                    self.extras.magbook.job_running = false;
                }
                WorkerEvent::OpenCloudBook {
                    book,
                    fallback_pages,
                } => {
                    if let Some(data) = book {
                        self.open_magbook_reader(data, Some(fallback_pages));
                    } else {
                        self.magbook_chat("Book not found on cloud yet — opening vanilla view.");
                        self.open_book(BookScreen::View {
                            pages: fallback_pages,
                            page: 0,
                            lectern: None,
                        });
                    }
                }
                WorkerEvent::PageDecoded {
                    book_id,
                    page_index,
                    w,
                    h,
                    rgba,
                } => {
                    let key = (book_id, page_index);
                    self.extras.magbook.pending_pages.remove(&key);
                    self.extras.magbook.missing_pages.remove(&key);
                    self.extras.magbook.revision =
                        self.extras.magbook.revision.wrapping_add(1).max(1);
                    let rev = self.extras.magbook.revision;
                    if self.extras.magbook.pages.len() > 8 {
                        self.extras.magbook.pages.clear();
                    }
                    self.extras.magbook.pages.insert(
                        key,
                        DecodedPage {
                            revision: rev,
                            w,
                            h,
                            rgba,
                        },
                    );
                }
                WorkerEvent::PageMissing {
                    book_id,
                    page_index,
                } => {
                    let key = (book_id, page_index);
                    self.extras.magbook.pending_pages.remove(&key);
                    self.extras.magbook.missing_pages.insert(key);
                }
                WorkerEvent::VideoLoaded { book_id, result } => {
                    if let Some(BookScreen::MagBook(screen)) = self.book.as_mut()
                        && screen.book.as_ref().is_some_and(|b| b.book_id == book_id)
                        && let Some(video) = screen.video.as_mut()
                    {
                        video.loading = false;
                        match result {
                            Ok(bundle) => {
                                video.status.clear();
                                video.player = Some(VideoPlayer::start(
                                    bundle,
                                    VIDEO_SLOT_MAX_W,
                                    VIDEO_SLOT_MAX_H,
                                ));
                            }
                            Err(err) => {
                                video.status = err;
                            }
                        }
                    }
                }
                WorkerEvent::CodeLoaded {
                    book_id,
                    language,
                    code,
                } => {
                    if let Some(BookScreen::MagBook(screen)) = self.book.as_mut()
                        && screen.book.as_ref().is_some_and(|b| b.book_id == book_id)
                        && let Some(cv) = screen.code.as_mut()
                    {
                        cv.loading = false;
                        if let Some(src) = code {
                            cv.apply_code(language, src, &ctx);
                        } else if cv.raw_code.is_empty() {
                            cv.status =
                                "Code not found on cloud yet — click Vanilla to read pages."
                                    .to_owned();
                        }
                    }
                }
                WorkerEvent::ReadyToBind { book, volumes } => {
                    self.extras.magbook.job_running = false;
                    self.bind_magbook_volumes(&book, volumes);
                }
            }
        }

        // Advance active MP4 video playback frame clock every tick
        if let Some(BookScreen::MagBook(screen)) = self.book.as_mut()
            && let Some(video) = screen.video.as_mut()
            && let Some(player) = video.player.as_mut()
        {
            let _ = player.advance();
        }

        // Drain rate-limited ServerboundEditBookPacket queue (2.6s spacing per Mag Book v2).
        if !self.extras.magbook.edit_queue.is_empty() {
            let ready = self
                .extras
                .magbook
                .last_edit_sent
                .is_none_or(|t| t.elapsed() >= BOOK_EDIT_INTERVAL);
            if ready && let Some(edit) = self.extras.magbook.edit_queue.pop_front() {
                self.extras.magbook.last_edit_sent = Some(Instant::now());
                if self.remote.is_some() {
                    self.send(S::EditBook(play::EditBook {
                        slot: edit.slot as i32,
                        pages: edit.pages.clone(),
                        title: Some(edit.title.clone()),
                    }));
                }
                self.write_magbook_into_slot(edit.slot, edit.pages, edit.title);
            }
        }
    }

    fn write_magbook_into_slot(&mut self, slot: usize, pages: Vec<String>, title: String) {
        let Some(stack) = self
            .stack_in_mut(slot)
            .as_mut()
            .filter(|s| &*s.item == "minecraft:writable_book")
        else {
            return;
        };
        let mut written = ItemStack::new("minecraft:written_book", 1);
        written.data_mut().written = Some(WrittenBook {
            title,
            author: PLAYER_NAME.to_owned(),
            generation: 0,
            pages,
            page_tags: Vec::new(),
            resolved: false,
        });
        *stack = written;
    }

    fn find_hotbar_book_and_quill_slots(&self) -> Vec<usize> {
        let mut slots = Vec::new();
        let selected = self.held_slot();
        if selected < 9
            && self
                .stack_in(selected)
                .is_some_and(|s| &*s.item == "minecraft:writable_book")
        {
            slots.push(selected);
        }
        if self
            .stack_in(OFFHAND_PACKET_SLOT)
            .is_some_and(|s| &*s.item == "minecraft:writable_book")
        {
            slots.push(OFFHAND_PACKET_SLOT);
        }
        for i in 0..9 {
            if i == selected {
                continue;
            }
            if self
                .stack_in(i)
                .is_some_and(|s| &*s.item == "minecraft:writable_book")
            {
                slots.push(i);
            }
        }
        slots
    }

    fn bind_magbook_volumes(&mut self, book: &MagBookData, volumes: Vec<VanillaVolume>) {
        if volumes.is_empty() {
            self.magbook_chat("No pages were generated for this book.");
            return;
        }
        if self.remote.is_none() {
            let mut added = 0usize;
            for vol in &volumes {
                let mut written = ItemStack::new("minecraft:written_book", 1);
                written.data_mut().written = Some(WrittenBook {
                    title: vol.title.clone(),
                    author: book.author.clone(),
                    generation: 0,
                    pages: vol.pages.clone(),
                    page_tags: Vec::new(),
                    resolved: false,
                });
                if self.add_stack_to_inventory(written).is_none() {
                    added += 1;
                }
            }
            self.magbook_chat(format!(
                "Created {} Written Book(s) for '{}' [{}]. Right-click to open, Shift+Right-click for vanilla view.",
                added,
                book.title,
                book.kind_badge()
            ));
            return;
        }

        // Multiplayer with Fabric/Paper Mag Book v2 companion plugin:
        if self.extras.magbook.server_mode != 0 {
            if book.is_code() {
                self.upload_magbook_code_to_server(book);
            }
            let payload = mb_net::encode_give_manga_book(book, true);
            self.send(S::CustomPayload(CustomPayload {
                channel: mb_net::CH_GIVE_MANGA_BOOK.to_owned(),
                data: payload,
            }));
            if !book.is_code() {
                self.upload_magbook_to_server_chunks(book);
            }
            self.magbook_chat(format!(
                "Requested Mag Book v2 '{}' from server & syncing...",
                book.title
            ));
            return;
        }

        // Zero-plugin multiplayer: write volumes to hotbar Book & Quills + sync to Cloud Backend v2!
        let slots = self.find_hotbar_book_and_quill_slots();
        if slots.is_empty() {
            self.magbook_chat(
                "Put a vanilla Book and Quill in your hotbar (slots 1-9) to write Mag Books on this server!",
            );
            return;
        }
        let count = volumes.len().min(slots.len());
        for i in 0..count {
            self.extras.magbook.edit_queue.push_back(QueuedBookEdit {
                slot: slots[i],
                title: volumes[i].title.clone(),
                pages: volumes[i].pages.clone(),
            });
        }
        let dir = game_dir();
        if magbook::load_cloud_config(&dir).is_active() && !book.is_video() {
            self.spawn_cloud_upload(book.clone());
        }
        if count < volumes.len() {
            self.magbook_chat(format!(
                "Signing {count} of {} volume(s) (2.6s anti-spam cooldown; add more Book & Quills for remaining).",
                volumes.len()
            ));
        } else {
            self.magbook_chat(format!(
                "Signing {count} Mag Book v2 Written Book(s) for '{}'! Right-click to open, Shift+Right-click for vanilla.",
                book.title
            ));
        }
    }

    fn upload_magbook_code_to_server(&mut self, book: &MagBookData) {
        let dir = game_dir();
        let Some(doc) = magbook::load_code(&dir, &book.book_id) else {
            return;
        };
        let bytes = doc.code.as_bytes();
        if bytes.is_empty() || bytes.len() > magbook::MAX_CODE_BYTES {
            return;
        }
        let chunks = mb_net::split_chunks(bytes);
        let total = chunks.len() as u32;
        for (c_idx, data) in chunks.into_iter().enumerate() {
            let wire =
                mb_net::encode_code_chunk(&book.book_id, &doc.language, c_idx as u32, total, data);
            self.send(S::CustomPayload(CustomPayload {
                channel: mb_net::CH_UPLOAD_CODE_CHUNK.to_owned(),
                data: wire,
            }));
        }
    }

    fn upload_magbook_to_server_chunks(&mut self, book: &MagBookData) {
        let dir = game_dir();
        for page_idx in 0..book.page_count {
            let Some(bytes) = magbook::read_page_bytes(&dir, &book.book_id, page_idx) else {
                continue;
            };
            if bytes.is_empty() || bytes.len() > magbook::MAX_PAGE_BYTES {
                continue;
            }
            let chunks = mb_net::split_chunks(&bytes);
            let total = chunks.len() as u32;
            for (c_idx, data) in chunks.into_iter().enumerate() {
                let wire =
                    mb_net::encode_page_chunk(&book.book_id, page_idx, c_idx as u32, total, data);
                self.send(S::CustomPayload(CustomPayload {
                    channel: mb_net::CH_UPLOAD_PAGE_CHUNK.to_owned(),
                    data: wire,
                }));
            }
        }
    }

    fn spawn_cloud_upload(&self, book: MagBookData) {
        let dir = game_dir();
        let tx = self.extras.magbook.tx.clone();
        std::thread::spawn(move || {
            let msg = match magbook::cloud_upload_book(&dir, &book) {
                Ok(ok) => ok,
                Err(err) => format!("Cloud sync skipped/failed: {err}"),
            };
            let _ = tx.send(WorkerEvent::Chat(msg));
        });
    }

    /// Intercepts opening a `minecraft:written_book` when Mag Book is enabled and Shift is not held.
    pub(in crate::game) fn try_intercept_written_book(
        &mut self,
        stack: &ItemStack,
        fallback_pages: Vec<Text>,
    ) -> bool {
        if !magbook::enabled() || self.has_shift_down() {
            return false;
        }
        if &*stack.item != "minecraft:written_book" {
            return false;
        }
        let Some(page0) = fallback_pages.first().map(|t| t.plain()) else {
            return false;
        };
        let Some(book_id) = magbook::extract_book_id_from_text(&page0) else {
            return false;
        };
        let dir = game_dir();
        if let Some(local) = magbook::load_metadata(&dir, &book_id) {
            self.open_magbook_reader(local, Some(fallback_pages));
            return true;
        }
        if magbook::load_cloud_config(&dir).is_active() {
            self.magbook_chat("Loading Mag Book v2 from cloud...");
            let tx = self.extras.magbook.tx.clone();
            std::thread::spawn(move || {
                let cloud = magbook::cloud_fetch_metadata(&dir, &book_id);
                let _ = tx.send(WorkerEvent::OpenCloudBook {
                    book: cloud,
                    fallback_pages,
                });
            });
            return true;
        }
        false
    }

    /// Handles incoming `mangabook:*` custom payloads from Fabric or Paper servers (both v2 & legacy v1).
    pub(in crate::game) fn handle_magbook_payload(&mut self, channel: &str, data: &[u8]) {
        if !magbook::enabled() {
            return;
        }
        let dir = game_dir();
        match channel {
            mb_net::CH_SERVER_HELLO | mb_net::CH_SERVER_HELLO_V1 => {
                if let Some(mode) = mb_net::decode_server_hello(data) {
                    self.extras.magbook.server_mode = mode;
                }
            }
            mb_net::CH_OPEN_BOOK => {
                if let Some(book) = mb_net::decode_open_book(data) {
                    let _ = magbook::save_metadata(&dir, &book);
                    self.open_magbook_reader(book, None);
                }
            }
            mb_net::CH_OPEN_BOOK_V1 => {
                if let Some(book) = mb_net::decode_open_book_v1(data) {
                    let _ = magbook::save_metadata(&dir, &book);
                    self.open_magbook_reader(book, None);
                }
            }
            mb_net::CH_SEND_PAGE_CHUNK | mb_net::CH_SEND_PAGE_CHUNK_V1 => {
                if let Some(chunk) = mb_net::decode_page_chunk(data) {
                    let book_id = chunk.book_id.clone();
                    let page_index = chunk.page_index;
                    if let Some(png) = self.extras.magbook.assembler.accept_chunk(chunk) {
                        let _ = magbook::write_page_bytes(&dir, &book_id, page_index, &png);
                        let tx = self.extras.magbook.tx.clone();
                        std::thread::spawn(move || {
                            if let Some((w, h, rgba)) =
                                decode_page_rgba(&png, PAGE_SLOT_MAX_W, PAGE_SLOT_MAX_H)
                            {
                                let _ = tx.send(WorkerEvent::PageDecoded {
                                    book_id,
                                    page_index,
                                    w,
                                    h,
                                    rgba,
                                });
                            }
                        });
                    }
                }
            }
            _ => {}
        }
    }

    pub(in crate::game) fn open_magbook_library(&mut self) {
        let dir = game_dir();
        magbook::ensure_directories(&dir);
        self.open_book(BookScreen::MagBook(Box::new(MagBookScreen::library(&dir))));
    }

    pub(in crate::game) fn open_magbook_reader(
        &mut self,
        book: MagBookData,
        vanilla_pages: Option<Vec<Text>>,
    ) {
        let dir = game_dir();
        let ctx = self.magbook_runtime_context();
        let mut screen = MagBookScreen::reader(book.clone(), vanilla_pages.clone());

        if book.is_video() {
            let id = book.book_id.clone();
            screen.video = Some(VideoViewState {
                player: None,
                loading: true,
                status: "Loading MP4 video bundle...".to_owned(),
            });
            self.open_book(BookScreen::MagBook(Box::new(screen)));
            let tx = self.extras.magbook.tx.clone();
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
                let _ = tx.send(WorkerEvent::VideoLoaded {
                    book_id: id,
                    result,
                });
            });
            return;
        }

        if book.is_code() {
            let id = book.book_id.clone();
            let lang = code::normalize_language(&book.code_language);
            let mut cv = Box::new(CodeViewState::new(&lang));
            if let Some(doc) = magbook::load_code(&dir, &id) {
                cv.apply_code(doc.language, doc.code, &ctx);
            } else {
                if let Some(pages) = &vanilla_pages
                    && pages.len() > 1
                {
                    let fallback = pages[1..]
                        .iter()
                        .map(|t| t.plain())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !fallback.trim().is_empty() {
                        cv.apply_code(lang.clone(), fallback, &ctx);
                    }
                }
                if magbook::load_cloud_config(&dir).is_active() {
                    cv.loading = true;
                    let tx = self.extras.magbook.tx.clone();
                    std::thread::spawn(move || {
                        let fetched = magbook::cloud_fetch_code(&dir, &id);
                        let (flang, fcode) = match fetched {
                            Some(doc) => (doc.language, Some(doc.code)),
                            None => (lang, None),
                        };
                        let _ = tx.send(WorkerEvent::CodeLoaded {
                            book_id: id,
                            language: flang,
                            code: fcode,
                        });
                    });
                }
            }
            screen.code = Some(cv);
            self.open_book(BookScreen::MagBook(Box::new(screen)));
            return;
        }

        self.open_book(BookScreen::MagBook(Box::new(screen)));
        self.prefetch_magbook_pages();
    }

    fn prefetch_magbook_pages(&mut self) {
        let Some(BookScreen::MagBook(screen)) = &self.book else {
            return;
        };
        let Some(book) = &screen.book else {
            return;
        };
        if !book.is_pages() {
            return;
        }
        let book_id = book.book_id.clone();
        let total = book.page_count;
        let mut wanted = screen.visible_pages();
        let next = screen.current_page + screen.page_step();
        if next < total {
            wanted.push(next);
            if screen.two_page_spread && next + 1 < total {
                wanted.push(next + 1);
            }
        }
        let dir = game_dir();
        let server_mode = self.extras.magbook.server_mode;
        for page_index in wanted {
            let key = (book_id.clone(), page_index);
            if self.extras.magbook.pages.contains_key(&key)
                || self.extras.magbook.pending_pages.contains(&key)
                || self.extras.magbook.missing_pages.contains(&key)
            {
                continue;
            }
            self.extras.magbook.pending_pages.insert(key);
            if !magbook::has_page(&dir, &book_id, page_index)
                && server_mode != 0
                && self.remote.is_some()
            {
                let req = mb_net::encode_request_page(&book_id, page_index);
                self.send(S::CustomPayload(CustomPayload {
                    channel: mb_net::CH_REQUEST_PAGE.to_owned(),
                    data: req,
                }));
                continue;
            }
            let dir_clone = dir.clone();
            let id = book_id.clone();
            let tx = self.extras.magbook.tx.clone();
            std::thread::spawn(move || {
                let bytes = magbook::read_page_bytes(&dir_clone, &id, page_index)
                    .or_else(|| magbook::cloud_fetch_page_bytes(&dir_clone, &id, page_index));
                if let Some((w, h, rgba)) =
                    bytes.and_then(|b| decode_page_rgba(&b, PAGE_SLOT_MAX_W, PAGE_SLOT_MAX_H))
                {
                    let _ = tx.send(WorkerEvent::PageDecoded {
                        book_id: id,
                        page_index,
                        w,
                        h,
                        rgba,
                    });
                } else {
                    let _ = tx.send(WorkerEvent::PageMissing {
                        book_id: id,
                        page_index,
                    });
                }
            });
        }
    }

    fn persist_magbook_reading_state(&mut self) {
        let (book_id, page, rtl, spread, updated) = {
            let Some(BookScreen::MagBook(screen)) = &self.book else {
                return;
            };
            let Some(book) = &screen.book else {
                return;
            };
            if !book.is_pages() {
                return;
            }
            let updated = book.with_reading_state(
                screen.current_page,
                screen.right_to_left,
                screen.two_page_spread,
            );
            (
                book.book_id.clone(),
                screen.current_page,
                screen.right_to_left,
                screen.two_page_spread,
                updated,
            )
        };
        let _ = magbook::save_metadata(&game_dir(), &updated);
        if self.remote.is_some() && self.extras.magbook.server_mode != 0 {
            let wire = mb_net::encode_update_book_page(&book_id, page, rtl, spread);
            self.send(S::CustomPayload(CustomPayload {
                channel: mb_net::CH_UPDATE_BOOK_PAGE.to_owned(),
                data: wire,
            }));
        }
    }

    /// Handles `/magbook`, `/mangabook`, `/mb` client chat commands.
    pub(in crate::game) fn handle_magbook_command(&mut self, args: &str) {
        let mut parts = args.split_whitespace();
        let sub = parts.next().unwrap_or("");
        match sub.to_ascii_lowercase().as_str() {
            "enable" | "on" => {
                magbook::set_enabled(true);
                self.magbook_chat("Enabled! Use /magbook to open your library.");
                return;
            }
            "disable" | "off" => {
                magbook::set_enabled(false);
                if matches!(self.book, Some(BookScreen::MagBook(_))) {
                    self.close_book();
                }
                self.magbook_chat(
                    "Disabled. Re-enable anytime in Launcher Settings or with /magbook enable.",
                );
                return;
            }
            _ => {}
        }
        if !magbook::enabled() {
            self.magbook_chat(
                "Mag Book is disabled in Settings. Enable it in Launcher → Settings → Experimental Stuff or run /magbook enable.",
            );
            return;
        }
        let dir = game_dir();
        match sub.to_ascii_lowercase().as_str() {
            "" | "gui" | "library" | "list" => {
                self.open_magbook_library();
            }
            "cancel" => {
                self.cancel_magbook_operation();
            }
            "code" => {
                let rest = args.trim_start().strip_prefix(sub).unwrap_or("").trim();
                if rest.is_empty() {
                    self.create_and_open_demo_php();
                } else if let Some((head, code_body)) = rest.split_once('|') {
                    let mut hparts = head.split_whitespace();
                    let lang = hparts.next().unwrap_or("php");
                    let title = hparts.collect::<Vec<_>>().join(" ");
                    let title = if title.is_empty() {
                        format!("{} Script", lang.to_ascii_uppercase())
                    } else {
                        title
                    };
                    match magbook::create_code_book(
                        &dir,
                        &title,
                        PLAYER_NAME,
                        lang,
                        code_body.trim(),
                    ) {
                        Ok(book) => {
                            self.magbook_chat(format!(
                                "Created Code Book '{}' ({}). Opening reader...",
                                book.title,
                                book.code_language.to_ascii_uppercase()
                            ));
                            self.open_magbook_reader(book, None);
                        }
                        Err(err) => self.magbook_chat(format!("Failed creating code book: {err}")),
                    }
                } else {
                    self.magbook_chat(
                        "Usage: /magbook code   OR   /magbook code <php|html|js> <title> | <code>",
                    );
                }
            }
            "read" | "open" => {
                let query = parts.collect::<Vec<_>>().join(" ");
                if query.is_empty() {
                    self.open_magbook_library();
                } else if let Some(book) = magbook::find_book(&dir, &query) {
                    self.open_magbook_reader(book, None);
                } else {
                    self.magbook_chat(format!("Book '{query}' not found in library."));
                }
            }
            "give" | "bind" | "write" => {
                let query = parts.collect::<Vec<_>>().join(" ");
                let Some(book) = magbook::find_book(&dir, &query) else {
                    self.magbook_chat(
                        "Usage: /magbook give <title_or_id> (book not found in library).",
                    );
                    return;
                };
                self.spawn_bind_existing_book(book);
            }
            "create" => {
                let raw = parts.collect::<Vec<_>>().join(" ");
                let cleaned = raw
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim()
                    .to_owned();
                if cleaned.is_empty() {
                    self.magbook_chat(
                        "Usage: /magbook create <path to .pdf/.mp4/.cbz/.zip/code/image/folder>",
                    );
                    return;
                }
                let path = PathBuf::from(&cleaned);
                if !path.exists() {
                    self.magbook_chat(format!("Path does not exist: {cleaned}"));
                    return;
                }
                self.spawn_convert_and_bind(path);
            }
            "import" => {
                self.spawn_import_folder();
            }
            "backend" => {
                let url = parts.collect::<Vec<_>>().join(" ");
                if url.trim().is_empty() {
                    let cfg = magbook::load_cloud_config(&dir);
                    self.magbook_chat(format!(
                        "Cloud Backend: {}",
                        if cfg.is_active() {
                            cfg.backend_url
                        } else {
                            "DISABLED".to_owned()
                        }
                    ));
                } else {
                    let cfg = magbook::set_backend_url(&dir, &url);
                    self.magbook_chat(format!(
                        "Cloud Backend updated: {}",
                        if cfg.is_active() {
                            cfg.backend_url
                        } else {
                            "DISABLED".to_owned()
                        }
                    ));
                }
            }
            _ => {
                self.magbook_chat(
                    "Usage: /magbook [library | read <name> | give <name> | create <path> | code | cancel | import | backend [url|on|off] | enable | disable]",
                );
            }
        }
    }

    fn create_and_open_demo_php(&mut self) {
        let dir = game_dir();
        match magbook::create_code_book(
            &dir,
            "Interactive PHP Demo",
            PLAYER_NAME,
            "php",
            code::SAMPLE_LIVE_PHP,
        ) {
            Ok(book) => {
                self.magbook_chat("Created Interactive PHP Demo — launching live sandbox!");
                self.open_magbook_reader(book, None);
                let ctx = self.magbook_runtime_context();
                if let Some(BookScreen::MagBook(screen)) = self.book.as_mut()
                    && let Some(cv) = screen.code.as_mut()
                {
                    cv.run_mode = true;
                    cv.run_sandbox(&ctx);
                }
            }
            Err(err) => self.magbook_chat(format!("Failed creating demo: {err}")),
        }
    }

    fn spawn_bind_existing_book(&mut self, book: MagBookData) {
        self.magbook_chat(format!("Preparing '{}' for Minecraft book...", book.title));
        self.extras
            .magbook
            .cancel_flag
            .store(false, Ordering::Relaxed);
        self.extras.magbook.job_running = true;
        let dir = game_dir();
        let tx = self.extras.magbook.tx.clone();
        std::thread::spawn(move || match magbook::build_vanilla_volumes(&dir, &book) {
            Ok(volumes) => {
                let _ = tx.send(WorkerEvent::ReadyToBind { book, volumes });
            }
            Err(err) => {
                let _ = tx.send(WorkerEvent::Chat(format!("Failed preparing book: {err}")));
                let _ = tx.send(WorkerEvent::JobFinished);
            }
        });
    }

    fn spawn_convert_and_bind(&mut self, path: PathBuf) {
        let title = magbook::derive_default_title(&path);
        self.magbook_chat(format!(
            "Converting '{title}'... (use /magbook cancel to stop)"
        ));
        self.extras
            .magbook
            .cancel_flag
            .store(false, Ordering::Relaxed);
        self.extras.magbook.job_running = true;
        let cancel = Arc::clone(&self.extras.magbook.cancel_flag);
        let dir = game_dir();
        let tx = self.extras.magbook.tx.clone();
        std::thread::spawn(move || {
            let opts = ConversionOptions::defaults(title, PLAYER_NAME);
            match magbook::convert_path_cancellable(&dir, &path, &opts, Some(cancel.as_ref()), None)
            {
                Ok(book) => match magbook::build_vanilla_volumes(&dir, &book) {
                    Ok(volumes) => {
                        let _ = tx.send(WorkerEvent::ReadyToBind { book, volumes });
                    }
                    Err(err) => {
                        let _ = tx.send(WorkerEvent::Chat(format!(
                            "Converted, but export failed: {err}"
                        )));
                        let _ = tx.send(WorkerEvent::JobFinished);
                    }
                },
                Err(err) => {
                    let _ = tx.send(WorkerEvent::Chat(format!("Conversion stopped: {err}")));
                    let _ = tx.send(WorkerEvent::JobFinished);
                }
            }
        });
    }

    fn spawn_import_folder(&mut self) {
        let dir = game_dir();
        let items = magbook::find_importable_items(&dir);
        if items.is_empty() {
            self.magbook_chat(format!(
                "Import folder is empty. Place .pdf, .mp4, .cbz, .zip, code files, or images in {}",
                magbook::import_dir(&dir).display()
            ));
            return;
        }
        self.magbook_chat(format!(
            "Converting {} item(s) from import folder... (/magbook cancel to stop)",
            items.len()
        ));
        self.extras
            .magbook
            .cancel_flag
            .store(false, Ordering::Relaxed);
        self.extras.magbook.job_running = true;
        let cancel = Arc::clone(&self.extras.magbook.cancel_flag);
        let tx = self.extras.magbook.tx.clone();
        std::thread::spawn(move || {
            let mut count = 0usize;
            for item in items {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(WorkerEvent::Chat("Import cancelled.".to_owned()));
                    let _ = tx.send(WorkerEvent::JobFinished);
                    return;
                }
                let title = magbook::derive_default_title(&item);
                let opts = ConversionOptions::defaults(title, PLAYER_NAME);
                if let Ok(book) = magbook::convert_path_cancellable(
                    &dir,
                    &item,
                    &opts,
                    Some(cancel.as_ref()),
                    None,
                ) {
                    count += 1;
                    if let Ok(volumes) = magbook::build_vanilla_volumes(&dir, &book) {
                        let _ = tx.send(WorkerEvent::ReadyToBind { book, volumes });
                    }
                }
            }
            let _ = tx.send(WorkerEvent::Chat(format!(
                "Import finished ({count} book(s) converted)."
            )));
            let _ = tx.send(WorkerEvent::JobFinished);
        });
    }

    pub(in crate::game) fn magbook_key(&mut self, key: KeyCode) {
        let mode = match &self.book {
            Some(BookScreen::MagBook(s)) if s.video.is_some() => 1u8,
            Some(BookScreen::MagBook(s)) if s.code.is_some() => 2u8,
            _ => 0u8,
        };
        if key == KeyCode::Escape {
            self.persist_magbook_reading_state();
            self.close_book();
            return;
        }
        match mode {
            1 => {
                // MP4 Video Player shortcuts
                match key {
                    KeyCode::Space => self.magbook_apply_action(MagBookAction::VideoTogglePlay),
                    KeyCode::KeyR => self.magbook_apply_action(MagBookAction::VideoRestart),
                    KeyCode::KeyL => self.magbook_apply_action(MagBookAction::VideoToggleLoop),
                    KeyCode::ArrowLeft | KeyCode::KeyA => {
                        if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                            && let Some(v) = s.video.as_mut()
                            && let Some(p) = v.player.as_mut()
                        {
                            p.seek_relative_secs(-2);
                        }
                    }
                    KeyCode::ArrowRight | KeyCode::KeyD => {
                        if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                            && let Some(v) = s.video.as_mut()
                            && let Some(p) = v.player.as_mut()
                        {
                            p.seek_relative_secs(2);
                        }
                    }
                    _ => {}
                }
            }
            2 => {
                // Code Reader & Live Sandbox shortcuts
                match key {
                    KeyCode::ArrowDown | KeyCode::KeyS => {
                        self.magbook_apply_action(MagBookAction::CodeScroll(1));
                    }
                    KeyCode::ArrowUp | KeyCode::KeyW => {
                        self.magbook_apply_action(MagBookAction::CodeScroll(-1));
                    }
                    KeyCode::PageDown => self.magbook_apply_action(MagBookAction::CodeScroll(4)),
                    KeyCode::PageUp => self.magbook_apply_action(MagBookAction::CodeScroll(-4)),
                    KeyCode::KeyR => self.magbook_apply_action(MagBookAction::CodeToggleRun),
                    _ => {}
                }
            }
            _ => {
                // HD Page Reader shortcuts
                match key {
                    KeyCode::ArrowLeft | KeyCode::KeyA => {
                        self.magbook_apply_action(MagBookAction::Nav(-1));
                    }
                    KeyCode::ArrowRight | KeyCode::KeyD => {
                        self.magbook_apply_action(MagBookAction::Nav(1));
                    }
                    KeyCode::Home => self.magbook_apply_action(MagBookAction::Nav(-2)),
                    KeyCode::End => self.magbook_apply_action(MagBookAction::Nav(2)),
                    KeyCode::KeyS => self.magbook_apply_action(MagBookAction::ToggleSpread),
                    KeyCode::KeyR => self.magbook_apply_action(MagBookAction::ToggleRtl),
                    KeyCode::KeyT => self.magbook_apply_action(MagBookAction::ToggleTheme),
                    KeyCode::Equal | KeyCode::NumpadAdd => {
                        self.magbook_apply_action(MagBookAction::Zoom(50));
                    }
                    KeyCode::Minus | KeyCode::NumpadSubtract => {
                        self.magbook_apply_action(MagBookAction::Zoom(-50));
                    }
                    KeyCode::Digit0 | KeyCode::Numpad0 => {
                        self.magbook_apply_action(MagBookAction::Zoom(0));
                    }
                    _ => {}
                }
            }
        }
    }

    pub(in crate::game) fn magbook_click(&mut self, size: [u32; 2]) {
        let batch = self.interface_batch(size);
        let ui_scale = batch.scale;
        let (pw, ph) = (batch.width * ui_scale, batch.height * ui_scale);
        let density = (pw / 1040.0).min(ph / 700.0).clamp(1.0, 4.0);
        let cx = self.cursor.0 * ui_scale / density;
        let cy = self.cursor.1 * ui_scale / density;
        let hit = {
            let Some(BookScreen::MagBook(screen)) = &self.book else {
                return;
            };
            screen
                .targets
                .iter()
                .rev()
                .find(|([x, y, w, h], _)| cx >= *x && cy >= *y && cx < *x + *w && cy < *y + *h)
                .map(|(_, action)| action.clone())
        };
        if let Some(action) = hit {
            self.audio
                .play("minecraft:ui.button.click", None, 0.25, 1.0);
            self.magbook_apply_action(action);
        }
    }

    fn magbook_apply_action(&mut self, action: MagBookAction) {
        let dir = game_dir();
        match action {
            MagBookAction::Close => {
                self.persist_magbook_reading_state();
                self.close_book();
            }
            MagBookAction::BackToLibrary => {
                self.persist_magbook_reading_state();
                if let Some(BookScreen::MagBook(screen)) = self.book.as_mut() {
                    screen.book = None;
                    screen.video = None;
                    screen.code = None;
                    screen.vanilla_pages = None;
                    screen.library = magbook::list_books(&dir);
                }
            }
            MagBookAction::OpenBook(id) => {
                if let Some(book) = magbook::load_metadata(&dir, &id) {
                    self.open_magbook_reader(book, None);
                }
            }
            MagBookAction::WriteBook(id) => {
                if let Some(book) = magbook::load_metadata(&dir, &id) {
                    self.close_book();
                    self.spawn_bind_existing_book(book);
                }
            }
            MagBookAction::CloudSync(id) => {
                if let Some(book) = magbook::load_metadata(&dir, &id) {
                    self.spawn_cloud_upload(book);
                    if let Some(BookScreen::MagBook(screen)) = self.book.as_mut() {
                        screen.status = "Uploading to Mag Book v2 Cloud Backend...".into();
                    }
                }
            }
            MagBookAction::ImportFolder => {
                self.close_book();
                self.spawn_import_folder();
            }
            MagBookAction::CreateDemoPhp => {
                self.create_and_open_demo_php();
            }
            MagBookAction::CancelJob => {
                self.cancel_magbook_operation();
            }
            MagBookAction::Nav(dir_step) => {
                let changed = if let Some(BookScreen::MagBook(s)) = self.book.as_mut() {
                    s.navigate(dir_step)
                } else {
                    false
                };
                if changed {
                    self.audio
                        .play("minecraft:item.book.page_turn", None, 0.7, 1.0);
                    self.persist_magbook_reading_state();
                    self.prefetch_magbook_pages();
                }
            }
            MagBookAction::ToggleSpread => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut() {
                    s.two_page_spread = !s.two_page_spread;
                    s.current_page = s.clamp_page(s.current_page);
                    s.zoom = 1.0;
                }
                self.persist_magbook_reading_state();
                self.prefetch_magbook_pages();
            }
            MagBookAction::ToggleRtl => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut() {
                    s.right_to_left = !s.right_to_left;
                }
                self.persist_magbook_reading_state();
                self.prefetch_magbook_pages();
            }
            MagBookAction::ToggleTheme => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut() {
                    s.dark_theme = !s.dark_theme;
                }
            }
            MagBookAction::Zoom(pct) => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut() {
                    if pct == 0 {
                        s.zoom = 1.0;
                    } else {
                        // Mag Book v2.1.1: up to 500% zoom!
                        s.zoom = (s.zoom + pct as f32 / 100.0).clamp(1.0, 5.0);
                    }
                }
            }
            MagBookAction::OpenVanilla => {
                let pages = match self.book.as_mut() {
                    Some(BookScreen::MagBook(s)) => s.vanilla_pages.take(),
                    _ => None,
                };
                if let Some(pages) = pages {
                    self.open_book(BookScreen::View {
                        pages,
                        page: 0,
                        lectern: None,
                    });
                }
            }
            MagBookAction::ScrollLibrary(delta) => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut() {
                    let max = s.library.len().saturating_sub(5);
                    let next = (s.library_scroll as isize + delta as isize).clamp(0, max as isize);
                    s.library_scroll = next as usize;
                }
            }
            MagBookAction::VideoTogglePlay => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(v) = s.video.as_mut()
                    && let Some(p) = v.player.as_mut()
                {
                    p.toggle_play_pause();
                }
            }
            MagBookAction::VideoRestart => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(v) = s.video.as_mut()
                    && let Some(p) = v.player.as_mut()
                {
                    p.seek_frame(0);
                }
            }
            MagBookAction::VideoToggleLoop => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(v) = s.video.as_mut()
                    && let Some(p) = v.player.as_mut()
                {
                    p.toggle_loop();
                }
            }
            MagBookAction::VideoSeekPct(pct) => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(v) = s.video.as_mut()
                    && let Some(p) = v.player.as_mut()
                {
                    p.seek_ratio(pct as f32 / 100.0);
                }
            }
            MagBookAction::CodeToggleRun => {
                let ctx = self.magbook_runtime_context();
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(cv) = s.code.as_mut()
                    && sandbox::is_executable_language(&cv.language)
                {
                    cv.run_mode = !cv.run_mode;
                    if cv.run_mode && cv.engine.is_none() {
                        cv.run_sandbox(&ctx);
                    }
                }
            }
            MagBookAction::CodeRerun => {
                let ctx = self.magbook_runtime_context();
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(cv) = s.code.as_mut()
                    && sandbox::is_executable_language(&cv.language)
                {
                    cv.run_mode = true;
                    cv.run_sandbox(&ctx);
                }
            }
            MagBookAction::CodeCopy => {
                let text_opt = match &self.book {
                    Some(BookScreen::MagBook(s)) => s
                        .code
                        .as_ref()
                        .filter(|c| !c.raw_code.is_empty())
                        .map(|c| c.raw_code.clone()),
                    _ => None,
                };
                if let Some(text) = text_opt {
                    let len = text.len();
                    self.clipboard.set(&text);
                    if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                        && let Some(cv) = s.code.as_mut()
                    {
                        cv.status = format!("Copied {len} chars to clipboard!");
                    }
                }
            }
            MagBookAction::CodeScroll(delta) => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(cv) = s.code.as_mut()
                {
                    if cv.run_mode {
                        cv.run_scroll = (cv.run_scroll + delta as f32 * 24.0).max(0.0);
                    } else {
                        let max = cv.lines.len().saturating_sub(8);
                        let next =
                            (cv.scroll_line as isize + delta as isize * 4).clamp(0, max as isize);
                        cv.scroll_line = next as usize;
                    }
                }
            }
            MagBookAction::CodeClickDom(idx) => {
                if let Some(BookScreen::MagBook(s)) = self.book.as_mut()
                    && let Some(cv) = s.code.as_mut()
                    && let Some(eng) = cv.engine.as_mut()
                {
                    eng.trigger_element_click(idx);
                }
            }
        }
    }

    pub(in crate::game) fn draw_magbook_screen(&mut self, batch: &mut HudBatch) {
        self.prefetch_magbook_pages();
        let cursor = self.cursor;
        let atlas = &self.gui.atlas;
        let mut ui = Ui::new(atlas, batch, cursor);
        let t = active_theme();

        ui.rounded(0.0, 0.0, ui.w, ui.h, 0.0, rgba(8, 10, 14, 224));

        let job_running =
            self.extras.magbook.job_running || !self.extras.magbook.edit_queue.is_empty();
        let Some(BookScreen::MagBook(screen)) = self.book.as_mut() else {
            return;
        };
        screen.targets.clear();

        let margin = 20.0;
        let px = margin;
        let py = margin;
        let pw = (ui.w - margin * 2.0).max(320.0);
        let ph = (ui.h - margin * 2.0).max(240.0);

        if let Some(book) = screen.book.clone() {
            if book.is_video() {
                draw_ingame_video_player(&mut ui, screen, &book, [px, py, pw, ph]);
            } else if book.is_code() {
                draw_ingame_code_reader(&mut ui, screen, &book, [px, py, pw, ph]);
            } else {
                draw_ingame_page_reader(
                    &mut ui,
                    &self.extras.magbook,
                    screen,
                    &book,
                    [px, py, pw, ph],
                );
            }
        } else {
            // --- Library View ---
            ui.rounded(px, py, pw, ph, 16.0, t.surface);
            ui.border(px, py, pw, ph, 16.0, t.border);

            let ix = px + 18.0;
            let iw = (pw - 36.0).max(200.0);
            let iy = py + 16.0;
            ui.text(
                Face::SemiBold,
                18.0,
                ix,
                iy,
                t.text_primary,
                "Mag Book v2 Library",
            );
            let close_x = ix + iw - 68.0;
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [close_x, iy, 68.0, 30.0],
                "Close",
                MagBookAction::Close,
                false,
            );
            let demo_x = close_x - 106.0;
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [demo_x, iy, 98.0, 30.0],
                "PHP Demo",
                MagBookAction::CreateDemoPhp,
                false,
            );
            let imp_x = demo_x - 128.0;
            if job_running {
                draw_mb_btn(
                    &mut ui,
                    &mut screen.targets,
                    [imp_x, iy, 120.0, 30.0],
                    "Cancel Job",
                    MagBookAction::CancelJob,
                    true,
                );
            } else {
                draw_mb_btn(
                    &mut ui,
                    &mut screen.targets,
                    [imp_x, iy, 120.0, 30.0],
                    "Import Folder",
                    MagBookAction::ImportFolder,
                    true,
                );
            }

            let sub_text = if !screen.status.is_empty() {
                screen.status.clone()
            } else {
                format!(
                    "{} book(s) · /magbook create <path> (.pdf/.mp4/.cbz/.zip/code) · /magbook code · /magbook cancel",
                    screen.library.len()
                )
            };
            ui.text_clipped(
                Face::Regular,
                12.0,
                ix,
                iy + 32.0,
                iw,
                t.text_muted,
                &sub_text,
            );

            let list_y = iy + 56.0;
            let list_h = (ph - 108.0).max(100.0);
            let row_h = 56.0;
            let visible_rows = ((list_h / (row_h + 6.0)).floor() as usize).max(1);
            let start = screen.library_scroll.min(screen.library.len());
            let end = (start + visible_rows).min(screen.library.len());

            if screen.library.is_empty() {
                ui.rounded(ix, list_y, iw, 74.0, 12.0, t.surface_dim);
                ui.border(ix, list_y, iw, 74.0, 12.0, t.border);
                ui.text(
                    Face::SemiBold,
                    14.0,
                    ix + 16.0,
                    list_y + 16.0,
                    t.text_primary,
                    "No Mag Books yet",
                );
                ui.text_clipped(
                    Face::Regular,
                    12.0,
                    ix + 16.0,
                    list_y + 40.0,
                    iw - 32.0,
                    t.text_muted,
                    "Click PHP Demo to test live PHP/HTML/JS, open Launcher → Mag Book, or run /magbook create <path>.",
                );
            } else {
                for (offset, book) in screen.library[start..end].iter().enumerate() {
                    let ry = list_y + offset as f32 * (row_h + 6.0);
                    ui.rounded(ix, ry, iw, row_h, 12.0, t.surface_dim);
                    ui.border(ix, ry, iw, row_h, 12.0, t.border);

                    let cloud_x = ix + iw - 74.0;
                    let write_x = cloud_x - 86.0;
                    let read_x = write_x - 74.0;
                    let by = ry + (row_h - 30.0) * 0.5;

                    let title_line = format!("[{}] {}", book.kind_badge(), book.title);
                    ui.text_clipped(
                        Face::SemiBold,
                        14.0,
                        ix + 14.0,
                        ry + 10.0,
                        (read_x - ix - 22.0).max(60.0),
                        t.text_primary,
                        &title_line,
                    );
                    let meta = if book.is_video() {
                        format!("{} · MP4 Video Book (24 FPS)", book.author)
                    } else if book.is_code() {
                        format!(
                            "{} · {} Code Book",
                            book.author,
                            book.code_language.to_ascii_uppercase()
                        )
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
                        ix + 14.0,
                        ry + 31.0,
                        (read_x - ix - 22.0).max(60.0),
                        t.text_muted,
                        &meta,
                    );
                    let open_lbl = if book.is_video() {
                        "Play"
                    } else if book.is_code() {
                        "Open"
                    } else {
                        "Read"
                    };
                    draw_mb_btn(
                        &mut ui,
                        &mut screen.targets,
                        [read_x, by, 68.0, 30.0],
                        open_lbl,
                        MagBookAction::OpenBook(book.book_id.clone()),
                        true,
                    );
                    draw_mb_btn(
                        &mut ui,
                        &mut screen.targets,
                        [write_x, by, 80.0, 30.0],
                        "Write",
                        MagBookAction::WriteBook(book.book_id.clone()),
                        false,
                    );
                    draw_mb_btn(
                        &mut ui,
                        &mut screen.targets,
                        [cloud_x, by, 66.0, 30.0],
                        "Cloud",
                        MagBookAction::CloudSync(book.book_id.clone()),
                        false,
                    );
                }

                if screen.library.len() > visible_rows {
                    let fy = py + ph - 38.0;
                    draw_mb_btn(
                        &mut ui,
                        &mut screen.targets,
                        [ix, fy, 74.0, 28.0],
                        "Prev",
                        MagBookAction::ScrollLibrary(-3),
                        false,
                    );
                    draw_mb_btn(
                        &mut ui,
                        &mut screen.targets,
                        [ix + 82.0, fy, 74.0, 28.0],
                        "Next",
                        MagBookAction::ScrollLibrary(3),
                        false,
                    );
                }
            }
        }

        ui.finish();
    }
}

fn draw_ingame_page_reader(
    ui: &mut Ui,
    state: &MagBookGameState,
    screen: &mut MagBookScreen,
    book: &MagBookData,
    rect: [f32; 4],
) {
    let [px, py, pw, ph] = rect;
    let t = active_theme();
    let header_h = 36.0;
    let footer_h = 40.0;

    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px, py, 86.0, 30.0],
        "< Library",
        MagBookAction::BackToLibrary,
        false,
    );
    let close_x = px + pw - 62.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [close_x, py, 62.0, 30.0],
        "Close",
        MagBookAction::Close,
        false,
    );
    let spread_x = close_x - 66.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [spread_x, py, 60.0, 30.0],
        if screen.two_page_spread {
            "2-Page"
        } else {
            "1-Page"
        },
        MagBookAction::ToggleSpread,
        false,
    );
    let dir_x = spread_x - 52.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [dir_x, py, 46.0, 30.0],
        if screen.right_to_left { "RTL" } else { "LTR" },
        MagBookAction::ToggleRtl,
        false,
    );
    let theme_x = dir_x - 58.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [theme_x, py, 52.0, 30.0],
        if screen.dark_theme { "Dark" } else { "Book" },
        MagBookAction::ToggleTheme,
        false,
    );
    let mut title_end_x = theme_x - 8.0;
    if screen.vanilla_pages.is_some() {
        let van_x = theme_x - 68.0;
        draw_mb_btn(
            ui,
            &mut screen.targets,
            [van_x, py, 62.0, 30.0],
            "Vanilla",
            MagBookAction::OpenVanilla,
            false,
        );
        title_end_x = van_x - 8.0;
    }

    let title_x = px + 94.0;
    let page_str = if screen.two_page_spread && screen.current_page + 1 < book.page_count {
        format!(
            "{} · {}-{}/{}",
            book.title,
            screen.current_page + 1,
            screen.current_page + 2,
            book.page_count
        )
    } else {
        format!(
            "{} · {}/{}",
            book.title,
            screen.current_page + 1,
            book.page_count
        )
    };
    ui.text_clipped(
        Face::SemiBold,
        14.0,
        title_x,
        py + 6.0,
        (title_end_x - title_x).max(40.0),
        t.text_primary,
        &page_str,
    );

    let vp_y = py + header_h;
    let vp_h = (ph - header_h - footer_h - 6.0).max(120.0);
    let vp_bg = if screen.dark_theme {
        rgba(14, 15, 20, 255)
    } else {
        rgba(232, 218, 190, 255)
    };
    ui.rounded(px, vp_y, pw, vp_h, 12.0, vp_bg);
    ui.border(px, vp_y, pw, vp_h, 12.0, t.border);

    screen
        .targets
        .push(([px, vp_y, pw * 0.5, vp_h], MagBookAction::Nav(-1)));
    screen
        .targets
        .push(([px + pw * 0.5, vp_y, pw * 0.5, vp_h], MagBookAction::Nav(1)));

    let visible = screen.visible_pages();
    let zoom = screen.zoom;
    let dark = screen.dark_theme;
    let pad = 10.0;
    let inner_w = (pw - pad * 2.0).max(40.0);
    let inner_h = (vp_h - pad * 2.0).max(40.0);

    ui.set_clip(Some([px + 2.0, vp_y + 2.0, pw - 4.0, vp_h - 4.0]));
    if visible.len() == 2 {
        let gutter = 6.0;
        let slot_w = (inner_w - gutter) * 0.5;
        if !dark {
            ui.rounded(
                px + pw * 0.5 - 2.0,
                vp_y + pad,
                4.0,
                inner_h,
                2.0,
                rgba(110, 92, 65, 90),
            );
        }
        for (i, page_idx) in visible.into_iter().enumerate() {
            let sx = px + pad + i as f32 * (slot_w + gutter);
            draw_ingame_page(
                ui,
                state,
                &book.book_id,
                page_idx,
                if i == 0 {
                    "ingame_mb_p0"
                } else {
                    "ingame_mb_p1"
                },
                [sx, vp_y + pad, slot_w, inner_h],
                zoom,
                dark,
            );
        }
    } else if let Some(&page_idx) = visible.first() {
        draw_ingame_page(
            ui,
            state,
            &book.book_id,
            page_idx,
            "ingame_mb_p0",
            [px + pad, vp_y + pad, inner_w, inner_h],
            zoom,
            dark,
        );
    }
    ui.set_clip(None);

    let fy = py + ph - footer_h + 6.0;
    let nw = 44.0;
    let ng = 6.0;
    let ntot = nw * 4.0 + ng * 3.0;
    let nx = px + (pw - ntot) * 0.5;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [nx, fy, nw, 32.0],
        "|<",
        MagBookAction::Nav(-2),
        false,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [nx + nw + ng, fy, nw, 32.0],
        "<",
        MagBookAction::Nav(-1),
        true,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [nx + (nw + ng) * 2.0, fy, nw, 32.0],
        ">",
        MagBookAction::Nav(1),
        true,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [nx + (nw + ng) * 3.0, fy, nw, 32.0],
        ">|",
        MagBookAction::Nav(2),
        false,
    );

    let zp = px + pw - 34.0;
    let z0 = zp - 58.0;
    let zm = z0 - 38.0;
    let z_lbl = format!("{}%", (zoom * 100.0).round() as i32);
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [zm, fy, 34.0, 32.0],
        "-",
        MagBookAction::Zoom(-50),
        false,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [z0, fy, 54.0, 32.0],
        &z_lbl,
        MagBookAction::Zoom(0),
        false,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [zp, fy, 34.0, 32.0],
        "+",
        MagBookAction::Zoom(50),
        false,
    );
}

fn draw_ingame_video_player(
    ui: &mut Ui,
    screen: &mut MagBookScreen,
    book: &MagBookData,
    rect: [f32; 4],
) {
    let [px, py, pw, ph] = rect;
    let t = active_theme();
    let header_h = 36.0;
    let footer_h = 58.0;

    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px, py, 86.0, 30.0],
        "< Library",
        MagBookAction::BackToLibrary,
        false,
    );
    let close_x = px + pw - 62.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [close_x, py, 62.0, 30.0],
        "Close",
        MagBookAction::Close,
        false,
    );
    let mut title_end = close_x - 8.0;
    if screen.vanilla_pages.is_some() {
        let vx = close_x - 68.0;
        draw_mb_btn(
            ui,
            &mut screen.targets,
            [vx, py, 62.0, 30.0],
            "Vanilla",
            MagBookAction::OpenVanilla,
            false,
        );
        title_end = vx - 8.0;
    }

    let badge = screen
        .video
        .as_ref()
        .and_then(|v| v.player.as_ref())
        .map(|p| {
            let (vw, vh) = p.video_dims();
            format!("{} FPS · {vw}x{vh}", p.fps())
        });
    let title = format!("[MP4] {}", book.title);
    let title_line = match badge {
        Some(b) => format!("{title}  ({b})"),
        None => title,
    };
    ui.text_clipped(
        Face::SemiBold,
        14.0,
        px + 94.0,
        py + 6.0,
        (title_end - (px + 94.0)).max(60.0),
        t.text_primary,
        &title_line,
    );

    let vp_y = py + header_h;
    let vp_h = (ph - header_h - footer_h - 6.0).max(120.0);
    ui.rounded(px, vp_y, pw, vp_h, 12.0, rgba(10, 12, 18, 255));
    ui.border(px, vp_y, pw, vp_h, 12.0, t.border);
    screen
        .targets
        .push(([px, vp_y, pw, vp_h], MagBookAction::VideoTogglePlay));

    if let Some(video) = &screen.video
        && let Some(player) = &video.player
        && let Some(frame) = &player.last_frame
    {
        let pad = 10.0;
        let iw = (pw - pad * 2.0).max(40.0);
        let ih = (vp_h - pad * 2.0).max(40.0);
        let scale = (iw / frame.w as f32).min(ih / frame.h as f32);
        let dw = frame.w as f32 * scale;
        let dh = frame.h as f32 * scale;
        let dx = px + (pw - dw) * 0.5;
        let dy = vp_y + (vp_h - dh) * 0.5;
        let _ = ui.image_slot(
            "ingame_mb_video",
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
        let msg = screen
            .video
            .as_ref()
            .filter(|v| !v.status.is_empty())
            .map(|v| v.status.as_str())
            .unwrap_or("Loading video...");
        let tw = ui.measure(Face::Medium, 13.0, msg);
        ui.text(
            Face::Medium,
            13.0,
            px + (pw - tw) * 0.5,
            vp_y + vp_h * 0.5 - 8.0,
            rgba(184, 196, 212, 255),
            msg,
        );
    }

    let seek_y = py + ph - footer_h + 2.0;
    let time_lbl = screen
        .video
        .as_ref()
        .and_then(|v| v.player.as_ref())
        .map(VideoPlayer::time_label)
        .unwrap_or_else(|| "00:00 / 00:00".to_owned());
    let time_w = 92.0;
    let seek_w = (pw - time_w - 10.0).max(80.0);
    ui.rounded(px, seek_y + 4.0, seek_w, 10.0, 5.0, rgba(37, 45, 61, 255));
    let ratio = screen
        .video
        .as_ref()
        .and_then(|v| v.player.as_ref())
        .map(VideoPlayer::progress_ratio)
        .unwrap_or(0.0);
    ui.rounded(
        px,
        seek_y + 4.0,
        (seek_w * ratio).max(4.0),
        10.0,
        5.0,
        rgba(76, 168, 255, 255),
    );
    let segs = 20usize;
    let seg_w = seek_w / segs as f32;
    for s in 0..segs {
        let pct = ((s * 100) / (segs - 1)) as u8;
        screen.targets.push((
            [px + s as f32 * seg_w, seek_y, seg_w, 18.0],
            MagBookAction::VideoSeekPct(pct),
        ));
    }
    ui.text(
        Face::Medium,
        12.0,
        px + seek_w + 10.0,
        seek_y + 1.0,
        t.text_primary,
        &time_lbl,
    );

    let btn_y = seek_y + 22.0;
    let playing = screen
        .video
        .as_ref()
        .and_then(|v| v.player.as_ref())
        .is_some_and(VideoPlayer::is_playing);
    let looping = screen
        .video
        .as_ref()
        .and_then(|v| v.player.as_ref())
        .is_some_and(VideoPlayer::is_looping);
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px, btn_y, 76.0, 32.0],
        if playing { "Pause" } else { "Play" },
        MagBookAction::VideoTogglePlay,
        true,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px + 82.0, btn_y, 78.0, 32.0],
        "Restart",
        MagBookAction::VideoRestart,
        false,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px + 166.0, btn_y, 88.0, 32.0],
        if looping { "Loop: ON" } else { "Loop: OFF" },
        MagBookAction::VideoToggleLoop,
        false,
    );
}

fn draw_ingame_code_reader(
    ui: &mut Ui,
    screen: &mut MagBookScreen,
    book: &MagBookData,
    rect: [f32; 4],
) {
    let [px, py, pw, ph] = rect;
    let t = active_theme();
    let header_h = 36.0;
    let footer_h = 40.0;

    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px, py, 86.0, 30.0],
        "< Library",
        MagBookAction::BackToLibrary,
        false,
    );
    let mut right_edge = px + pw;
    right_edge -= 62.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [right_edge, py, 62.0, 30.0],
        "Close",
        MagBookAction::Close,
        false,
    );
    right_edge -= 6.0;

    if screen.vanilla_pages.is_some() {
        right_edge -= 62.0;
        draw_mb_btn(
            ui,
            &mut screen.targets,
            [right_edge, py, 62.0, 30.0],
            "Vanilla",
            MagBookAction::OpenVanilla,
            false,
        );
        right_edge -= 6.0;
    }

    right_edge -= 54.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [right_edge, py, 54.0, 30.0],
        "Copy",
        MagBookAction::CodeCopy,
        false,
    );
    right_edge -= 6.0;

    let (lang, run_mode, executable) = screen
        .code
        .as_ref()
        .map(|c| {
            (
                c.language.clone(),
                c.run_mode,
                sandbox::is_executable_language(&c.language),
            )
        })
        .unwrap_or_else(|| ("php".to_owned(), false, true));

    if executable {
        if run_mode {
            right_edge -= 66.0;
            draw_mb_btn(
                ui,
                &mut screen.targets,
                [right_edge, py, 66.0, 30.0],
                "Re-run",
                MagBookAction::CodeRerun,
                false,
            );
            right_edge -= 6.0;
        }
        right_edge -= 88.0;
        draw_mb_btn(
            ui,
            &mut screen.targets,
            [right_edge, py, 88.0, 30.0],
            if run_mode { "View Code" } else { "Run Live" },
            MagBookAction::CodeToggleRun,
            !run_mode,
        );
        right_edge -= 8.0;
    }

    let title = format!(
        "{} {}",
        if run_mode {
            format!("[LIVE {}]", lang.to_ascii_uppercase())
        } else {
            format!("[{}]", lang.to_ascii_uppercase())
        },
        book.title
    );
    ui.text_clipped(
        Face::SemiBold,
        14.0,
        px + 94.0,
        py + 6.0,
        (right_edge - (px + 94.0)).max(50.0),
        if run_mode {
            rgba(126, 231, 135, 255)
        } else {
            t.text_primary
        },
        &title,
    );

    let vp_y = py + header_h;
    let vp_h = (ph - header_h - footer_h - 6.0).max(120.0);
    let border_col = if run_mode {
        rgba(63, 185, 80, 255)
    } else {
        rgba(48, 54, 61, 255)
    };

    if let Some(cv) = &screen.code {
        if cv.run_mode {
            let bg = cv
                .engine
                .as_ref()
                .filter(|e| e.has_html_view)
                .map(|e| argb_to_u32(e.body_bg_color))
                .unwrap_or_else(|| rgba(11, 15, 23, 255));
            ui.rounded(px, vp_y, pw, vp_h, 12.0, bg);
            ui.border(px, vp_y, pw, vp_h, 12.0, border_col);

            ui.set_clip(Some([px + 4.0, vp_y + 4.0, pw - 8.0, vp_h - 8.0]));
            if let Some(eng) = &cv.engine {
                let mut cy = vp_y + 10.0 - cv.run_scroll;
                let pad_x = px + 14.0;
                let cw = (pw - 28.0).max(60.0);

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
                        cy = draw_dom_element_ingame(
                            ui,
                            &mut screen.targets,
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
            ui.rounded(px, vp_y, pw, vp_h, 12.0, rgba(13, 17, 23, 255));
            ui.border(px, vp_y, pw, vp_h, 12.0, border_col);
            let gutter_w = 38.0;
            ui.rounded(
                px + 1.0,
                vp_y + 1.0,
                gutter_w,
                vp_h - 2.0,
                10.0,
                rgba(19, 24, 32, 255),
            );
            if cv.loading && cv.lines.is_empty() {
                let msg = "Loading code from Mag Book v2 cloud...";
                let tw = ui.measure(Face::Medium, 12.5, msg);
                ui.text(
                    Face::Medium,
                    12.5,
                    px + (pw - tw) * 0.5,
                    vp_y + vp_h * 0.5 - 8.0,
                    rgba(139, 148, 158, 255),
                    msg,
                );
            } else {
                let line_h = 16.0;
                let visible = ((vp_h - 16.0) / line_h).floor().max(1.0) as usize;
                let max_x = px + pw - 10.0;
                ui.set_clip(Some([px + 2.0, vp_y + 4.0, pw - 4.0, vp_h - 8.0]));
                let mut ly = vp_y + 8.0;
                for idx in cv.scroll_line..(cv.scroll_line + visible).min(cv.lines.len()) {
                    let num = format!("{}", idx + 1);
                    let nw = ui.measure(Face::Regular, 11.0, &num);
                    ui.text(
                        Face::Regular,
                        11.0,
                        px + gutter_w - nw - 6.0,
                        ly + 1.0,
                        rgba(110, 118, 129, 255),
                        &num,
                    );
                    let toks = tokenize_line(&cv.lines[idx], &cv.language);
                    let mut cx = px + gutter_w + 8.0;
                    for tok in toks {
                        if cx >= max_x {
                            break;
                        }
                        let col = argb_to_u32(tok.dark_color);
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
    }

    let fy = py + ph - footer_h + 6.0;
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px, fy, 74.0, 32.0],
        "Scroll Up",
        MagBookAction::CodeScroll(-1),
        false,
    );
    draw_mb_btn(
        ui,
        &mut screen.targets,
        [px + 80.0, fy, 84.0, 32.0],
        "Scroll Dn",
        MagBookAction::CodeScroll(1),
        false,
    );
    let info = screen
        .code
        .as_ref()
        .map(|cv| {
            if !cv.status.is_empty() {
                cv.status.clone()
            } else if cv.run_mode {
                "Sandbox Active · Click buttons or scroll".to_owned()
            } else {
                format!("{} line(s)", cv.lines.len())
            }
        })
        .unwrap_or_default();
    ui.text_clipped(
        Face::Regular,
        12.0,
        px + 174.0,
        fy + 9.0,
        (pw - 180.0).max(40.0),
        t.text_muted,
        &info,
    );
}

fn argb_to_u32(argb: u32) -> u32 {
    let [r, g, b, a] = argb_to_rgba_f32(argb);
    rgba(
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
        (a * 255.0).round() as u8,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_dom_element_ingame(
    ui: &mut Ui,
    targets: &mut Vec<([f32; 4], MagBookAction)>,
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
                .map(argb_to_u32)
                .unwrap_or_else(|| rgba(31, 78, 130, 255));
            let fg = custom_fg
                .map(argb_to_u32)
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
            targets.push(([bx, by, btn_w, btn_h], MagBookAction::CodeClickDom(idx)));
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
                .map(argb_to_u32)
                .unwrap_or_else(|| rgba(88, 166, 255, 255));
            ui.text_clipped(Face::Medium, 12.5, lx, y, max_w, fg, label);
            targets.push((
                [lx, y, lw.max(24.0), 18.0],
                MagBookAction::CodeClickDom(idx),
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
    let fg = argb_to_u32(custom_fg.unwrap_or(default_fg));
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
            .map(argb_to_u32)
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

#[allow(clippy::too_many_arguments)]
fn draw_ingame_page(
    ui: &mut Ui,
    state: &MagBookGameState,
    book_id: &str,
    page_index: u32,
    slot_key: &str,
    rect: [f32; 4],
    zoom: f32,
    dark: bool,
) {
    let [bx, by, bw, bh] = rect;
    let key = (book_id.to_owned(), page_index);
    if let Some(page) = state.pages.get(&key) {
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
        let msg = if state.missing_pages.contains(&key) {
            "Page unavailable"
        } else {
            "Loading page..."
        };
        let fg = if dark {
            rgba(205, 210, 220, 255)
        } else {
            rgba(60, 48, 34, 255)
        };
        let tw = ui.measure(Face::Medium, 13.0, msg);
        ui.text(
            Face::Medium,
            13.0,
            bx + (bw - tw) * 0.5,
            by + bh * 0.5 - 8.0,
            fg,
            msg,
        );
    }
}

fn draw_mb_btn(
    ui: &mut Ui,
    targets: &mut Vec<([f32; 4], MagBookAction)>,
    rect: [f32; 4],
    label: &str,
    action: MagBookAction,
    accent: bool,
) {
    let [x, y, w, h] = rect;
    let t = active_theme();
    let bg = if accent { t.accent } else { t.surface_bright };
    ui.rounded(x, y, w, h, 9.0, bg);
    if !accent {
        ui.border(x, y, w, h, 9.0, t.border);
    }
    let fitted = ui.fit_text(Face::Medium, 12.0, label, (w - 10.0).max(12.0));
    let tw = ui.measure(Face::Medium, 12.0, &fitted);
    ui.text(
        Face::Medium,
        12.0,
        x + (w - tw) * 0.5,
        y + (h - 16.0) * 0.5,
        if accent { t.on_accent } else { t.text_primary },
        &fitted,
    );
    targets.push((rect, action));
}
