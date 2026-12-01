//! In-game Mag Book HD Reader, Library overlay, `/magbook` commands, vanilla Written Book
//! interception, Cloud Backend streaming, and Fabric/Paper companion plugin wire support.
use super::super::{Game, books::BookScreen, chat::PLAYER_NAME};
use horizon_client::{
    android_control_theme::{Face, Ui, active_theme},
    hud::{HudBatch, rgba},
    item_data::WrittenBook,
    items::ItemStack,
    magbook::{
        self, ConversionOptions, MagBookData, VanillaVolume, decode_page_rgba,
        net::{self as mb_net, PageChunkAssembler},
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
    sync::mpsc,
    time::{Duration, Instant},
};
use winit::keyboard::KeyCode;

const PAGE_SLOT_MAX_W: u32 = 460;
const PAGE_SLOT_MAX_H: u32 = 660;
const BOOK_EDIT_INTERVAL: Duration = Duration::from_millis(1650);
const OFFHAND_PACKET_SLOT: usize = 40;

#[derive(Clone, Debug)]
pub(in crate::game) enum MagBookAction {
    Close,
    BackToLibrary,
    OpenBook(String),
    WriteBook(String),
    CloudSync(String),
    ImportFolder,
    Nav(i8),
    ToggleSpread,
    ToggleRtl,
    ToggleTheme,
    Zoom(i32),
    OpenVanilla,
    ScrollLibrary(i32),
}

pub(in crate::game) struct MagBookScreen {
    pub book: Option<MagBookData>,
    pub current_page: u32,
    pub right_to_left: bool,
    pub two_page_spread: bool,
    pub dark_theme: bool,
    pub zoom: f32,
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
        if book.page_count == 0 {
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
    ReadyToBind {
        book: MagBookData,
        volumes: Vec<VanillaVolume>,
    },
}

pub(in crate::game) struct MagBookGameState {
    pub server_mode: i32,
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

    pub(in crate::game) fn tick_magbook(&mut self) {
        while let Ok(ev) = self.extras.magbook.rx.try_recv() {
            match ev {
                WorkerEvent::Chat(msg) => self.magbook_chat(msg),
                WorkerEvent::OpenCloudBook {
                    book,
                    fallback_pages,
                } => {
                    if let Some(data) = book {
                        self.open_magbook_reader(data, Some(fallback_pages));
                    } else {
                        self.magbook_chat(
                            "Book not found on cloud yet — opening vanilla Braille view.",
                        );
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
                WorkerEvent::ReadyToBind { book, volumes } => {
                    self.bind_magbook_volumes(&book, volumes);
                }
            }
        }

        // Drain rate-limited ServerboundEditBookPacket queue (Paper/Spigot 1.65s spacing).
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
            // Singleplayer: add signed Written Book(s) directly to inventory.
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
                "Created {} Written Book(s) for '{}' ({} pages). Right-click for HD reader, Shift+Right-click for Braille.",
                added, book.title, book.page_count
            ));
            return;
        }

        // Multiplayer with Fabric/Paper Mag Book companion plugin:
        if self.extras.magbook.server_mode != 0 {
            let payload = mb_net::encode_give_manga_book(book, true);
            self.send(S::CustomPayload(CustomPayload {
                channel: mb_net::CH_GIVE_MANGA_BOOK.to_owned(),
                data: payload,
            }));
            self.upload_magbook_to_server_chunks(book);
            self.magbook_chat(format!(
                "Requested HD Mag Book '{}' from server & syncing pages...",
                book.title
            ));
            return;
        }

        // Zero-plugin multiplayer: write Braille volumes to hotbar Book & Quills + sync to Cloud Backend!
        let slots = self.find_hotbar_book_and_quill_slots();
        if slots.is_empty() {
            self.magbook_chat(
                "Put a vanilla Book and Quill in your hotbar (slots 1-9) to write manga on this server!",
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
        if magbook::load_cloud_config(&dir).is_active() {
            self.spawn_cloud_upload(book.clone());
        }
        if count < volumes.len() {
            self.magbook_chat(format!(
                "Signing {count} of {} volume(s) (put more Book & Quills in hotbar for remaining volumes).",
                volumes.len()
            ));
        } else {
            self.magbook_chat(format!(
                "Signing {count} Written Book(s) for '{}'! Right-click for HD reader, Shift+Right-click for vanilla Braille.",
                book.title
            ));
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
            let chunks = PageChunkAssembler::split(&bytes);
            let total = chunks.len() as u32;
            for (c_idx, data) in chunks.into_iter().enumerate() {
                let wire =
                    mb_net::encode_page_chunk(&book.book_id, page_idx, c_idx as u32, total, &data);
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
            self.magbook_chat("Loading HD manga from cloud...");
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

    /// Handles incoming `mangabook:*` custom payloads from Fabric or Paper servers.
    pub(in crate::game) fn handle_magbook_payload(&mut self, channel: &str, data: &[u8]) {
        if !magbook::enabled() {
            return;
        }
        let dir = game_dir();
        match channel {
            mb_net::CH_SERVER_HELLO => {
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
            mb_net::CH_SEND_PAGE_CHUNK => {
                if let Some(chunk) = mb_net::decode_page_chunk(data) {
                    let book_id = chunk.book_id.clone();
                    let page_index = chunk.page_index;
                    if let Some(png) = self.extras.magbook.assembler.accept(chunk) {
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
        let screen = MagBookScreen::reader(book, vanilla_pages);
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
                        "Usage: /magbook create <path to .cbz/.zip/.pdf/image/folder>",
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
                    "Usage: /magbook [library | read <name> | give <name> | create <path> | import | backend [url|on|off] | enable | disable]",
                );
            }
        }
    }

    fn spawn_bind_existing_book(&mut self, book: MagBookData) {
        self.magbook_chat(format!("Preparing '{}' for Minecraft book...", book.title));
        let dir = game_dir();
        let tx = self.extras.magbook.tx.clone();
        std::thread::spawn(move || match magbook::build_vanilla_volumes(&dir, &book) {
            Ok(volumes) => {
                let _ = tx.send(WorkerEvent::ReadyToBind { book, volumes });
            }
            Err(err) => {
                let _ = tx.send(WorkerEvent::Chat(format!("Failed preparing book: {err}")));
            }
        });
    }

    fn spawn_convert_and_bind(&mut self, path: PathBuf) {
        let title = magbook::derive_default_title(&path);
        self.magbook_chat(format!("Converting '{title}'..."));
        let dir = game_dir();
        let tx = self.extras.magbook.tx.clone();
        std::thread::spawn(move || {
            let opts = ConversionOptions::defaults(title, PLAYER_NAME);
            match magbook::convert_path(&dir, &path, &opts, None) {
                Ok(book) => match magbook::build_vanilla_volumes(&dir, &book) {
                    Ok(volumes) => {
                        let _ = tx.send(WorkerEvent::ReadyToBind { book, volumes });
                    }
                    Err(err) => {
                        let _ = tx.send(WorkerEvent::Chat(format!(
                            "Converted, but export failed: {err}"
                        )));
                    }
                },
                Err(err) => {
                    let _ = tx.send(WorkerEvent::Chat(format!("Conversion failed: {err}")));
                }
            }
        });
    }

    fn spawn_import_folder(&mut self) {
        let dir = game_dir();
        let items = magbook::find_importable_items(&dir);
        if items.is_empty() {
            self.magbook_chat(format!(
                "Import folder is empty. Place .cbz, .zip, .pdf, or images in {}",
                magbook::import_dir(&dir).display()
            ));
            return;
        }
        self.magbook_chat(format!(
            "Converting {} item(s) from import folder...",
            items.len()
        ));
        let tx = self.extras.magbook.tx.clone();
        std::thread::spawn(move || {
            let mut count = 0usize;
            for item in items {
                let title = magbook::derive_default_title(&item);
                let opts = ConversionOptions::defaults(title, PLAYER_NAME);
                if let Ok(book) = magbook::convert_path(&dir, &item, &opts, None) {
                    count += 1;
                    if let Ok(volumes) = magbook::build_vanilla_volumes(&dir, &book) {
                        let _ = tx.send(WorkerEvent::ReadyToBind { book, volumes });
                    }
                }
            }
            let _ = tx.send(WorkerEvent::Chat(format!(
                "Import finished ({count} book(s) converted)."
            )));
        });
    }

    pub(in crate::game) fn magbook_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Escape => {
                self.persist_magbook_reading_state();
                self.close_book();
            }
            KeyCode::ArrowLeft | KeyCode::KeyA => self.magbook_apply_action(MagBookAction::Nav(-1)),
            KeyCode::ArrowRight | KeyCode::KeyD => self.magbook_apply_action(MagBookAction::Nav(1)),
            KeyCode::Home => self.magbook_apply_action(MagBookAction::Nav(-2)),
            KeyCode::End => self.magbook_apply_action(MagBookAction::Nav(2)),
            KeyCode::KeyS => self.magbook_apply_action(MagBookAction::ToggleSpread),
            KeyCode::KeyR => self.magbook_apply_action(MagBookAction::ToggleRtl),
            KeyCode::KeyT => self.magbook_apply_action(MagBookAction::ToggleTheme),
            KeyCode::Equal | KeyCode::NumpadAdd => {
                self.magbook_apply_action(MagBookAction::Zoom(25));
            }
            KeyCode::Minus | KeyCode::NumpadSubtract => {
                self.magbook_apply_action(MagBookAction::Zoom(-25));
            }
            KeyCode::Digit0 | KeyCode::Numpad0 => {
                self.magbook_apply_action(MagBookAction::Zoom(0));
            }
            _ => {}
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
                        screen.status = "Uploading HD pages to Cloud Backend...".into();
                    }
                }
            }
            MagBookAction::ImportFolder => {
                self.close_book();
                self.spawn_import_folder();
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
                        s.zoom = (s.zoom + pct as f32 / 100.0).clamp(1.0, 2.5);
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
        }
    }

    pub(in crate::game) fn draw_magbook_screen(&mut self, batch: &mut HudBatch) {
        self.prefetch_magbook_pages();
        let cursor = self.cursor;
        let atlas = &self.gui.atlas;
        let mut ui = Ui::new(atlas, batch, cursor);
        let t = active_theme();

        // Dim backdrop
        ui.rounded(0.0, 0.0, ui.w, ui.h, 0.0, rgba(8, 10, 14, 224));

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
            // --- HD Reader View ---
            let header_h = 36.0;
            let footer_h = 40.0;

            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [px, py, 86.0, 30.0],
                "< Library",
                MagBookAction::BackToLibrary,
                false,
            );
            let close_x = px + pw - 62.0;
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [close_x, py, 62.0, 30.0],
                "Close",
                MagBookAction::Close,
                false,
            );
            let spread_x = close_x - 66.0;
            draw_mb_btn(
                &mut ui,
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
                &mut ui,
                &mut screen.targets,
                [dir_x, py, 46.0, 30.0],
                if screen.right_to_left { "RTL" } else { "LTR" },
                MagBookAction::ToggleRtl,
                false,
            );
            let theme_x = dir_x - 58.0;
            draw_mb_btn(
                &mut ui,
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
                    &mut ui,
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

            // Viewport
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
                        &mut ui,
                        &self.extras.magbook,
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
                    &mut ui,
                    &self.extras.magbook,
                    &book.book_id,
                    page_idx,
                    "ingame_mb_p0",
                    [px + pad, vp_y + pad, inner_w, inner_h],
                    zoom,
                    dark,
                );
            }
            ui.set_clip(None);

            // Footer
            let fy = py + ph - footer_h + 6.0;
            let nw = 44.0;
            let ng = 6.0;
            let ntot = nw * 4.0 + ng * 3.0;
            let nx = px + (pw - ntot) * 0.5;
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [nx, fy, nw, 32.0],
                "|<",
                MagBookAction::Nav(-2),
                false,
            );
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [nx + nw + ng, fy, nw, 32.0],
                "<",
                MagBookAction::Nav(-1),
                true,
            );
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [nx + (nw + ng) * 2.0, fy, nw, 32.0],
                ">",
                MagBookAction::Nav(1),
                true,
            );
            draw_mb_btn(
                &mut ui,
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
                &mut ui,
                &mut screen.targets,
                [zm, fy, 34.0, 32.0],
                "-",
                MagBookAction::Zoom(-25),
                false,
            );
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [z0, fy, 54.0, 32.0],
                &z_lbl,
                MagBookAction::Zoom(0),
                false,
            );
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [zp, fy, 34.0, 32.0],
                "+",
                MagBookAction::Zoom(25),
                false,
            );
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
                "Mag Book Library",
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
            draw_mb_btn(
                &mut ui,
                &mut screen.targets,
                [close_x - 134.0, iy, 126.0, 30.0],
                "Import Folder",
                MagBookAction::ImportFolder,
                true,
            );

            let sub_text = if !screen.status.is_empty() {
                screen.status.clone()
            } else {
                format!(
                    "{} book(s) · Use /magbook create <path> or StarSky Launcher → Mag Book to import .cbz/.zip/.pdf",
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
                    "Open the Launcher's Mag Book tab to pick .cbz/.zip/.pdf/images, or run /magbook create <path>.",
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

                    ui.text_clipped(
                        Face::SemiBold,
                        14.0,
                        ix + 14.0,
                        ry + 10.0,
                        (read_x - ix - 22.0).max(60.0),
                        t.text_primary,
                        &book.title,
                    );
                    let meta = format!(
                        "{} · {} page(s) · {}",
                        book.author,
                        book.page_count,
                        if book.right_to_left { "RTL" } else { "LTR" }
                    );
                    ui.text_clipped(
                        Face::Regular,
                        11.5,
                        ix + 14.0,
                        ry + 31.0,
                        (read_x - ix - 22.0).max(60.0),
                        t.text_muted,
                        &meta,
                    );
                    draw_mb_btn(
                        &mut ui,
                        &mut screen.targets,
                        [read_x, by, 68.0, 30.0],
                        "Read",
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

        // Flush any newly uploaded UI atlas patches onto the HUD renderer queue.
        ui.finish();
    }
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
