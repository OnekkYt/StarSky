//! Integrated Mag Book creator, library, cloud sync, and HD reader inside StarSky's Android launcher.
use super::pages::{Action, button_rounded};
use crate::ha_launcher::client::{
    hud::rgba,
    ui_theme::{Face, Ui, active_theme, color},
};
use crate::magbook::{self, ConversionOptions, MagBookData, decode_page_rgba};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
};

const PAGE_SLOT_MAX_W: u32 = 460;
const PAGE_SLOT_MAX_H: u32 = 660;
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
}

struct ReaderState {
    book: MagBookData,
    current_page: u32,
    right_to_left: bool,
    two_page_spread: bool,
    dark_theme: bool,
    zoom: f32,
}

impl ReaderState {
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
    reader: Option<ReaderState>,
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
        self.busy || !self.loading_pages.is_empty()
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
            }
        }
        changed
    }

    pub fn import_file(&mut self, game_home: &Path) {
        let target = magbook::import_dir(game_home);
        match crate::ha_launcher::documents::begin_into_dir(target) {
            Ok(()) => {
                self.status = "Choose a .cbz, .zip, .pdf, or image file to import.".into();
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
                "Import folder is empty. Tap Import File or place .cbz/.zip/.pdf/images in {}",
                magbook::import_dir(&game_home).display()
            );
            return;
        }
        self.busy = true;
        self.status = format!("Converting {} item(s)...", items.len());
        let tx = self.tx.clone();
        let rtl = self.opt_rtl;
        let spread = self.opt_spread;
        let split_tall = self.opt_split_tall;
        let split_wide = self.opt_split_wide;
        let trim = self.opt_trim_margins;
        std::thread::spawn(move || {
            let mut created = 0usize;
            let mut last_err = None;
            let total_items = items.len();
            for (idx, path) in items.into_iter().enumerate() {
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
                match magbook::convert_path(&game_home, &path, &opts, Some(&mut cb)) {
                    Ok(_) => created += 1,
                    Err(err) => last_err = Some(err),
                }
            }
            let message = if created > 0 {
                format!("Converted {created} book(s) into your Mag Book library!")
            } else {
                last_err.unwrap_or_else(|| "No valid pages found in import folder.".into())
            };
            let _ = tx.send(WorkerMsg::Converted { created, message });
        });
    }

    pub fn open_book(&mut self, game_home: &Path, book_id: &str) {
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
        self.reader = Some(ReaderState::open(book));
        self.prefetch_visible(game_home);
    }

    pub fn close_reader(&mut self, game_home: &Path) {
        self.save_reader_state(game_home);
        self.reader = None;
        self.refresh(game_home);
    }

    fn save_reader_state(&self, game_home: &Path) {
        if let Some(r) = &self.reader {
            let updated =
                r.book
                    .with_reading_state(r.current_page, r.right_to_left, r.two_page_spread);
            let _ = magbook::save_metadata(game_home, &updated);
        }
    }

    pub fn delete_book(&mut self, game_home: &Path, book_id: &str) {
        if self
            .reader
            .as_ref()
            .is_some_and(|r| r.book.book_id == book_id)
        {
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
        self.status = format!("Uploading '{}' to Cloud Backend...", book.title);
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
        let changed = if let Some(r) = &mut self.reader {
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
        if let Some(r) = &mut self.reader {
            r.two_page_spread = !r.two_page_spread;
            r.current_page = r.clamp_page(r.current_page);
            r.zoom = 1.0;
        }
        self.save_reader_state(game_home);
        self.prefetch_visible(game_home);
    }

    pub fn reader_toggle_rtl(&mut self, game_home: &Path) {
        if let Some(r) = &mut self.reader {
            r.right_to_left = !r.right_to_left;
        }
        self.save_reader_state(game_home);
        self.prefetch_visible(game_home);
    }

    pub fn reader_toggle_theme(&mut self) {
        if let Some(r) = &mut self.reader {
            r.dark_theme = !r.dark_theme;
        }
    }

    pub fn reader_zoom(&mut self, delta: f32) {
        if let Some(r) = &mut self.reader {
            if delta == 0.0 {
                r.zoom = 1.0;
            } else {
                r.zoom = (r.zoom + delta).clamp(1.0, 2.5);
            }
        }
    }

    fn prefetch_visible(&mut self, game_home: &Path) {
        let Some(r) = &self.reader else {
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
        if self.reader.is_some() {
            self.prefetch_visible(game_home);
            self.draw_reader(ui, targets, x, w, top_y);
        } else {
            self.draw_library(ui, targets, list_targets, scroll, x, w, top_y);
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
            "Mag Book",
        );
        ui.text_clipped(
            Face::Regular,
            12.0,
            x,
            top_y + 24.0,
            w,
            theme.text_muted,
            "Convert .cbz, .zip, .pdf & images into HD Minecraft books",
        );

        // Top action bar: Import File | Convert Import Folder | Refresh
        let bar_y = top_y + 48.0;
        let btn_h = 34.0;
        let gap = 8.0;
        let import_w = (w * 0.34).clamp(112.0, 168.0);
        let conv_w = (w * 0.42).clamp(124.0, 210.0);
        let ref_w = (w - import_w - conv_w - gap * 2.0).max(70.0);

        button_rounded(
            ui,
            targets,
            [x, bar_y, import_w, btn_h],
            "Import File",
            Action::MagBookImportFile,
            true,
            10.0,
        );
        let conv_label = if self.busy {
            "Working...".to_owned()
        } else if self.import_count > 0 {
            format!("Convert ({})", self.import_count)
        } else {
            "Convert Folder".to_owned()
        };
        button_rounded(
            ui,
            targets,
            [x + import_w + gap, bar_y, conv_w, btn_h],
            &conv_label,
            Action::MagBookConvertImport,
            self.import_count > 0 && !self.busy,
            10.0,
        );
        button_rounded(
            ui,
            targets,
            [x + import_w + conv_w + gap * 2.0, bar_y, ref_w, btn_h],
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
            "Files ready in mangabook/import/ — tap Convert to build HD books."
        } else {
            "In-game: use /magbook or right-click a Mag Book Written Book for HD reading."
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
                "Your Mag Book library is empty",
            );
            ui.text_clipped(
                Face::Regular,
                12.0,
                x + 16.0,
                list_top + 44.0,
                w - 32.0,
                theme.text_muted,
                "Tap Import File above to pick a .cbz, .zip, .pdf, or image, then tap Convert.",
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

            // Cover thumbnail
            let tx = x + 10.0;
            let ty = cy + 8.0;
            let tw = 48.0;
            let th = 68.0;
            ui.rounded(tx, ty, tw, th, 8.0, theme.surface);
            if let Some(Some((iw, ih, rgba))) = self.thumbs.get(&book.book_id) {
                let key = format!("mb_thumb_{}", book.book_id);
                let _ = ui.image(&key, *iw, *ih, rgba, tx, ty, tw, th);
            }

            // Action buttons on right
            let del_w = 58.0;
            let cloud_w = 64.0;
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
            let meta = format!(
                "{} · {} page(s) · {}",
                book.author,
                book.page_count,
                if book.right_to_left { "RTL" } else { "LTR" }
            );
            ui.text_clipped(
                Face::Regular,
                11.5,
                info_x,
                cy + 36.0,
                info_w,
                theme.text_muted,
                &meta,
            );
            let progress_line = format!(
                "Page {}/{} · {}",
                (book.current_page + 1).min(book.page_count),
                book.page_count,
                if book.two_page_spread {
                    "2-Page"
                } else {
                    "1-Page"
                }
            );
            ui.text_clipped(
                Face::Regular,
                11.0,
                info_x,
                cy + 55.0,
                info_w,
                theme.text_muted,
                &progress_line,
            );

            button_rounded(
                ui,
                list_targets,
                [read_x, by, read_w, bh],
                "Read",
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

    fn draw_reader(
        &mut self,
        ui: &mut Ui,
        targets: &mut Vec<([f32; 4], Action)>,
        x: f32,
        w: f32,
        top_y: f32,
    ) {
        let Some(reader) = &self.reader else {
            return;
        };
        let theme = active_theme();
        let bottom_y = (ui.h - 10.0).max(top_y + 180.0);
        let header_h = 36.0;
        let footer_h = 40.0;

        // Header bar: Back | Title + Page counter | Theme | RTL | Spread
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

        // Viewport background (Parchment Book vs Dark Theater)
        let vp_y = top_y + header_h;
        let vp_h = (bottom_y - footer_h - vp_y - 6.0).max(120.0);
        let vp_bg = if reader.dark_theme {
            rgba(14, 15, 20, 255)
        } else {
            rgba(232, 218, 190, 255)
        };
        ui.rounded(x, vp_y, w, vp_h, 12.0, vp_bg);
        ui.border(x, vp_y, w, vp_h, 12.0, theme.border);

        // Tap left/right half of viewport to turn pages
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
                // Book spine shadow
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

        // Footer controls: |<  <  >  >|   and   -  100%  +
        let fy = bottom_y - footer_h + 4.0;
        let nav_w = 40.0;
        let nav_gap = 6.0;
        let nav_total = nav_w * 4.0 + nav_gap * 3.0;
        let nav_x = x + (w - nav_total) * 0.5 - 48.0;
        let nav_x = nav_x.max(x);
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
            Action::MagBookReaderZoom(-25),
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
            Action::MagBookReaderZoom(25),
            false,
            8.0,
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
