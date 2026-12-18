use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::Terminal;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Padding, Paragraph, Scrollbar,
    ScrollbarOrientation, ScrollbarState, Wrap,
};

use crate::history::HistoryEntry;
use crate::site::{Chapter, Site, Story, StoryKind, find_site, first_site_of_kind, registry};

mod comic_graphics;
use comic_graphics::{ComicGraphics, ImagePlacement};

type SiteStory = (&'static str, Story);

// ===================== Theme Palette =====================
// Thiết kế giữ nền terminal trong suốt (Color::Reset) để không đè wallpaper,
// kết hợp bảng màu Tokyo Night / Catppuccin tươi sáng, độ tương phản cao.
mod theme {
    use ratatui::style::Color;

    pub const BG_MODAL: Color = Color::Rgb(20, 25, 42);
    pub const BG_HEADER: Color = Color::Rgb(24, 31, 52);
    pub const BG_SELECTED: Color = Color::Rgb(38, 54, 92);
    pub const BG_TAB_ACTIVE: Color = Color::Rgb(110, 206, 255);
    pub const FG_TAB_ACTIVE: Color = Color::Rgb(15, 20, 34);
    pub const BG_TAB_INACTIVE: Color = Color::Rgb(30, 38, 62);
    pub const BG_BTN: Color = Color::Rgb(36, 48, 78);
    pub const BG_BTN_ACCENT: Color = Color::Rgb(76, 52, 118);
    pub const BG_BTN_OK: Color = Color::Rgb(32, 84, 62);
    pub const BG_BTN_DANGER: Color = Color::Rgb(112, 38, 58);
    pub const BG_KEYCAP: Color = Color::Rgb(42, 52, 80);

    pub const CYAN: Color = Color::Rgb(125, 207, 255);
    pub const GOLD: Color = Color::Rgb(240, 198, 116);
    pub const LAVENDER: Color = Color::Rgb(187, 154, 247);
    pub const MINT: Color = Color::Rgb(158, 206, 106);
    pub const TEAL: Color = Color::Rgb(115, 218, 202);
    pub const CORAL: Color = Color::Rgb(247, 118, 142);
    pub const ORANGE: Color = Color::Rgb(255, 158, 100);

    pub const TEXT_PRIMARY: Color = Color::Rgb(232, 236, 248);
    pub const TEXT_READER: Color = Color::Rgb(226, 230, 242);
    pub const TEXT_MUTED: Color = Color::Rgb(142, 154, 182);
    pub const TEXT_DIM: Color = Color::Rgb(96, 108, 136);

    pub const BORDER: Color = Color::Rgb(82, 104, 148);
    pub const BORDER_FOCUS: Color = Color::Rgb(125, 207, 255);
    pub const BORDER_MODAL: Color = Color::Rgb(187, 154, 247);
}

const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const DOUBLE_CLICK_MS: u128 = 450;
const AUTO_FILL_MAX_PAGES: usize = 4;
const PREFETCH_MARGIN: usize = 6;
const PARALLEL_PAGES: usize = 6;
const SEARCH_MAX_PAGES: usize = 8;

// ===================== Async Messages =====================

enum Msg {
    UpdateAvailable(String),
    Listings {
        site_id: &'static str,
        listings: Vec<(String, String)>,
    },
    Browse {
        request_id: u64,
        listing: usize,
        page: usize,
        append: bool,
        auto_fill: bool,
        result: std::result::Result<(Vec<Story>, usize), String>,
    },
    SearchPage {
        request_id: u64,
        query: String,
        append: bool,
        done: bool,
        result: std::result::Result<Vec<SiteStory>, String>,
        back: Option<Back>,
    },
    ChaptersFirst {
        request_id: u64,
        result: std::result::Result<(Vec<Chapter>, usize), String>,
    },
    ChaptersBatch {
        story_req_id: u64,
        chapters: Vec<Chapter>,
        loaded_pages: usize,
        total_pages: usize,
        done: bool,
    },
    Chapter {
        story_req_id: u64,
        index: usize,
        result: std::result::Result<String, String>,
    },
    /// Danh sách URL ảnh của một chương truyện tranh vừa tải xong.
    ComicImages {
        request_id: u64,
        result: std::result::Result<Vec<String>, String>,
    },
    /// Một trang ảnh truyện tranh đã được tải và chuẩn bị để hiển thị.
    ComicPage {
        request_id: u64,
        page: usize,
        result: std::result::Result<ComicImage, String>,
    },
}

struct ComicImage {
    w: u32,
    h: u32,
    /// Ảnh mẫu RGB8 cho terminal hiển thị bằng ô màu.
    rgb: Vec<u8>,
    png: Option<Arc<[u8]>>,
}

#[derive(Clone)]
enum ComicPageState {
    Pending,
    Ready(Arc<ComicImage>),
    Failed(String),
}

impl Default for ComicPageState {
    fn default() -> Self {
        ComicPageState::Pending
    }
}

/// Trạng thái đọc tranh của chương hiện tại (chỉ dùng khi site là truyện tranh).
#[derive(Default)]
struct ComicState {
    request_id: u64,
    loading_urls: bool,
    urls: Vec<String>,
    pages: Vec<ComicPageState>,
    loading_pages: HashSet<usize>,
    inflight: usize,
    error: Option<String>,
    browser_error: Option<String>,
    /// Mức zoom hiển thị ảnh: 1 = vừa bề rộng màn hình, 2–4 = phóng to (lướt ngang bằng h/l).
    zoom: u32,
    /// Độ lệch ngang hiện tại khi zoom (tính theo điểm ảnh hiển thị ảo).
    x_off: usize,
}

impl ComicState {
    fn reset(&mut self) {
        static NEXT_REQUEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        // Giữ mức zoom qua các chương; chỉ đặt lại ảnh + vị trí lướt ngang.
        let zoom = self.zoom;
        *self = ComicState {
            request_id: NEXT_REQUEST.fetch_add(1, Ordering::Relaxed),
            loading_urls: true,
            zoom,
            ..ComicState::default()
        };
    }

    fn zoom_eff(&self) -> u32 {
        if self.zoom == 0 {
            1
        } else {
            self.zoom
        }
    }
}

/// Số trang ảnh tải song song tối đa trong một chương.
const COMIC_MAX_INFLIGHT: usize = 4;
/// Chiều rộng ảnh mẫu lưu trong bộ nhớ khi dùng ô màu.
const COMIC_IMAGE_WIDTH: u32 = 720;
/// Mức zoom tranh tối đa.
const COMIC_MAX_ZOOM: u32 = 4;

// ===================== Layout Hitboxes =====================

#[derive(Default, Clone)]
struct LayoutHits {
    // Home
    tab_bar_area: Rect,
    tab_prev_btn: Option<Rect>,
    tab_next_btn: Option<Rect>,
    tab_rects: Vec<(Rect, usize)>,
    btn_categories: Option<Rect>,
    btn_search: Option<Rect>,
    btn_history: Option<Rect>,
    /// Nút chuyển mode Truyện chữ ⇄ Truyện tranh trên top bar trang chủ.
    btn_mode: Option<Rect>,
    /// Nút lịch sử thứ hai, nằm trên thanh trạng thái ngay dưới danh sách
    /// truyện để luôn nhìn thấy/bấm được kể cả khi thanh trên cùng bị hẹp.
    btn_history_list: Option<Rect>,
    btn_prev_page: Option<Rect>,
    btn_next_page: Option<Rect>,
    list_area: Rect,
    list_rows_area: Rect,
    list_offset: usize,
    list_visible_rows: usize,

    // Category Picker modal
    picker_area: Rect,
    picker_close_btn: Option<Rect>,
    picker_rows_area: Rect,
    picker_offset: usize,

    // Search
    search_submit_btn: Option<Rect>,
    search_cancel_btn: Option<Rect>,

    // Results
    results_back_btn: Option<Rect>,
    results_new_search_btn: Option<Rect>,
    history_rows_area: Rect,
    history_offset: usize,
    results_rows_area: Rect,
    results_offset: usize,

    // LoadingStory
    loading_cancel_btn: Option<Rect>,

    // Reader
    reader_back_btn: Option<Rect>,
    reader_toc_btn: Option<Rect>,
    reader_prev_btn: Option<Rect>,
    reader_next_btn: Option<Rect>,
    reader_reload_btn: Option<Rect>,
    reader_toc_area: Rect,
    reader_toc_rows_area: Rect,
    reader_toc_offset: usize,
    reader_body_area: Rect,
    reader_body_height: usize,
    reader_max_scroll: u16,
    comic_placements: Vec<ImagePlacement>,
}

fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    r.width > 0
        && r.height > 0
        && col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

// ===================== State Types =====================

struct App {
    comic_graphics: ComicGraphics,
    update_notice: Option<String>,
    screen: Screen,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    frame: usize,
    next_req_id: u64,
    hits: LayoutHits,
    last_click: Option<(Instant, u16, u16)>,
    quit: bool,
}

impl App {
    fn next_id(&mut self) -> u64 {
        self.next_req_id += 1;
        self.next_req_id
    }

    fn is_double_click(&mut self, col: u16, row: u16) -> bool {
        let now = Instant::now();
        let doubled = self.last_click.is_some_and(|(t, c, r)| {
            c == col && r == row && now.duration_since(t).as_millis() <= DOUBLE_CLICK_MS
        });
        if doubled {
            self.last_click = None;
        } else {
            self.last_click = Some((now, col, row));
        }
        doubled
    }

    fn desired_initial_items(&self) -> usize {
        let visible = self.hits.list_visible_rows.max(36);
        (visible + 20).max(52)
    }
}

struct CategoryPicker {
    filter: String,
    list_state: ListState,
}

impl CategoryPicker {
    fn new(current_listing: usize) -> Self {
        let mut list_state = ListState::default();
        list_state.select(Some(current_listing));
        Self {
            filter: String::new(),
            list_state,
        }
    }

    fn filtered_indices(&self, listings: &[(String, String)]) -> Vec<usize> {
        let q = fold_vi(self.filter.trim());
        if q.is_empty() {
            return (0..listings.len()).collect();
        }
        listings
            .iter()
            .enumerate()
            .filter(|(_, (id, label))| {
                fold_vi(label).contains(&q)
                    || fold_vi(id).contains(&q)
                    || fold_vi(listing_group(id).0).contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

struct HomeState {
    site_id: &'static str,
    /// Mode hiện tại của trang chủ: truyện chữ hay truyện tranh.
    kind: StoryKind,
    listings: Vec<(String, String)>,
    listings_loading: bool,
    listing: usize,
    tab_scroll: usize,
    pin_active_tab: bool,
    page: usize,
    total_pages: usize,
    auto_fill_pages_loaded: usize,
    auto_fill_target: usize,
    items: Vec<SiteStory>,
    list_state: ListState,
    loading: bool,
    request_id: u64,
    note: String,
    picker: Option<CategoryPicker>,
}

impl HomeState {
    fn selected(&self) -> usize {
        self.list_state.selected().unwrap_or(0)
    }

    fn select(&mut self, idx: usize) {
        if self.items.is_empty() {
            self.list_state.select(None);
        } else {
            self.list_state.select(Some(idx.min(self.items.len() - 1)));
        }
    }
}

struct ReaderState {
    story_req_id: u64,
    site: Box<dyn Site>,
    story: Story,
    chapters: Vec<Chapter>,
    chapter_urls: HashSet<String>,
    chapters_loading: bool,
    chapters_loaded_pages: usize,
    chapters_total_pages: usize,
    cancel_chapters: Arc<AtomicBool>,
    sel: usize,
    toc_cursor: usize,
    toc_state: ListState,
    show_toc: bool,
    content: Option<String>,
    content_loading: bool,
    chapter_cache: HashMap<usize, String>,
    prefetching: HashSet<usize>,
    scroll: u16,
    wrapped_cache: Option<(usize, Vec<Line<'static>>)>,
    /// Chỉ có ý nghĩa khi site là truyện tranh; truyện chữ bỏ trống.
    comic: ComicState,
    back: Option<Back>,
}

impl ReaderState {
    fn invalidate_cache(&mut self) {
        self.wrapped_cache = None;
    }

    fn is_comic(&self) -> bool {
        self.site.kind() == StoryKind::Comic
    }
}

fn chapter_url_key(url: &str) -> String {
    url.split('#')
        .next()
        .unwrap_or(url)
        .trim_end_matches('/')
        .to_string()
}

enum Screen {
    Home(HomeState),
    Search {
        input: String,
        back: Option<Back>,
    },
    Results {
        query: String,
        request_id: u64,
        loading: bool,
        items: Vec<SiteStory>,
        list_state: ListState,
        note: String,
        back: Option<Back>,
    },
    LoadingStory {
        request_id: u64,
        site: Box<dyn Site>,
        story: Story,
        back: Back,
        resume_chapter: Option<usize>,
    },
    History {
        entries: Vec<HistoryEntry>,
        list_state: ListState,
        note: String,
        back: Option<Box<Back>>,
    },
    Reader(ReaderState),
}

enum Back {
    Home(Box<HomeState>),
    History {
        entries: Vec<HistoryEntry>,
        list_state: ListState,
        note: String,
        back: Option<Box<Back>>,
    },
    Results {
        query: String,
        items: Vec<SiteStory>,
        list_state: ListState,
        note: String,
        back: Option<Box<Back>>,
    },
}

impl Back {
    fn into_screen(self) -> Screen {
        match self {
            Back::Home(mut home) => {
                home.loading = false;
                home.picker = None;
                Screen::Home(*home)
            }
            Back::History {
                entries,
                list_state,
                note,
                back,
            } => Screen::History {
                entries,
                list_state,
                note,
                back,
            },
            Back::Results {
                query,
                items,
                list_state,
                note,
                back,
            } => Screen::Results {
                query,
                request_id: 0,
                loading: false,
                items,
                list_state,
                note,
                back: back.map(|b| *b),
            },
        }
    }
}

// ===================== Public Entrypoints =====================

/// File ghi nhớ mode lần cuối (chữ/tranh) để lần mở app sau quay lại đúng
/// mode trước khi tắt. Nằm cạnh cache domain trong thư mục dữ liệu.
fn last_mode_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("NOVEL_CLI_LAST_MODE_FILE") {
        let p = p.trim();
        if !p.is_empty() {
            return std::path::PathBuf::from(p);
        }
    }
    #[cfg(test)]
    {
        // Test không được đụng vào dữ liệu thật của người dùng.
        std::env::temp_dir().join(format!(
            "novel_cli_test_last_mode_{}.txt",
            std::process::id()
        ))
    }
    #[cfg(not(test))]
    {
        dirs::data_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("novel_cli")
            .join("last_mode.txt")
    }
}

fn load_last_kind_from(path: &std::path::Path) -> StoryKind {
    match std::fs::read_to_string(path) {
        Ok(s) if s.trim() == "comic" => StoryKind::Comic,
        _ => StoryKind::Novel,
    }
}

fn load_last_kind() -> StoryKind {
    load_last_kind_from(&last_mode_path())
}

fn save_last_kind_to(path: &std::path::Path, kind: StoryKind) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        path,
        match kind {
            StoryKind::Comic => "comic",
            StoryKind::Novel => "novel",
        },
    );
}

fn save_last_kind(kind: StoryKind) {
    save_last_kind_to(&last_mode_path(), kind);
}

/// `novel` không tham số → TUI tương tác: browse → chọn truyện → đọc.
/// Mở lại đúng mode (chữ/tranh) được dùng lần cuối trước khi tắt app.
pub fn run_interactive() -> Result<()> {
    run_tui(|tx| {
        let kind = load_last_kind();
        let site_id = first_site_of_kind(kind).or_else(|| first_site_of_kind(StoryKind::Novel));
        if let Some(site_id) = site_id {
            spawn_listings(tx, site_id);
            Screen::Home(HomeState {
                site_id,
                kind: find_site(site_id).map(|s| s.kind()).unwrap_or(kind),
                listings: vec![],
                listings_loading: true,
                listing: 0,
                tab_scroll: 0,
                pin_active_tab: true,
                page: 1,
                total_pages: 1,
                auto_fill_pages_loaded: 0,
                auto_fill_target: 56,
                items: vec![],
                list_state: ListState::default(),
                loading: true,
                request_id: 0,
                note: String::new(),
                picker: None,
            })
        } else {
            Screen::Search {
                input: String::new(),
                back: None,
            }
        }
    })
}

/// `novel tui <slug>` → nhảy thẳng vào màn hình đọc với đầy đủ giao diện & chuột.
pub fn run(site: &dyn Site, story: &Story, chapters: &[Chapter]) -> Result<()> {
    save_last_kind(site.kind());
    let site = site.clone_site();
    let story = story.clone();
    let chapters = chapters.to_vec();
    run_tui(move |tx| {
        let mut toc_state = ListState::default();
        let is_comic = site.kind() == StoryKind::Comic;
        let content_loading = !chapters.is_empty() && !is_comic;
        let chapter_urls: HashSet<String> =
            chapters.iter().map(|c| chapter_url_key(&c.url)).collect();
        let mut prefetching = HashSet::new();
        let mut comic_state = ComicState::default();
        if let Some(first) = chapters.first() {
            toc_state.select(Some(0));
            if is_comic {
                comic_state.reset();
                spawn_comic_images(tx, site.clone_site(), first.clone(), comic_state.request_id);
            } else {
                spawn_chapter(tx, site.clone_site(), first.clone(), 0, 1);
                if let Some(second) = chapters.get(1) {
                    prefetching.insert(1);
                    spawn_chapter(tx, site.clone_site(), second.clone(), 1, 1);
                }
            }
        }
        let reader = ReaderState {
            story_req_id: 1,
            site,
            story,
            chapters,
            chapter_urls,
            chapters_loading: false,
            chapters_loaded_pages: 1,
            chapters_total_pages: 1,
            cancel_chapters: Arc::new(AtomicBool::new(false)),
            sel: 0,
            toc_cursor: 0,
            toc_state,
            show_toc: true,
            content: None,
            content_loading,
            chapter_cache: HashMap::new(),
            prefetching,
            scroll: 0,
            wrapped_cache: None,
            comic: comic_state,
            back: None,
        };
        save_reader_history(&reader);
        Screen::Reader(reader)
    })
}

fn run_tui(build_initial: impl FnOnce(&Sender<Msg>) -> Screen) -> Result<()> {
    // Probe Kitty graphics trước khi ratatui/crossterm chuyển terminal sang
    // raw mode và alternate screen.
    let mut comic_graphics = ComicGraphics::detect();
    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(
        io::stdout(),
        event::EnableMouseCapture,
        event::EnableBracketedPaste
    );
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_loop(&mut terminal, &mut comic_graphics, build_initial)
    }));
    let _ = crossterm::execute!(
        io::stdout(),
        event::DisableMouseCapture,
        event::DisableBracketedPaste
    );
    ratatui::restore();
    match res {
        Ok(r) => r,
        Err(p) => std::panic::resume_unwind(p),
    }
}

// ===================== Main Event Loop =====================

fn event_loop(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    comic_graphics: &mut ComicGraphics,
    build_initial: impl FnOnce(&Sender<Msg>) -> Screen,
) -> Result<()> {
    let (tx, rx) = channel::<Msg>();
    let screen = build_initial(&tx);
    let mut app = App {
        comic_graphics: *comic_graphics,
        update_notice: None,
        screen,
        rx,
        tx,
        frame: 0,
        next_req_id: 1,
        hits: LayoutHits::default(),
        last_click: None,
        quit: false,
    };

    let update_tx = app.tx.clone();
    std::thread::spawn(move || {
        if let Some(notice) = crate::update::background_notice() {
            let _ = update_tx.send(Msg::UpdateAvailable(notice));
        }
    });

    let mut image_display = comic_graphics::ImageDisplay::default();
    while !app.quit {
        app.frame = app.frame.wrapping_add(1);
        terminal.draw(|f| draw(f, &mut app))?;
        image_display.draw(io::stdout().lock(), &app.hits.comic_placements)?;

        while let Ok(msg) = app.rx.try_recv() {
            handle_msg(&mut app, msg);
        }

        if !event::poll(Duration::from_millis(50))? {
            continue;
        }
        let ev = event::read()?;
        match ev {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    break;
                }
                handle_key(&mut app, key);
            }
            Event::Paste(text) => {
                let cleaned = text.replace(['\r', '\n'], " ");
                match &mut app.screen {
                    Screen::Search { input, .. } => input.push_str(&cleaned),
                    Screen::Home(home) => {
                        if let Some(picker) = &mut home.picker {
                            picker.filter.push_str(&cleaned);
                            picker.list_state.select(Some(0));
                        }
                    }
                    _ => {}
                }
            }
            Event::Mouse(mouse) => {
                handle_mouse(&mut app, mouse);
            }
            Event::Resize(_, _) => {
                image_display.invalidate();
                app.comic_graphics.update_cell_size();
                if let Screen::Home(home) = &mut app.screen {
                    home.pin_active_tab = true;
                }
            }
            _ => {}
        }
    }
    image_display.draw(io::stdout().lock(), &[])?;
    Ok(())
}

// ===================== Navigation Helpers =====================

/// Chuyển mode trang chủ Truyện chữ ⇄ Truyện tranh: mở Home mới trên site
/// đầu tiên của mode đích và tải lại danh mục của nó.
fn switch_home_mode(app: &mut App) {
    let (cur_kind, cur_site) = match &app.screen {
        Screen::Home(h) => (h.kind, h.site_id),
        _ => return,
    };
    let target = cur_kind.other();
    let Some(site_id) = first_site_of_kind(target) else {
        return;
    };
    if site_id == cur_site {
        return;
    }
    save_last_kind(target);
    spawn_listings(&app.tx, site_id);
    app.screen = Screen::Home(HomeState {
        site_id,
        kind: target,
        listings: vec![],
        listings_loading: true,
        listing: 0,
        tab_scroll: 0,
        pin_active_tab: true,
        page: 1,
        total_pages: 1,
        auto_fill_pages_loaded: 0,
        auto_fill_target: 56,
        items: vec![],
        list_state: ListState::default(),
        loading: true,
        request_id: 0,
        note: String::new(),
        picker: None,
    });
}

fn switch_home_listing(app: &mut App, new_listing: usize) {
    let target_items = app.desired_initial_items();
    let req_id = app.next_id();
    let tx = app.tx.clone();
    if let Screen::Home(home) = &mut app.screen {
        if home.listings.is_empty() {
            return;
        }
        let idx = new_listing % home.listings.len();
        home.listing = idx;
        home.pin_active_tab = true;
        home.page = 1;
        home.total_pages = 1;
        home.auto_fill_pages_loaded = 0;
        home.auto_fill_target = target_items;
        home.items.clear();
        home.list_state = ListState::default();
        home.loading = true;
        home.request_id = req_id;
        home.note.clear();
        home.picker = None;
        let lid = home.listings[idx].0.clone();
        spawn_browse_mode(&tx, home.site_id, idx, lid, 1, req_id, false, true);
    }
}

fn load_home_next_page(app: &mut App, auto_fill: bool) {
    let req_id = app.next_id();
    let tx = app.tx.clone();
    if let Screen::Home(home) = &mut app.screen {
        if home.loading || home.page >= home.total_pages || home.listings.is_empty() {
            return;
        }
        let next_page = home.page + 1;
        let lid = home.listings[home.listing].0.clone();
        home.page = next_page;
        home.loading = true;
        home.request_id = req_id;
        home.note.clear();
        spawn_browse_mode(
            &tx,
            home.site_id,
            home.listing,
            lid,
            next_page,
            req_id,
            true,
            auto_fill,
        );
    }
}

fn load_home_prev_page(app: &mut App) {
    let req_id = app.next_id();
    let tx = app.tx.clone();
    if let Screen::Home(home) = &mut app.screen {
        if home.loading || home.page <= 1 || home.listings.is_empty() {
            return;
        }
        let prev_page = home.page - 1;
        let lid = home.listings[home.listing].0.clone();
        home.page = prev_page;
        home.auto_fill_pages_loaded = AUTO_FILL_MAX_PAGES; // không auto-fill đè lại
        home.items.clear();
        home.list_state = ListState::default();
        home.loading = true;
        home.request_id = req_id;
        home.note.clear();
        spawn_browse_mode(
            &tx,
            home.site_id,
            home.listing,
            lid,
            prev_page,
            req_id,
            false,
            false,
        );
    }
}

fn maybe_prefetch_home(app: &mut App) {
    let should_load = if let Screen::Home(home) = &app.screen {
        !home.loading
            && !home.items.is_empty()
            && home.page < home.total_pages
            && home.selected() + PREFETCH_MARGIN >= home.items.len()
    } else {
        false
    };
    if should_load {
        load_home_next_page(app, true);
    }
}

fn open_story_from_home(app: &mut App) {
    let req_id = app.next_id();
    let cur = std::mem::replace(
        &mut app.screen,
        Screen::Search {
            input: String::new(),
            back: None,
        },
    );
    if let Screen::Home(home) = cur {
        let picked = home
            .items
            .get(home.selected())
            .map(|(sid, st)| (*sid, st.clone()));
        if let Some((sid, st)) = picked {
            app.screen = open_story(sid, st, Back::Home(Box::new(home)), &app.tx, req_id);
        } else {
            app.screen = Screen::Home(home);
        }
    } else {
        app.screen = cur;
    }
}

fn open_story_from_results(app: &mut App, index: usize) {
    let req_id = app.next_id();
    let cur = std::mem::replace(
        &mut app.screen,
        Screen::Search {
            input: String::new(),
            back: None,
        },
    );
    if let Screen::Results {
        query,
        request_id,
        loading,
        items,
        list_state,
        note,
        back,
    } = cur
    {
        if let Some((sid, st)) = items.get(index).map(|(sid, st)| (*sid, st.clone())) {
            app.screen = open_story(
                sid,
                st,
                Back::Results {
                    query,
                    items,
                    list_state,
                    note,
                    back: back.map(Box::new),
                },
                &app.tx,
                req_id,
            );
        } else {
            app.screen = Screen::Results {
                query,
                request_id,
                loading,
                items,
                list_state,
                note,
                back,
            };
        }
    } else {
        app.screen = cur;
    }
}

fn open_story(
    site_id: &str,
    story: Story,
    back: Back,
    tx: &Sender<Msg>,
    request_id: u64,
) -> Screen {
    open_story_at(site_id, story, back, tx, request_id, None)
}

fn open_story_at(
    site_id: &str,
    story: Story,
    back: Back,
    tx: &Sender<Msg>,
    request_id: u64,
    resume_chapter: Option<usize>,
) -> Screen {
    let site = match find_site(site_id) {
        Ok(s) => s,
        Err(_) => return back.into_screen(),
    };
    // Mở truyện thuộc mode nào thì lần mở app sau cũng quay lại mode đó.
    save_last_kind(site.kind());
    let tx2 = tx.clone();
    let site2 = site.clone_site();
    let story2 = story.clone();
    std::thread::spawn(move || {
        // Truyện mới chỉ cần trang 1 mục lục để mở màn đọc tức thì.
        // Khi tiếp tục từ lịch sử thì cần toàn bộ mục lục để nhảy đúng chương đã lưu.
        let result = if resume_chapter.is_some() {
            site2
                .chapters(&story2)
                .map(|chapters| (chapters, 1usize))
                .map_err(|e| e.to_string())
        } else {
            site2
                .chapters_first_page(&story2)
                .map_err(|e| e.to_string())
        };
        let _ = tx2.send(Msg::ChaptersFirst { request_id, result });
    });
    Screen::LoadingStory {
        request_id,
        site,
        story,
        back,
        resume_chapter,
    }
}

fn resume_chapter_index(chapter_count: usize, resume_chapter: Option<usize>) -> usize {
    resume_chapter
        .filter(|number| *number >= 1 && *number <= chapter_count)
        .unwrap_or(1)
        - 1
}

fn save_reader_history(r: &ReaderState) {
    if let Some(chapter) = r.chapters.get(r.sel) {
        let _ = crate::history::save(
            r.site.id(),
            &r.story,
            r.sel + 1,
            &chapter.title,
        );
    }
}

fn open_history(app: &mut App) {
    let cur = std::mem::replace(
        &mut app.screen,
        Screen::Search {
            input: String::new(),
            back: None,
        },
    );
    let back = match cur {
        Screen::Home(home) => Some(Box::new(Back::Home(Box::new(home)))),
        _ => None,
    };
    let (entries, note) = match crate::history::list() {
        Ok(entries) => (entries, String::new()),
        Err(e) => (Vec::new(), format!("Lỗi đọc lịch sử: {e}")),
    };
    let mut list_state = ListState::default();
    if !entries.is_empty() {
        list_state.select(Some(0));
    }
    app.screen = Screen::History {
        entries,
        list_state,
        note,
        back,
    };
}

fn open_history_entry(app: &mut App, index: usize) {
    let req_id = app.next_id();
    let cur = std::mem::replace(
        &mut app.screen,
        Screen::Search {
            input: String::new(),
            back: None,
        },
    );
    if let Screen::History {
        entries,
        list_state,
        note,
        back,
    } = cur
    {
        if let Some(entry) = entries.get(index) {
            let site_id = entry.site_id.clone();
            let story = entry.story.clone();
            let chapter = entry.chapter_number;
            app.screen = open_story_at(
                &site_id,
                story,
                Back::History {
                    entries,
                    list_state,
                    note,
                    back,
                },
                &app.tx,
                req_id,
                Some(chapter),
            );
        } else {
            app.screen = Screen::History {
                entries,
                list_state,
                note,
                back,
            };
        }
    } else {
        app.screen = cur;
    }
}

/// Tải danh sách ảnh của chương truyện tranh hiện tại.
fn comic_load_current(tx: &Sender<Msg>, r: &mut ReaderState) {
    if let Some(ch) = r.chapters.get(r.sel).cloned() {
        spawn_comic_images(tx, r.site.clone_site(), ch, r.comic.request_id);
    }
}

/// Bắt đầu tải các trang ảnh còn thiếu, tối đa `COMIC_MAX_INFLIGHT` trang cùng lúc.
fn comic_pump(tx: &Sender<Msg>, r: &mut ReaderState, native_images: bool) {
    if !r.is_comic() {
        return;
    }
    let Some(chapter) = r.chapters.get(r.sel).cloned() else {
        return;
    };
    while r.comic.inflight < COMIC_MAX_INFLIGHT {
        let next = r
            .comic
            .pages
            .iter()
            .enumerate()
            .find(|(i, s)| {
                matches!(s, ComicPageState::Pending) && !r.comic.loading_pages.contains(i)
            })
            .map(|(i, _)| i);
        let Some(page) = next else { break };
        let Some(url) = r.comic.urls.get(page).cloned() else {
            break;
        };
        r.comic.loading_pages.insert(page);
        r.comic.inflight += 1;
        spawn_comic_page(
            tx,
            r.site.clone_site(),
            chapter.clone(),
            url,
            page,
            r.comic.request_id,
            native_images,
        );
    }
}

fn reader_prefetch_next(tx: &Sender<Msg>, r: &mut ReaderState) {
    if r.is_comic() {
        return;
    }
    let next = r.sel + 1;
    if next < r.chapters.len()
        && !r.chapter_cache.contains_key(&next)
        && r.prefetching.insert(next)
    {
        spawn_chapter(
            tx,
            r.site.clone_site(),
            r.chapters[next].clone(),
            next,
            r.story_req_id,
        );
    }
}

fn reader_goto_chapter(app: &mut App, new_sel: usize) {
    let tx = app.tx.clone();
    if let Screen::Reader(r) = &mut app.screen {
        if new_sel >= r.chapters.len() {
            return;
        }
        r.sel = new_sel;
        r.toc_cursor = new_sel;
        r.toc_state.select(Some(new_sel));
        r.scroll = 0;
        r.invalidate_cache();
        save_reader_history(r);

        if r.is_comic() {
            r.comic.reset();
            r.content = None;
            r.content_loading = false;
            comic_load_current(&tx, r);
            return;
        }

        if let Some(cached) = r.chapter_cache.get(&new_sel).cloned() {
            r.content = Some(cached);
            r.content_loading = false;
        } else {
            r.content = None;
            r.content_loading = true;
            r.prefetching.insert(new_sel);
            spawn_chapter(
                &tx,
                r.site.clone_site(),
                r.chapters[new_sel].clone(),
                new_sel,
                r.story_req_id,
            );
        }
        reader_prefetch_next(&tx, r);
    }
}

fn reader_reload_chapter(app: &mut App) {
    let tx = app.tx.clone();
    if let Screen::Reader(r) = &mut app.screen {
        if r.sel >= r.chapters.len() {
            return;
        }
        if r.is_comic() {
            r.comic.reset();
            r.content = None;
            r.content_loading = false;
            r.scroll = 0;
            r.invalidate_cache();
            comic_load_current(&tx, r);
            return;
        }
        let sel = r.sel;
        r.chapter_cache.remove(&sel);
        r.content = None;
        r.content_loading = true;
        r.scroll = 0;
        r.invalidate_cache();
        r.prefetching.insert(sel);
        spawn_chapter(
            &tx,
            r.site.clone_site(),
            r.chapters[sel].clone(),
            sel,
            r.story_req_id,
        );
    }
}

fn leave_reader(app: &mut App) {
    let cur = std::mem::replace(
        &mut app.screen,
        Screen::Search {
            input: String::new(),
            back: None,
        },
    );
    if let Screen::Reader(r) = cur {
        r.cancel_chapters.store(true, Ordering::Relaxed);
        if let Some(back) = r.back {
            app.screen = back.into_screen();
        } else {
            app.quit = true;
            app.screen = Screen::Reader(r);
        }
    } else {
        app.screen = cur;
    }
}

fn submit_search(app: &mut App) {
    let req_id = app.next_id();
    let cur = std::mem::replace(
        &mut app.screen,
        Screen::Search {
            input: String::new(),
            back: None,
        },
    );
    if let Screen::Search { input, back } = cur {
        let q = input.trim().to_string();
        if q.is_empty() {
            app.screen = Screen::Search { input, back };
        } else {
            spawn_search(&app.tx, req_id, q.clone(), back);
            app.screen = Screen::Results {
                query: q,
                request_id: req_id,
                loading: true,
                items: vec![],
                list_state: ListState::default(),
                note: String::new(),
                back: None,
            };
        }
    } else {
        app.screen = cur;
    }
}

// ===================== Keyboard Input =====================

fn handle_key(app: &mut App, key: KeyEvent) {
    match &app.screen {
        Screen::Home(_) => handle_key_home(app, key),
        Screen::Search { .. } => handle_key_search(app, key),
        Screen::Results { .. } => handle_key_results(app, key),
        Screen::History { .. } => handle_key_history(app, key),
        Screen::LoadingStory { .. } => {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                let cur = std::mem::replace(
                    &mut app.screen,
                    Screen::Search {
                        input: String::new(),
                        back: None,
                    },
                );
                if let Screen::LoadingStory { back, .. } = cur {
                    app.screen = back.into_screen();
                }
            }
        }
        Screen::Reader(_) => handle_key_reader(app, key),
    }
}

fn handle_key_home(app: &mut App, key: KeyEvent) {
    // Nếu Category Picker đang mở → ưu tiên bắt phím cho modal
    let picker_open = matches!(&app.screen, Screen::Home(h) if h.picker.is_some());
    if picker_open {
        let mut chosen: Option<usize> = None;
        if let Screen::Home(home) = &mut app.screen {
            if let Some(picker) = &mut home.picker {
                let filtered = picker.filtered_indices(&home.listings);
                match key.code {
                    KeyCode::Esc => {
                        home.picker = None;
                    }
                    KeyCode::Enter => {
                        let sel = picker.list_state.selected().unwrap_or(0);
                        if let Some(&orig_idx) = filtered.get(sel) {
                            chosen = Some(orig_idx);
                        } else {
                            home.picker = None;
                        }
                    }
                    KeyCode::Up => {
                        let cur = picker.list_state.selected().unwrap_or(0);
                        picker.list_state.select(Some(cur.saturating_sub(1)));
                    }
                    KeyCode::Down => {
                        if !filtered.is_empty() {
                            let cur = picker.list_state.selected().unwrap_or(0);
                            picker
                                .list_state
                                .select(Some((cur + 1).min(filtered.len() - 1)));
                        }
                    }
                    KeyCode::PageUp => {
                        let cur = picker.list_state.selected().unwrap_or(0);
                        picker.list_state.select(Some(cur.saturating_sub(10)));
                    }
                    KeyCode::PageDown => {
                        if !filtered.is_empty() {
                            let cur = picker.list_state.selected().unwrap_or(0);
                            picker
                                .list_state
                                .select(Some((cur + 10).min(filtered.len() - 1)));
                        }
                    }
                    KeyCode::Backspace => {
                        picker.filter.pop();
                        picker.list_state.select(Some(0));
                    }
                    KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        picker.filter.clear();
                        picker.list_state.select(Some(0));
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        picker.filter.push(c);
                        picker.list_state.select(Some(0));
                    }
                    _ => {}
                }
            }
        }
        if let Some(idx) = chosen {
            switch_home_listing(app, idx);
        }
        return;
    }

    let (nlist, cur_listing) = match &app.screen {
        Screen::Home(h) => (h.listings.len(), h.listing),
        _ => return,
    };
    let page_step = app.hits.list_visible_rows.max(10).saturating_sub(2);

    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => {
            app.quit = true;
        }
        KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
            if nlist > 0 {
                switch_home_listing(app, (cur_listing + 1) % nlist);
            }
        }
        KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
            if nlist > 0 {
                switch_home_listing(app, (cur_listing + nlist - 1) % nlist);
            }
        }
        KeyCode::Char('g') | KeyCode::Char('c') => {
            if let Screen::Home(home) = &mut app.screen {
                if !home.listings.is_empty() {
                    home.picker = Some(CategoryPicker::new(home.listing));
                }
            }
        }
        KeyCode::Char('r') => {
            if nlist > 0 {
                switch_home_listing(app, cur_listing);
            }
        }
        KeyCode::Char('H') => {
            open_history(app);
        }
        KeyCode::Char('v') => {
            switch_home_mode(app);
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Screen::Home(home) = &mut app.screen {
                let s = home.selected().saturating_sub(1);
                home.select(s);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            let mut hit_bottom = false;
            if let Screen::Home(home) = &mut app.screen {
                if !home.items.is_empty() {
                    let cur = home.selected();
                    if cur + 1 < home.items.len() {
                        home.select(cur + 1);
                    } else {
                        hit_bottom = true;
                    }
                }
            }
            if hit_bottom {
                load_home_next_page(app, false);
            } else {
                maybe_prefetch_home(app);
            }
        }
        KeyCode::PageDown => {
            let mut at_end = false;
            if let Screen::Home(home) = &mut app.screen {
                if !home.items.is_empty() {
                    let cur = home.selected();
                    if cur + 1 >= home.items.len() {
                        at_end = true;
                    } else {
                        home.select((cur + page_step).min(home.items.len() - 1));
                    }
                }
            }
            if at_end {
                load_home_next_page(app, false);
            } else {
                maybe_prefetch_home(app);
            }
        }
        KeyCode::PageUp => {
            if let Screen::Home(home) = &mut app.screen {
                if !home.items.is_empty() {
                    let cur = home.selected();
                    home.select(cur.saturating_sub(page_step));
                }
            }
        }
        KeyCode::Home => {
            if let Screen::Home(home) = &mut app.screen {
                home.select(0);
            }
        }
        KeyCode::End => {
            if let Screen::Home(home) = &mut app.screen {
                if !home.items.is_empty() {
                    home.select(home.items.len() - 1);
                }
            }
            maybe_prefetch_home(app);
        }
        KeyCode::Char('.') | KeyCode::Char(']') => {
            load_home_next_page(app, false);
        }
        KeyCode::Char(',') | KeyCode::Char('[') => {
            load_home_prev_page(app);
        }
        KeyCode::Enter => {
            open_story_from_home(app);
        }
        KeyCode::Char('/') | KeyCode::Char('s') => {
            let cur = std::mem::replace(
                &mut app.screen,
                Screen::Search {
                    input: String::new(),
                    back: None,
                },
            );
            if let Screen::Home(home) = cur {
                app.screen = Screen::Search {
                    input: String::new(),
                    back: Some(Back::Home(Box::new(home))),
                };
            }
        }
        _ => {}
    }
}

fn handle_key_search(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            let cur = std::mem::replace(
                &mut app.screen,
                Screen::Search {
                    input: String::new(),
                    back: None,
                },
            );
            if let Screen::Search { input, back } = cur {
                match back {
                    Some(b) => app.screen = b.into_screen(),
                    None => {
                        app.quit = true;
                        app.screen = Screen::Search { input, back: None };
                    }
                }
            }
        }
        KeyCode::Enter => submit_search(app),
        KeyCode::Backspace => {
            if let Screen::Search { input, .. } = &mut app.screen {
                input.pop();
            }
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Screen::Search { input, .. } = &mut app.screen {
                input.clear();
            }
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Screen::Search { input, .. } = &mut app.screen {
                input.push(c);
            }
        }
        _ => {}
    }
}

fn handle_key_results(app: &mut App, key: KeyEvent) {
    let page_step = app.hits.list_visible_rows.max(10).saturating_sub(2);
    match key.code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Esc | KeyCode::Char('/') | KeyCode::Char('s') => {
            let cur = std::mem::replace(
                &mut app.screen,
                Screen::Search {
                    input: String::new(),
                    back: None,
                },
            );
            if let Screen::Results { back, .. } = cur {
                app.screen = Screen::Search {
                    input: String::new(),
                    back,
                };
            }
        }
        KeyCode::Char('b') => {
            let cur = std::mem::replace(
                &mut app.screen,
                Screen::Search {
                    input: String::new(),
                    back: None,
                },
            );
            if let Screen::Results { back, .. } = cur {
                app.screen = match back {
                    Some(b) => b.into_screen(),
                    None => Screen::Search {
                        input: String::new(),
                        back: None,
                    },
                };
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Screen::Results {
                items, list_state, ..
            } = &mut app.screen
            {
                if !items.is_empty() {
                    let s = list_state.selected().unwrap_or(0).saturating_sub(1);
                    list_state.select(Some(s));
                }
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Screen::Results {
                items, list_state, ..
            } = &mut app.screen
            {
                if !items.is_empty() {
                    let s = (list_state.selected().unwrap_or(0) + 1).min(items.len() - 1);
                    list_state.select(Some(s));
                }
            }
        }
        KeyCode::PageUp => {
            if let Screen::Results {
                items, list_state, ..
            } = &mut app.screen
            {
                if !items.is_empty() {
                    let s = list_state.selected().unwrap_or(0).saturating_sub(page_step);
                    list_state.select(Some(s));
                }
            }
        }
        KeyCode::PageDown => {
            if let Screen::Results {
                items, list_state, ..
            } = &mut app.screen
            {
                if !items.is_empty() {
                    let s = (list_state.selected().unwrap_or(0) + page_step).min(items.len() - 1);
                    list_state.select(Some(s));
                }
            }
        }
        KeyCode::Home => {
            if let Screen::Results {
                items, list_state, ..
            } = &mut app.screen
            {
                if !items.is_empty() {
                    list_state.select(Some(0));
                }
            }
        }
        KeyCode::End => {
            if let Screen::Results {
                items, list_state, ..
            } = &mut app.screen
            {
                if !items.is_empty() {
                    list_state.select(Some(items.len() - 1));
                }
            }
        }
        KeyCode::Enter => {
            let sel = if let Screen::Results { list_state, .. } = &app.screen {
                list_state.selected().unwrap_or(0)
            } else {
                return;
            };
            open_story_from_results(app, sel);
        }
        KeyCode::Char(c) if c.is_ascii_digit() => {
            let n = c.to_digit(10).unwrap() as usize;
            if n >= 1 {
                open_story_from_results(app, n - 1);
            }
        }
        _ => {}
    }
}

fn handle_key_history(app: &mut App, key: KeyEvent) {
    let count = match &app.screen {
        Screen::History { entries, .. } => entries.len(),
        _ => return,
    };
    match key.code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Esc | KeyCode::Char('b') => {
            let cur = std::mem::replace(
                &mut app.screen,
                Screen::Search {
                    input: String::new(),
                    back: None,
                },
            );
            if let Screen::History { back, .. } = cur {
                app.screen = match back {
                    Some(back) => back.into_screen(),
                    None => Screen::Search {
                        input: String::new(),
                        back: None,
                    },
                };
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Screen::History { list_state, .. } = &mut app.screen {
                if count > 0 {
                    let selected = list_state.selected().unwrap_or(0).saturating_sub(1);
                    list_state.select(Some(selected));
                }
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Screen::History { list_state, .. } = &mut app.screen {
                if count > 0 {
                    let selected = (list_state.selected().unwrap_or(0) + 1).min(count - 1);
                    list_state.select(Some(selected));
                }
            }
        }
        KeyCode::Home => {
            if let Screen::History { list_state, .. } = &mut app.screen {
                if count > 0 {
                    list_state.select(Some(0));
                }
            }
        }
        KeyCode::End => {
            if let Screen::History { list_state, .. } = &mut app.screen {
                if count > 0 {
                    list_state.select(Some(count - 1));
                }
            }
        }
        KeyCode::Enter => {
            let selected = match &app.screen {
                Screen::History { list_state, .. } => list_state.selected().unwrap_or(0),
                _ => return,
            };
            open_history_entry(app, selected);
        }
        _ => {}
    }
}

fn handle_key_reader(app: &mut App, key: KeyEvent) {
    let (sel, nchaps, is_comic) = match &app.screen {
        Screen::Reader(r) => (r.sel, r.chapters.len(), r.is_comic()),
        _ => return,
    };
    let scroll_step: u16 = if is_comic { 8 } else { 3 };
    let page_step = app.hits.reader_body_height.max(10).saturating_sub(2) as u16;
    let max_scroll = app.hits.reader_max_scroll;

    match key.code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Esc | KeyCode::Char('b') => leave_reader(app),
        KeyCode::Up | KeyCode::Left | KeyCode::Char('p') | KeyCode::Char('[') => {
            if sel > 0 {
                reader_goto_chapter(app, sel - 1);
            }
        }
        KeyCode::Down | KeyCode::Right | KeyCode::Char('n') | KeyCode::Char(']') => {
            if sel + 1 < nchaps {
                reader_goto_chapter(app, sel + 1);
            }
        }
        KeyCode::Char('k') | KeyCode::Char('u') => {
            if let Screen::Reader(r) = &mut app.screen {
                r.scroll = r.scroll.saturating_sub(scroll_step);
            }
        }
        KeyCode::Char('j') | KeyCode::Char('d') => {
            if let Screen::Reader(r) = &mut app.screen {
                r.scroll = r.scroll.saturating_add(scroll_step).min(max_scroll);
            }
        }
        KeyCode::PageUp => {
            if let Screen::Reader(r) = &mut app.screen {
                r.scroll = r.scroll.saturating_sub(page_step);
            }
        }
        KeyCode::PageDown | KeyCode::Char(' ') => {
            if let Screen::Reader(r) = &mut app.screen {
                r.scroll = r.scroll.saturating_add(page_step).min(max_scroll);
            }
        }
        KeyCode::Home | KeyCode::Char('g') => {
            if let Screen::Reader(r) = &mut app.screen {
                r.scroll = 0;
            }
        }
        KeyCode::End | KeyCode::Char('G') => {
            if let Screen::Reader(r) = &mut app.screen {
                r.scroll = max_scroll;
            }
        }
        KeyCode::Char('m') | KeyCode::Tab => {
            if let Screen::Reader(r) = &mut app.screen {
                r.show_toc = !r.show_toc;
                r.invalidate_cache();
            }
        }
        KeyCode::Char('r') | KeyCode::Enter => {
            if nchaps > 0 {
                reader_reload_chapter(app);
            }
        }
        KeyCode::Char('+') | KeyCode::Char('=') if is_comic => {
            if let Screen::Reader(r) = &mut app.screen {
                r.comic.zoom = (r.comic.zoom_eff() + 1).min(COMIC_MAX_ZOOM);
            }
        }
        KeyCode::Char('-') if is_comic => {
            if let Screen::Reader(r) = &mut app.screen {
                r.comic.zoom = r.comic.zoom_eff().saturating_sub(1).max(1);
                if r.comic.zoom == 1 {
                    r.comic.x_off = 0;
                }
            }
        }
        KeyCode::Char('h') if is_comic => {
            let step = (app.hits.reader_body_area.width as usize / 4).max(8);
            if let Screen::Reader(r) = &mut app.screen {
                r.comic.x_off = r.comic.x_off.saturating_sub(step);
            }
        }
        KeyCode::Char('l') if is_comic => {
            let step = (app.hits.reader_body_area.width as usize / 4).max(8);
            if let Screen::Reader(r) = &mut app.screen {
                r.comic.x_off += step;
            }
        }
        KeyCode::Char(c) if c.is_ascii_digit() => {
            let n = (c.to_digit(10).unwrap() as usize).saturating_sub(1);
            if n < nchaps && n != sel {
                reader_goto_chapter(app, n);
            }
        }
        _ => {}
    }
}

// ===================== Mouse Input =====================

fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    let (col, row) = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => handle_mouse_click(app, col, row),
        MouseEventKind::ScrollUp => handle_mouse_scroll(app, col, row, -1),
        MouseEventKind::ScrollDown => handle_mouse_scroll(app, col, row, 1),
        _ => {}
    }
}

fn handle_mouse_click(app: &mut App, col: u16, row: u16) {
    let doubled = app.is_double_click(col, row);
    let hits = app.hits.clone();

    match &app.screen {
        Screen::Home(home) => {
            // 1. Nếu modal chọn thể loại đang mở
            if home.picker.is_some() {
                if hits
                    .picker_close_btn
                    .is_some_and(|r| rect_contains(r, col, row))
                    || !rect_contains(hits.picker_area, col, row)
                {
                    if let Screen::Home(h) = &mut app.screen {
                        h.picker = None;
                    }
                    return;
                }
                if rect_contains(hits.picker_rows_area, col, row) {
                    let row_idx = hits.picker_offset + (row - hits.picker_rows_area.y) as usize;
                    let picked = if let Screen::Home(h) = &app.screen {
                        h.picker
                            .as_ref()
                            .and_then(|p| p.filtered_indices(&h.listings).get(row_idx).copied())
                    } else {
                        None
                    };
                    if let Some(orig_idx) = picked {
                        switch_home_listing(app, orig_idx);
                    }
                }
                return;
            }

            // 2. Nút header
            if hits
                .btn_categories
                .is_some_and(|r| rect_contains(r, col, row))
            {
                if let Screen::Home(h) = &mut app.screen {
                    if !h.listings.is_empty() {
                        h.picker = Some(CategoryPicker::new(h.listing));
                    }
                }
                return;
            }
            if hits
                .btn_history
                .is_some_and(|r| rect_contains(r, col, row))
                || hits
                    .btn_history_list
                    .is_some_and(|r| rect_contains(r, col, row))
            {
                open_history(app);
                return;
            }
            if hits.btn_mode.is_some_and(|r| rect_contains(r, col, row)) {
                switch_home_mode(app);
                return;
            }
            if hits.btn_search.is_some_and(|r| rect_contains(r, col, row)) {
                let cur = std::mem::replace(
                    &mut app.screen,
                    Screen::Search {
                        input: String::new(),
                        back: None,
                    },
                );
                if let Screen::Home(h) = cur {
                    app.screen = Screen::Search {
                        input: String::new(),
                        back: Some(Back::Home(Box::new(h))),
                    };
                }
                return;
            }

            // 3. Thanh tab thể loại (mũi tên cuộn + từng tab)
            if hits
                .tab_prev_btn
                .is_some_and(|r| rect_contains(r, col, row))
            {
                if let Screen::Home(h) = &mut app.screen {
                    h.tab_scroll = h.tab_scroll.saturating_sub(3);
                    h.pin_active_tab = false;
                }
                return;
            }
            if hits
                .tab_next_btn
                .is_some_and(|r| rect_contains(r, col, row))
            {
                if let Screen::Home(h) = &mut app.screen {
                    let max_off = h.listings.len().saturating_sub(1);
                    h.tab_scroll = (h.tab_scroll + 3).min(max_off);
                    h.pin_active_tab = false;
                }
                return;
            }
            for &(rect, idx) in &hits.tab_rects {
                if rect_contains(rect, col, row) {
                    switch_home_listing(app, idx);
                    return;
                }
            }

            // 4. Nút phân trang ở footer
            if hits
                .btn_prev_page
                .is_some_and(|r| rect_contains(r, col, row))
            {
                load_home_prev_page(app);
                return;
            }
            if hits
                .btn_next_page
                .is_some_and(|r| rect_contains(r, col, row))
            {
                load_home_next_page(app, false);
                return;
            }

            // 5. Click chọn / mở truyện trong danh sách
            if rect_contains(hits.list_rows_area, col, row) {
                let clicked_idx = hits.list_offset + (row - hits.list_rows_area.y) as usize;
                let mut should_open = false;
                if let Screen::Home(h) = &mut app.screen {
                    if clicked_idx < h.items.len() {
                        let was_selected = h.list_state.selected() == Some(clicked_idx);
                        h.select(clicked_idx);
                        if was_selected || doubled {
                            should_open = true;
                        }
                    }
                }
                if should_open {
                    open_story_from_home(app);
                } else {
                    maybe_prefetch_home(app);
                }
            }
        }

        Screen::Search { .. } => {
            if hits
                .search_submit_btn
                .is_some_and(|r| rect_contains(r, col, row))
            {
                submit_search(app);
            } else if hits
                .search_cancel_btn
                .is_some_and(|r| rect_contains(r, col, row))
            {
                handle_key_search(app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
        }

        Screen::Results { .. } => {
            if hits
                .results_back_btn
                .is_some_and(|r| rect_contains(r, col, row))
            {
                handle_key_results(app, KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
                return;
            }
            if hits
                .results_new_search_btn
                .is_some_and(|r| rect_contains(r, col, row))
            {
                handle_key_results(app, KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
                return;
            }
            if rect_contains(hits.results_rows_area, col, row) {
                let clicked_idx = hits.results_offset + (row - hits.results_rows_area.y) as usize;
                let mut should_open = false;
                if let Screen::Results {
                    items, list_state, ..
                } = &mut app.screen
                {
                    if clicked_idx < items.len() {
                        let was_selected = list_state.selected() == Some(clicked_idx);
                        list_state.select(Some(clicked_idx));
                        if was_selected || doubled {
                            should_open = true;
                        }
                    }
                }
                if should_open {
                    open_story_from_results(app, clicked_idx);
                }
            }
        }

        Screen::History { .. } => {
            if rect_contains(hits.history_rows_area, col, row) {
                let clicked_idx = hits.history_offset + (row - hits.history_rows_area.y) as usize;
                let mut should_open = false;
                if let Screen::History {
                    entries, list_state, ..
                } = &mut app.screen
                {
                    if clicked_idx < entries.len() {
                        let was_selected = list_state.selected() == Some(clicked_idx);
                        list_state.select(Some(clicked_idx));
                        if was_selected || doubled {
                            should_open = true;
                        }
                    }
                }
                if should_open {
                    open_history_entry(app, clicked_idx);
                }
            }
        }

        Screen::LoadingStory { .. } => {
            if hits
                .loading_cancel_btn
                .is_some_and(|r| rect_contains(r, col, row))
            {
                handle_key(app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
        }

        Screen::Reader(r) => {
            let cur_sel = r.sel;
            let nchaps = r.chapters.len();
            if hits
                .reader_back_btn
                .is_some_and(|rc| rect_contains(rc, col, row))
            {
                leave_reader(app);
                return;
            }
            if hits
                .reader_toc_btn
                .is_some_and(|rc| rect_contains(rc, col, row))
            {
                if let Screen::Reader(r) = &mut app.screen {
                    r.show_toc = !r.show_toc;
                    r.invalidate_cache();
                }
                return;
            }
            if hits
                .reader_prev_btn
                .is_some_and(|rc| rect_contains(rc, col, row))
            {
                if cur_sel > 0 {
                    reader_goto_chapter(app, cur_sel - 1);
                }
                return;
            }
            if hits
                .reader_next_btn
                .is_some_and(|rc| rect_contains(rc, col, row))
            {
                if cur_sel + 1 < nchaps {
                    reader_goto_chapter(app, cur_sel + 1);
                }
                return;
            }
            if hits
                .reader_reload_btn
                .is_some_and(|rc| rect_contains(rc, col, row))
            {
                if nchaps > 0 {
                    reader_reload_chapter(app);
                }
                return;
            }
            if rect_contains(hits.reader_toc_rows_area, col, row) {
                let idx = hits.reader_toc_offset + (row - hits.reader_toc_rows_area.y) as usize;
                if idx < nchaps {
                    reader_goto_chapter(app, idx);
                }
            }
        }
    }
}

fn handle_mouse_scroll(app: &mut App, col: u16, row: u16, delta: isize) {
    let hits = app.hits.clone();
    match &mut app.screen {
        Screen::Home(home) => {
            if let Some(picker) = &mut home.picker {
                let n = picker.filtered_indices(&home.listings).len();
                if n > 0 {
                    let cur = picker.list_state.selected().unwrap_or(0) as isize;
                    let next = (cur + delta * 3).clamp(0, (n - 1) as isize) as usize;
                    picker.list_state.select(Some(next));
                }
                return;
            }
            // Cuộn chuột trên thanh tab → lướt qua các thể loại
            if rect_contains(hits.tab_bar_area, col, row) {
                if !home.listings.is_empty() {
                    let max_off = home.listings.len().saturating_sub(1) as isize;
                    let next = (home.tab_scroll as isize + delta * 2).clamp(0, max_off) as usize;
                    home.tab_scroll = next;
                    home.pin_active_tab = false;
                }
                return;
            }
            // Cuộn chuột trong danh sách truyện
            let mut trigger_bottom_load = false;
            if !home.items.is_empty() {
                let cur = home.selected() as isize;
                let max_idx = (home.items.len() - 1) as isize;
                let target = cur + delta * 3;
                if delta > 0 && cur >= max_idx {
                    trigger_bottom_load = true;
                }
                let next = target.clamp(0, max_idx) as usize;
                home.select(next);
            }
            if trigger_bottom_load {
                load_home_next_page(app, false);
            } else if delta > 0 {
                maybe_prefetch_home(app);
            }
        }
        Screen::Results {
            items, list_state, ..
        } => {
            if !items.is_empty() {
                let cur = list_state.selected().unwrap_or(0) as isize;
                let next = (cur + delta * 3).clamp(0, (items.len() - 1) as isize) as usize;
                list_state.select(Some(next));
            }
        }
        Screen::History {
            entries, list_state, ..
        } => {
            if !entries.is_empty() {
                let current = list_state.selected().unwrap_or(0) as isize;
                let max_index = (entries.len() - 1) as isize;
                let next = (current + delta * 3).clamp(0, max_index) as usize;
                list_state.select(Some(next));
            }
        }
        Screen::Reader(r) => {
            if r.show_toc && rect_contains(hits.reader_toc_area, col, row) {
                // Cuộn mượt danh sách mục lục bằng con trỏ toc_cursor (không tải lại chương khi lướt)
                if !r.chapters.is_empty() {
                    let max_idx = (r.chapters.len() - 1) as isize;
                    let next = (r.toc_cursor as isize + delta * 3).clamp(0, max_idx) as usize;
                    r.toc_cursor = next;
                    r.toc_state.select(Some(next));
                }
            } else {
                // Cuộn nội dung chương mượt mà (tranh cuộn nhanh hơn text)
                let step = if r.is_comic() { 8 } else { 3 };
                if delta > 0 {
                    r.scroll = r.scroll.saturating_add(step).min(hits.reader_max_scroll);
                } else {
                    r.scroll = r.scroll.saturating_sub(step);
                }
            }
        }
        _ => {}
    }
}

// ===================== Async Message Handling =====================

fn handle_msg(app: &mut App, msg: Msg) {
    match msg {
        Msg::UpdateAvailable(notice) => app.update_notice = Some(notice),
        Msg::Listings { site_id, listings } => {
            if let Screen::Home(home) = &mut app.screen {
                if home.site_id == site_id {
                    home.listings_loading = false;
                    if listings.is_empty() {
                        app.screen = Screen::Search {
                            input: String::new(),
                            back: None,
                        };
                    } else {
                        home.listings = listings
                            .into_iter()
                            .map(|(id, label)| {
                                let clean = format_listing_label(&id, &label);
                                (id, clean)
                            })
                            .collect();
                        switch_home_listing(app, 0);
                    }
                }
            }
        }

        Msg::Browse {
            request_id,
            listing,
            page,
            append,
            auto_fill,
            result,
        } => {
            let mut continue_autofill = false;
            if let Screen::Home(home) = &mut app.screen {
                if home.request_id == request_id && home.listing == listing && home.page == page {
                    home.loading = false;
                    match result {
                        Ok((stories, page_count)) => {
                            let sid = home.site_id;
                            let new_stories: Vec<SiteStory> =
                                stories.into_iter().map(|st| (sid, st)).collect();
                            let added_count;
                            if append {
                                let old_len = home.items.len();
                                let mut seen: HashSet<String> = home
                                    .items
                                    .iter()
                                    .map(|(_, st)| {
                                        if st.url.is_empty() {
                                            st.slug.clone()
                                        } else {
                                            st.url.clone()
                                        }
                                    })
                                    .collect();
                                for story in new_stories {
                                    let key = if story.1.url.is_empty() {
                                        story.1.slug.clone()
                                    } else {
                                        story.1.url.clone()
                                    };
                                    if seen.insert(key) {
                                        home.items.push(story);
                                    }
                                }
                                added_count = home.items.len().saturating_sub(old_len);
                                if !auto_fill && added_count > 0 && old_len > 0 {
                                    let next_sel =
                                        (home.selected() + 1).min(home.items.len() - 1);
                                    home.select(next_sel);
                                } else if home.list_state.selected().is_none()
                                    && !home.items.is_empty()
                                {
                                    home.select(0);
                                }
                            } else {
                                added_count = new_stories.len();
                                home.items = new_stories;
                                if home.items.is_empty() {
                                    home.list_state.select(None);
                                } else {
                                    home.select(0);
                                }
                            }
                            home.total_pages = page_count.max(1);
                            if auto_fill {
                                home.auto_fill_pages_loaded += 1;
                                if added_count > 0
                                    && home.items.len() < home.auto_fill_target
                                    && home.page < home.total_pages
                                    && home.auto_fill_pages_loaded < AUTO_FILL_MAX_PAGES
                                {
                                    continue_autofill = true;
                                }
                            }
                            if home.items.is_empty() {
                                home.note = "Chuyên mục này chưa có truyện nào.".to_string();
                            } else {
                                home.note.clear();
                            }
                        }
                        Err(e) => {
                            if append {
                                home.page = page.saturating_sub(1).max(1);
                            }
                            home.note = format!("Lỗi tải trang {page}: {e}");
                        }
                    }
                }
            }
            if continue_autofill {
                load_home_next_page(app, true);
            }
        }

        Msg::SearchPage {
            request_id,
            query,
            append,
            done,
            result,
            back,
        } => {
            if let Screen::Results {
                query: cur_q,
                request_id: cur_req,
                loading,
                items,
                list_state,
                note,
                back: result_back,
            } = &mut app.screen
            {
                if *cur_req == request_id {
                    *cur_q = query;
                    if done {
                        *loading = false;
                    }
                    if back.is_some() {
                        *result_back = back;
                    }
                    match result {
                        Ok(v) => {
                            if append {
                                let mut seen: HashSet<String> =
                                    items.iter().map(|(_, st)| st.slug.clone()).collect();
                                for item in v {
                                    if seen.insert(item.1.slug.clone()) {
                                        items.push(item);
                                    }
                                }
                                if list_state.selected().is_none() && !items.is_empty() {
                                    list_state.select(Some(0));
                                }
                            } else {
                                *items = v;
                                if items.is_empty() {
                                    list_state.select(None);
                                } else {
                                    list_state.select(Some(0));
                                }
                            }
                            if items.is_empty() && done {
                                *note = "Không tìm thấy truyện phù hợp.".to_string();
                            } else if !items.is_empty() {
                                note.clear();
                            }
                        }
                        Err(e) => {
                            if items.is_empty() {
                                *note = format!("Lỗi tìm kiếm: {e}");
                            }
                        }
                    }
                }
            }
        }

        Msg::ChaptersFirst { request_id, result } => {
            let matches_loading = matches!(
                &app.screen,
                Screen::LoadingStory { request_id: rid, .. } if *rid == request_id
            );
            if !matches_loading {
                return;
            }
            let cur = std::mem::replace(
                &mut app.screen,
                Screen::Search {
                    input: String::new(),
                    back: None,
                },
            );
            if let Screen::LoadingStory {
                site,
                story,
                back,
                resume_chapter,
                ..
            } = cur
            {
                match result {
                    Ok((chapters, total_pages)) => {
                        let story_req_id = app.next_id();
                        let mut toc_state = ListState::default();
                        let is_comic = site.kind() == StoryKind::Comic;
                        let content_loading = !chapters.is_empty() && !is_comic;
                        let chapter_urls: HashSet<String> =
                            chapters.iter().map(|c| chapter_url_key(&c.url)).collect();
                        let mut prefetching = HashSet::new();
                        let mut comic_state = ComicState::default();
                        let selected = resume_chapter_index(chapters.len(), resume_chapter);

                        if !chapters.is_empty() {
                            toc_state.select(Some(selected));
                            if is_comic {
                                comic_state.reset();
                                spawn_comic_images(
                                    &app.tx,
                                    site.clone_site(),
                                    chapters[selected].clone(),
                                    comic_state.request_id,
                                );
                            } else {
                                prefetching.insert(selected);
                                spawn_chapter(
                                    &app.tx,
                                    site.clone_site(),
                                    chapters[selected].clone(),
                                    selected,
                                    story_req_id,
                                );
                                if let Some(second) = chapters.get(selected + 1) {
                                    prefetching.insert(selected + 1);
                                    spawn_chapter(
                                        &app.tx,
                                        site.clone_site(),
                                        second.clone(),
                                        selected + 1,
                                        story_req_id,
                                    );
                                }
                                if selected > 0 {
                                    if let Some(previous) = chapters.get(selected - 1) {
                                        prefetching.insert(selected - 1);
                                        spawn_chapter(
                                            &app.tx,
                                            site.clone_site(),
                                            previous.clone(),
                                            selected - 1,
                                            story_req_id,
                                        );
                                    }
                                }
                            }
                        }

                        let cancel_chapters = Arc::new(AtomicBool::new(false));
                        let total_pages = total_pages.max(1);
                        let chapters_loading = total_pages > 1;
                        if chapters_loading {
                            spawn_chapters_remaining(
                                &app.tx,
                                site.clone_site(),
                                story.clone(),
                                total_pages,
                                story_req_id,
                                Arc::clone(&cancel_chapters),
                            );
                        }

                        if let Some(chapter) = chapters.get(selected) {
                            let _ = crate::history::save(
                                site.id(),
                                &story,
                                selected + 1,
                                &chapter.title,
                            );
                        }

                        app.screen = Screen::Reader(ReaderState {
                            story_req_id,
                            site,
                            story,
                            chapters,
                            chapter_urls,
                            chapters_loading,
                            chapters_loaded_pages: 1,
                            chapters_total_pages: total_pages,
                            cancel_chapters,
                            sel: selected,
                            toc_cursor: selected,
                            toc_state,
                            show_toc: true,
                            content: None,
                            content_loading,
                            chapter_cache: HashMap::new(),
                            prefetching,
                            scroll: 0,
                            wrapped_cache: None,
                            comic: comic_state,
                            back: Some(back),
                        });
                    }
                    Err(e) => {
                        let mut s = back.into_screen();
                        match &mut s {
                            Screen::Home(h) => {
                                h.note = format!("Lỗi tải chương: {e}");
                            }
                            Screen::Results { note, .. } => {
                                *note = format!("Lỗi tải chương: {e}");
                            }
                            Screen::History { note, .. } => {
                                *note = format!("Lỗi tải chương: {e}");
                            }
                            _ => {}
                        }
                        app.screen = s;
                    }
                }
            }
        }

        Msg::ChaptersBatch {
            story_req_id,
            chapters,
            loaded_pages,
            total_pages,
            done,
        } => {
            let tx = app.tx.clone();
            if let Screen::Reader(r) = &mut app.screen {
                if r.story_req_id == story_req_id {
                    let old_len = r.chapters.len();
                    for mut ch in chapters {
                        let key = chapter_url_key(&ch.url);
                        if r.chapter_urls.insert(key) {
                            ch.index = r.chapters.len() + 1;
                            r.chapters.push(ch);
                        }
                    }
                    r.chapters_loaded_pages = loaded_pages;
                    r.chapters_total_pages = total_pages.max(1);
                    if done {
                        r.chapters_loading = false;
                    }
                    // Nếu đang đứng ở chương cuối của trang cũ và vừa có thêm chương mới → cập nhật dòng cuối & prefetch
                    if r.chapters.len() > old_len && r.sel + 1 == old_len {
                        r.invalidate_cache();
                        reader_prefetch_next(&tx, r);
                    }
                }
            }
        }

        Msg::Chapter {
            story_req_id,
            index,
            result,
        } => {
            let tx = app.tx.clone();
            if let Screen::Reader(r) = &mut app.screen {
                if r.story_req_id == story_req_id {
                    r.prefetching.remove(&index);
                    match result {
                        Ok(text) => {
                            r.chapter_cache.insert(index, text.clone());
                            if r.sel == index {
                                r.content_loading = false;
                                r.content = Some(text);
                                r.invalidate_cache();
                                reader_prefetch_next(&tx, r);
                            }
                        }
                        Err(e) => {
                            if r.sel == index {
                                r.content_loading = false;
                                r.content = Some(format!("Lỗi tải chương: {e}"));
                                r.invalidate_cache();
                            }
                        }
                    }
                }
            }
        }

        Msg::ComicImages { request_id, result } => {
            let tx = app.tx.clone();
            if let Screen::Reader(r) = &mut app.screen {
                if r.comic.request_id == request_id {
                    r.comic.loading_urls = false;
                    match result {
                        Ok(urls) => {
                            r.comic.error = None;
                            r.comic.urls = urls;
                            r.comic.pages = (0..r.comic.urls.len())
                                .map(|_| ComicPageState::Pending)
                                .collect();
                            r.comic.loading_pages.clear();
                            r.comic.inflight = 0;
                            comic_pump(&tx, r, app.comic_graphics.enabled);
                        }
                        Err(e) => {
                            r.comic.error = Some(e);
                        }
                    }
                }
            }
        }

        Msg::ComicPage {
            request_id,
            page,
            result,
        } => {
            let tx = app.tx.clone();
            if let Screen::Reader(r) = &mut app.screen {
                if r.comic.request_id == request_id {
                    r.comic.loading_pages.remove(&page);
                    r.comic.inflight = r.comic.inflight.saturating_sub(1);
                    if let Some(slot) = r.comic.pages.get_mut(page) {
                        *slot = match result {
                            Ok(img) => ComicPageState::Ready(Arc::new(img)),
                            Err(e) => ComicPageState::Failed(e),
                        };
                    }
                    comic_pump(&tx, r, app.comic_graphics.enabled);
                }
            }
        }
    }
}

// ===================== Async Workers =====================

fn spawn_listings(tx: &Sender<Msg>, site_id: &'static str) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let listings = find_site(site_id)
            .map(|s| s.listings())
            .unwrap_or_default();
        let _ = tx.send(Msg::Listings { site_id, listings });
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_browse_mode(
    tx: &Sender<Msg>,
    site_id: &'static str,
    listing: usize,
    listing_id: String,
    page: usize,
    request_id: u64,
    append: bool,
    auto_fill: bool,
) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let result = (|| -> std::result::Result<(Vec<Story>, usize), String> {
            let site = find_site(site_id).map_err(|e| e.to_string())?;
            site.browse_with_total(&listing_id, page)
                .map_err(|e| e.to_string())
        })();
        let _ = tx.send(Msg::Browse {
            request_id,
            listing,
            page,
            append,
            auto_fill,
            result,
        });
    });
}

fn spawn_search(tx: &Sender<Msg>, request_id: u64, query: String, back: Option<Back>) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        // Gửi trang 1 ngay lập tức để hiện kết quả trong < 0.5s,
        // rồi tải song song các trang kế (tối đa SEARCH_MAX_PAGES) ở nền.
        let mut first_batch = Vec::new();
        let mut first_err = None;
        let mut more_sites: Vec<(Box<dyn Site>, usize)> = Vec::new();

        for s in registry() {
            match s.search_page_with_total(&query, 1) {
                Ok((stories, total_pages)) => {
                    for st in stories {
                        first_batch.push((s.id(), st));
                    }
                    let capped = total_pages.min(SEARCH_MAX_PAGES);
                    if capped > 1 {
                        more_sites.push((s, capped));
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e.to_string());
                    }
                }
            }
        }

        let has_more = !more_sites.is_empty();
        let first_res = if first_batch.is_empty() {
            if let Some(err) = first_err {
                Err(err)
            } else {
                Ok(first_batch)
            }
        } else {
            Ok(first_batch)
        };
        let _ = tx.send(Msg::SearchPage {
            request_id,
            query: query.clone(),
            append: false,
            done: !has_more,
            result: first_res,
            back,
        });

        if !has_more {
            return;
        }

        for (site, total_pages) in more_sites {
            let pages: Vec<usize> = (2..=total_pages).collect();
            for chunk in pages.chunks(PARALLEL_PAGES) {
                let batch: Vec<Vec<SiteStory>> = std::thread::scope(|scope| {
                    let handles: Vec<_> = chunk
                        .iter()
                        .map(|&page| {
                            let s = site.clone_site();
                            let q = query.clone();
                            scope.spawn(move || {
                                s.search_page_with_total(&q, page)
                                    .map(|(v, _)| v.into_iter().map(|st| (s.id(), st)).collect())
                                    .unwrap_or_default()
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().unwrap_or_default())
                        .collect()
                });
                let flattened: Vec<SiteStory> = batch.into_iter().flatten().collect();
                if flattened.is_empty() {
                    break;
                }
                let _ = tx.send(Msg::SearchPage {
                    request_id,
                    query: query.clone(),
                    append: true,
                    done: false,
                    result: Ok(flattened),
                    back: None,
                });
            }
        }

        let _ = tx.send(Msg::SearchPage {
            request_id,
            query,
            append: true,
            done: true,
            result: Ok(vec![]),
            back: None,
        });
    });
}

fn spawn_chapters_remaining(
    tx: &Sender<Msg>,
    site: Box<dyn Site>,
    story: Story,
    total_pages: usize,
    story_req_id: u64,
    cancel: Arc<AtomicBool>,
) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let pages: Vec<usize> = (2..=total_pages).collect();
        let mut loaded = 1usize;

        for chunk in pages.chunks(PARALLEL_PAGES) {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let batch: Vec<Vec<Chapter>> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|&page| {
                        let s = site.clone_site();
                        let st = story.clone();
                        scope.spawn(move || s.chapters_page(&st, page).unwrap_or_default())
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            });
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            loaded += chunk.len();
            let chapters: Vec<Chapter> = batch.into_iter().flatten().collect();
            let empty_chunk = chapters.is_empty();
            let done = empty_chunk || loaded >= total_pages;
            let _ = tx.send(Msg::ChaptersBatch {
                story_req_id,
                chapters,
                loaded_pages: loaded.min(total_pages),
                total_pages,
                done,
            });
            if done {
                return;
            }
        }
    });
}

fn spawn_chapter(
    tx: &Sender<Msg>,
    site: Box<dyn Site>,
    chapter: Chapter,
    index: usize,
    story_req_id: u64,
) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let result = site.chapter_text(&chapter).map_err(|e| e.to_string());
        let _ = tx.send(Msg::Chapter {
            story_req_id,
            index,
            result,
        });
    });
}

fn spawn_comic_images(
    tx: &Sender<Msg>,
    site: Box<dyn Site>,
    chapter: Chapter,
    request_id: u64,
) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let result = site.chapter_images(&chapter).map_err(|e| e.to_string());
        let _ = tx.send(Msg::ComicImages { request_id, result });
    });
}

fn spawn_comic_page(
    tx: &Sender<Msg>,
    site: Box<dyn Site>,
    chapter: Chapter,
    url: String,
    page: usize,
    request_id: u64,
    native_images: bool,
) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let result = (|| -> std::result::Result<ComicImage, String> {
            let bytes = site
                .image_bytes(&chapter, &url)
                .map_err(|e| e.to_string())?;
            let img = image::load_from_memory(&bytes)
                .map_err(|e| format!("không đọc được ảnh trang {}: {e}", page + 1))?;
            if native_images {
                let png = comic_graphics::encode_png(img, bytes)
                    .map_err(|e| format!("không chuẩn bị được ảnh trang {}: {e}", page + 1))?;
                return Ok(ComicImage {
                    w: png.0,
                    h: png.1,
                    rgb: Vec::new(),
                    png: Some(png.2.into()),
                });
            }
            let img = img.resize(
                COMIC_IMAGE_WIDTH,
                u32::MAX,
                image::imageops::FilterType::Triangle,
            );
            let rgb = img.to_rgb8();
            Ok(ComicImage {
                w: rgb.width(),
                h: rgb.height(),
                rgb: rgb.into_raw(),
                png: None,
            })
        })();
        let _ = tx.send(Msg::ComicPage {
            request_id,
            page,
            result,
        });
    });
}

// ===================== Rendering =====================

fn draw(f: &mut ratatui::Frame, app: &mut App) {
    let prev_list_rows = app.hits.list_visible_rows;
    app.hits = LayoutHits {
        list_visible_rows: prev_list_rows,
        ..LayoutHits::default()
    };
    let area = f.area();
    if area.width < 12 || area.height < 6 {
        f.render_widget(
            Paragraph::new("Cửa sổ quá nhỏ — hãy phóng to terminal.")
                .style(Style::default().fg(theme::CORAL)),
            area,
        );
        return;
    }

    let area = if let Some(notice) = &app.update_notice {
        let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
        f.render_widget(
            Paragraph::new(notice.as_str()).style(Style::default().fg(theme::GOLD)),
            rows[0],
        );
        rows[1]
    } else {
        area
    };
    let frame_idx = app.frame;
    match &mut app.screen {
        Screen::Home(home) => draw_home(f, area, home, frame_idx, &mut app.hits),
        Screen::Search { input, .. } => draw_search(f, area, input, &mut app.hits),
        Screen::Results {
            query,
            loading,
            items,
            list_state,
            note,
            ..
        } => draw_results(
            f,
            area,
            query,
            *loading,
            items,
            list_state,
            note,
            frame_idx,
            &mut app.hits,
        ),
        Screen::History {
            entries,
            list_state,
            note,
            ..
        } => draw_history(f, area, entries, list_state, note, &mut app.hits),
        Screen::LoadingStory { story, site, .. } => {
            draw_loading_story(f, area, site.display_name(), story, frame_idx, &mut app.hits)
        }
        Screen::Reader(reader) => {
            draw_reader(f, area, reader, frame_idx, &mut app.hits, app.comic_graphics)
        }
    }
}

fn draw_home(
    f: &mut ratatui::Frame,
    area: Rect,
    home: &mut HomeState,
    frame_idx: usize,
    hits: &mut LayoutHits,
) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Top app bar
            Constraint::Length(3), // Scrollable category tab bar
            Constraint::Min(5),    // Story list table
            Constraint::Length(1), // Status & pagination bar
            Constraint::Length(1), // Keycap help bar
        ])
        .split(area);

    let top_bar = layout[0];
    let tab_bar = layout[1];
    let list_outer = layout[2];
    let status_bar = layout[3];
    let help_bar = layout[4];

    // ---- 1. Top App Bar ----
    draw_home_top_bar(f, top_bar, home, hits);

    // ---- 2. Scrollable Category Tab Bar ----
    draw_category_tabs(f, tab_bar, home, frame_idx, hits);

    // ---- 3. Story List ----
    hits.list_area = list_outer;
    let cur_label = home
        .listings
        .get(home.listing)
        .map(|(_, l)| l.as_str())
        .unwrap_or("Đang kết nối");

    let mut title_spans = vec![
        Span::styled(" ✦ ", Style::default().fg(theme::GOLD)),
        Span::styled(
            cur_label.to_string(),
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {} truyện ", home.items.len()),
            Style::default().fg(theme::MINT),
        ),
    ];
    if home.loading {
        title_spans.push(Span::styled(
            format!(
                " {} Đang tải trang {}... ",
                SPINNER[frame_idx % SPINNER.len()],
                home.page
            ),
            Style::default()
                .fg(theme::GOLD)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let right_title = Line::from(vec![
        Span::styled(" Trang ", Style::default().fg(theme::TEXT_MUTED)),
        Span::styled(
            format!("{}", home.page),
            Style::default()
                .fg(theme::GOLD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("/{} ", home.total_pages.max(1)),
            Style::default().fg(theme::LAVENDER),
        ),
    ]);

    let list_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if home.picker.is_some() {
            theme::BORDER
        } else {
            theme::BORDER_FOCUS
        }))
        .title(Line::from(title_spans))
        .title_top(right_title.alignment(Alignment::Right));

    let inner = list_block.inner(list_outer);
    f.render_widget(list_block, list_outer);

    if home.items.is_empty() {
        hits.list_rows_area = Rect::default();
        hits.list_visible_rows = inner.height.saturating_sub(2) as usize;
        let msg_lines = if home.listings_loading {
            vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        format!("  {} ", SPINNER[frame_idx % SPINNER.len()]),
                        Style::default()
                            .fg(theme::CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "Đang kết nối & tải danh mục thể loại...",
                        Style::default().fg(theme::TEXT_PRIMARY),
                    ),
                ]),
            ]
        } else if home.loading {
            vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        format!("  {} ", SPINNER[frame_idx % SPINNER.len()]),
                        Style::default()
                            .fg(theme::GOLD)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("Đang tải trang {} cho ", home.page),
                        Style::default().fg(theme::TEXT_PRIMARY),
                    ),
                    Span::styled(
                        cur_label.to_string(),
                        Style::default()
                            .fg(theme::CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("...", Style::default().fg(theme::TEXT_PRIMARY)),
                ]),
            ]
        } else {
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "  {}",
                        if home.note.is_empty() {
                            format!("Thể loại '{cur_label}' hiện chưa có truyện.")
                        } else {
                            home.note.clone()
                        }
                    ),
                    Style::default().fg(theme::CORAL),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "  Nhấn r để tải lại hoặc chọn thể loại khác bằng Tab / chuột.",
                    Style::default().fg(theme::TEXT_MUTED),
                )),
            ]
        };
        f.render_widget(
            Paragraph::new(msg_lines).wrap(Wrap { trim: false }),
            inner,
        );
    } else {
        // Bảng có dòng tiêu đề cột + danh sách + thanh cuộn
        let has_header = inner.height >= 4;
        let (col_header_area, rows_area) = if has_header {
            (
                Rect {
                    height: 1,
                    ..inner
                },
                Rect {
                    y: inner.y + 1,
                    height: inner.height.saturating_sub(1),
                    ..inner
                },
            )
        } else {
            (Rect::default(), inner)
        };

        let content_width = rows_area.width.saturating_sub(1) as usize; // chừa 1 cột cho scrollbar
        let cols = StoryColumns::for_width(content_width, false);

        if has_header {
            f.render_widget(
                Paragraph::new(cols.header_line(false)).style(Style::default().bg(theme::BG_HEADER)),
                col_header_area,
            );
        }

        hits.list_rows_area = Rect {
            width: rows_area.width.saturating_sub(1),
            ..rows_area
        };
        hits.list_visible_rows = rows_area.height as usize;

        if home.list_state.selected().is_none() {
            home.list_state.select(Some(0));
        }
        let selected_idx = home.selected();

        let rows: Vec<ListItem> = home
            .items
            .iter()
            .enumerate()
            .map(|(i, (sid, st))| {
                let is_sel = i == selected_idx;
                ListItem::new(cols.story_line(i, sid, st, is_sel, false))
            })
            .collect();

        let list = List::new(rows).highlight_style(
            Style::default()
                .bg(theme::BG_SELECTED)
                .add_modifier(Modifier::BOLD),
        );
        f.render_stateful_widget(list, hits.list_rows_area, &mut home.list_state);
        hits.list_offset = home.list_state.offset();

        // Scrollbar bên phải
        let mut sb_state = ScrollbarState::new(home.items.len()).position(selected_idx);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_symbol("┃")
            .track_symbol(Some("│"))
            .thumb_style(Style::default().fg(theme::CYAN))
            .track_style(Style::default().fg(theme::TEXT_DIM));
        f.render_stateful_widget(scrollbar, rows_area, &mut sb_state);
    }

    // ---- 4. Status & Pagination Bar ----
    draw_home_status_bar(f, status_bar, home, frame_idx, hits);

    // ---- 5. Keycap Help Bar ----
    let help = keycap_line(&[
        ("Tab/←→", "Chuyên mục", theme::CYAN),
        ("g", "Tất cả thể loại", theme::LAVENDER),
        ("↑↓/Cuộn", "Chọn", theme::GOLD),
        ("Click×2/Enter", "Đọc", theme::MINT),
        ("H", "Lịch sử", theme::GOLD),
        ("/", "Tìm kiếm", theme::TEAL),
        ("v", "Chữ ⇄ Tranh", theme::LAVENDER),
        ("q", "Thoát", theme::CORAL),
    ]);
    f.render_widget(Paragraph::new(help), help_bar);

    // ---- 6. Category Picker Modal (nếu đang mở) ----
    if home.picker.is_some() {
        draw_category_picker(f, area, home, hits);
    }
}

fn draw_home_top_bar(
    f: &mut ratatui::Frame,
    area: Rect,
    home: &HomeState,
    hits: &mut LayoutHits,
) {
    // Nền thanh trên cùng
    f.render_widget(
        Paragraph::new("").style(Style::default().bg(theme::BG_HEADER)),
        area,
    );

    let cat_count = home.listings.len();
    // Ưu tiên giữ nút lịch sử luôn hiện trên thanh công cụ. Terminal hẹp sẽ dùng
    // nhãn rút gọn để nút vẫn nhìn thấy và bấm được.
    let compact = area.width < 72;
    let btn_cat_text = if compact {
        " ☰ ".to_string()
    } else if cat_count > 0 {
        format!(" ☰ Thể loại ({cat_count}) ")
    } else {
        " ☰ Thể loại ".to_string()
    };
    let btn_search_text = if compact {
        " 🔍 ".to_string()
    } else {
        " 🔍 Tìm kiếm ".to_string()
    };
    let btn_history_text = if compact {
        " 📚 ".to_string()
    } else {
        " 📚 Lịch sử ".to_string()
    };

    let btn_cat_w = display_width(&btn_cat_text) as u16;
    let btn_search_w = display_width(&btn_search_text) as u16;
    let btn_history_w = display_width(&btn_history_text) as u16;
    let right_total = btn_cat_w + 1 + btn_history_w + 1 + btn_search_w + 1;

    // Nút chuyển mode Truyện chữ ⇄ Truyện tranh (chỉ hiện khi còn đủ chỗ bên trái)
    let mode_txt = if home.kind == StoryKind::Comic {
        " 🖼️ Tranh ⇄ ".to_string()
    } else {
        " 📖 Chữ ⇄ ".to_string()
    };
    let mode_w = display_width(&mode_txt) as u16;
    let show_mode = area.width >= 84;
    let mode_w_used: usize = if show_mode { mode_w as usize + 1 } else { 0 };

    // Phần bên trái: Brand + Site + Mode + Current Category badge
    let left_w = area.width.saturating_sub(right_total);
    let mut left_spans = vec![
        Span::styled(
            " 📖 NOVEL ",
            Style::default()
                .bg(theme::BG_TAB_ACTIVE)
                .fg(theme::FG_TAB_ACTIVE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(theme::BG_HEADER)),
        Span::styled(
            format!(" {} ", home.site_id),
            Style::default()
                .bg(theme::BG_BTN)
                .fg(theme::GOLD)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if show_mode {
        left_spans.push(Span::styled(" ", Style::default().bg(theme::BG_HEADER)));
        left_spans.push(Span::styled(
            mode_txt.clone(),
            Style::default()
                .bg(theme::GOLD)
                .fg(theme::BG_HEADER)
                .add_modifier(Modifier::BOLD),
        ));
        let mode_x = area.x + 10 + 1 + (home.site_id.len() as u16 + 2) + 1;
        if mode_x + mode_w <= area.x + left_w {
            hits.btn_mode = Some(Rect {
                x: mode_x,
                y: area.y,
                width: mode_w,
                height: 1,
            });
        }
    }

    if let Some((id, label)) = home.listings.get(home.listing) {
        let (group_name, group_color) = listing_group(id);
        let pos_badge = format!(" {}/{} ", home.listing + 1, home.listings.len());
        let used = 10
            + 1
            + home.site_id.len()
            + 2
            + mode_w_used
            + 3
            + display_width(group_name)
            + 3
            + display_width(&pos_badge)
            + 1;
        let max_label = (left_w as usize).saturating_sub(used);
        if max_label >= 6 {
            left_spans.push(Span::styled(
                " ▸ ",
                Style::default().bg(theme::BG_HEADER).fg(theme::TEXT_MUTED),
            ));
            left_spans.push(Span::styled(
                format!("[{group_name}] "),
                Style::default().bg(theme::BG_HEADER).fg(group_color),
            ));
            left_spans.push(Span::styled(
                truncate_ellipsis(label, max_label),
                Style::default()
                    .bg(theme::BG_HEADER)
                    .fg(theme::TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ));
            left_spans.push(Span::styled(
                pos_badge,
                Style::default().bg(theme::BG_HEADER).fg(theme::LAVENDER),
            ));
        }
    }

    f.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(theme::BG_HEADER)),
        Rect {
            width: left_w,
            ..area
        },
    );

    // Phần nút bấm bên phải
    if area.width > right_total + 8 {
        let search_x = area.right().saturating_sub(btn_search_w);
        let history_x = search_x.saturating_sub(btn_history_w + 1);
        let cat_x = history_x.saturating_sub(btn_cat_w + 1);

        let cat_rect = Rect {
            x: cat_x,
            y: area.y,
            width: btn_cat_w,
            height: 1,
        };
        let search_rect = Rect {
            x: search_x,
            y: area.y,
            width: btn_search_w,
            height: 1,
        };
        let history_rect = Rect {
            x: history_x,
            y: area.y,
            width: btn_history_w,
            height: 1,
        };

        f.render_widget(
            Paragraph::new(Span::styled(
                btn_cat_text,
                Style::default()
                    .bg(theme::BG_BTN_ACCENT)
                    .fg(theme::TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            )),
            cat_rect,
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                btn_search_text,
                Style::default()
                    .bg(theme::BG_BTN)
                    .fg(theme::TEAL)
                    .add_modifier(Modifier::BOLD),
            )),
            search_rect,
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                btn_history_text,
                Style::default()
                    .bg(theme::BG_BTN)
                    .fg(theme::GOLD)
                    .add_modifier(Modifier::BOLD),
            )),
            history_rect,
        );

        hits.btn_categories = Some(cat_rect);
        hits.btn_search = Some(search_rect);
        hits.btn_history = Some(history_rect);
    }
}

fn draw_category_tabs(
    f: &mut ratatui::Frame,
    area: Rect,
    home: &mut HomeState,
    frame_idx: usize,
    hits: &mut LayoutHits,
) {
    hits.tab_bar_area = area;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER))
        .title(Line::from(vec![
            Span::styled(" Chuyên mục & Thể loại ", Style::default().fg(theme::LAVENDER)),
            Span::styled("(click hoặc cuộn chuột)", Style::default().fg(theme::TEXT_DIM)),
            Span::raw(" "),
        ]));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if home.listings.is_empty() {
        let msg = if home.listings_loading {
            format!(" {} Đang tải danh sách thể loại...", SPINNER[frame_idx % SPINNER.len()])
        } else {
            " Không có danh mục.".to_string()
        };
        f.render_widget(
            Paragraph::new(Span::styled(msg, Style::default().fg(theme::TEXT_MUTED))),
            inner,
        );
        return;
    }

    let avail = inner.width as usize;
    if avail < 6 {
        return;
    }

    if home.pin_active_tab {
        home.tab_scroll =
            ensure_tab_visible(&home.listings, home.listing, home.tab_scroll, avail);
    } else {
        home.tab_scroll = home.tab_scroll.min(home.listings.len().saturating_sub(1));
        // Nếu người dùng cuộn chuột quá sát cuối mà bên phải còn dư chỗ, kéo lại cho đầy thanh tab
        while home.tab_scroll > 0 {
            let cand = home.tab_scroll - 1;
            let win = compute_visible_tabs(&home.listings, home.listing, cand, avail);
            if win.end == home.listings.len() {
                home.tab_scroll = cand;
            } else {
                break;
            }
        }
    }

    let window = compute_visible_tabs(&home.listings, home.listing, home.tab_scroll, avail);
    let mut x = inner.x;
    let y = inner.y;

    // Nút cuộn trái ◀ +N
    if window.start > 0 {
        let txt = format!(" ◀ +{} ", window.start);
        let w = display_width(&txt) as u16;
        if x + w <= inner.right() {
            let rect = Rect {
                x,
                y,
                width: w,
                height: 1,
            };
            f.render_widget(
                Paragraph::new(Span::styled(
                    txt,
                    Style::default()
                        .bg(theme::BG_BTN)
                        .fg(theme::GOLD)
                        .add_modifier(Modifier::BOLD),
                )),
                rect,
            );
            hits.tab_prev_btn = Some(rect);
            x = x.saturating_add(w + 1);
        }
    }

    // Các tab hiển thị trong cửa sổ
    let right_hidden = home.listings.len().saturating_sub(window.end);
    let right_reserve = if right_hidden > 0 {
        (display_width(&format!(" +{right_hidden} ▶ ")) + 1) as u16
    } else {
        0
    };
    let tabs_max_x = inner.right().saturating_sub(right_reserve);

    for idx in window.start..window.end {
        let (id, label) = &home.listings[idx];
        let is_active = idx == home.listing;
        let remain = tabs_max_x.saturating_sub(x) as usize;
        if remain < 3 {
            break;
        }
        let pill = if is_active {
            let inner_max = remain.saturating_sub(4).max(1);
            format!(" ✦ {} ", truncate_ellipsis(label, inner_max))
        } else {
            let inner_max = remain.saturating_sub(2).max(1);
            format!(" {} ", truncate_ellipsis(label, inner_max))
        };
        let w = (display_width(&pill) as u16).min(tabs_max_x.saturating_sub(x));
        let rect = Rect {
            x,
            y,
            width: w,
            height: 1,
        };
        let style = if is_active {
            Style::default()
                .bg(theme::BG_TAB_ACTIVE)
                .fg(theme::FG_TAB_ACTIVE)
                .add_modifier(Modifier::BOLD)
        } else {
            let (_, grp_color) = listing_group(id);
            Style::default().bg(theme::BG_TAB_INACTIVE).fg(grp_color)
        };
        f.render_widget(Paragraph::new(Span::styled(pill, style)), rect);
        hits.tab_rects.push((rect, idx));
        x = x.saturating_add(w + 1);
    }

    // Nút cuộn phải +M ▶
    if right_hidden > 0 {
        let txt = format!(" +{right_hidden} ▶ ");
        let w = display_width(&txt) as u16;
        let rx = inner.right().saturating_sub(w);
        if rx >= inner.x {
            let rect = Rect {
                x: rx,
                y,
                width: w,
                height: 1,
            };
            f.render_widget(
                Paragraph::new(Span::styled(
                    txt,
                    Style::default()
                        .bg(theme::BG_BTN)
                        .fg(theme::GOLD)
                        .add_modifier(Modifier::BOLD),
                )),
                rect,
            );
            hits.tab_next_btn = Some(rect);
        }
    }
}

fn draw_home_status_bar(
    f: &mut ratatui::Frame,
    area: Rect,
    home: &HomeState,
    frame_idx: usize,
    hits: &mut LayoutHits,
) {
    // Nút lịch sử nằm ngay dưới danh sách truyện (cạnh nút phân trang) để
    // luôn dễ thấy và bấm được, ngoài nút trên thanh công cụ phía trên.
    // Terminal hẹp thì rút nhãn thành "📚 LS" thay vì ẩn nút.
    let hist_txt = if area.width < 72 {
        " 📚 LS "
    } else {
        " 📚 Lịch sử (H) "
    };
    let hist_w = display_width(hist_txt) as u16;
    let prev_txt = " ◀ Trang trước ";
    let next_txt = " Tải thêm ▶ ";
    let prev_w = display_width(prev_txt) as u16;
    let next_w = display_width(next_txt) as u16;
    let btns_total = hist_w + 1 + prev_w + 1 + next_w + 1;
    let show_paging = area.width > btns_total + 10;
    let show_history = show_paging || area.width > hist_w + 10;
    let shown_total = if show_paging {
        btns_total
    } else if show_history {
        hist_w + 1
    } else {
        0
    };

    let left_w = area.width.saturating_sub(shown_total);
    let left_line = if home.loading {
        Line::from(vec![
            Span::styled(
                format!(" {} ", SPINNER[frame_idx % SPINNER.len()]),
                Style::default()
                    .fg(theme::GOLD)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("Đang tải trang {}/{}...", home.page, home.total_pages.max(1)),
                Style::default().fg(theme::GOLD),
            ),
            Span::styled(
                format!("  ({} truyện đã hiển thị)", home.items.len()),
                Style::default().fg(theme::TEXT_MUTED),
            ),
        ])
    } else if !home.note.is_empty() {
        Line::from(Span::styled(
            format!(" ⚠ {}", home.note),
            Style::default().fg(theme::CORAL),
        ))
    } else {
        let sel_pos = if home.items.is_empty() {
            0
        } else {
            home.selected() + 1
        };
        Line::from(vec![
            Span::styled(" ◉ ", Style::default().fg(theme::MINT)),
            Span::styled(
                format!("Trang {}/{}", home.page, home.total_pages.max(1)),
                Style::default()
                    .fg(theme::LAVENDER)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ·  ", Style::default().fg(theme::TEXT_DIM)),
            Span::styled(
                format!("Đang chọn {}/{} truyện", sel_pos, home.items.len()),
                Style::default().fg(theme::MINT),
            ),
            if home.page < home.total_pages {
                Span::styled(
                    "  ·  Cuộn xuống cuối để tải thêm tự động",
                    Style::default().fg(theme::TEXT_MUTED),
                )
            } else {
                Span::styled("  ·  Đã tải hết", Style::default().fg(theme::TEXT_MUTED))
            },
        ])
    };

    f.render_widget(
        Paragraph::new(left_line),
        Rect {
            width: left_w,
            ..area
        },
    );

    // Ưu tiên nút lịch sử: khi không đủ chỗ cho cả 3 nút thì chỉ ẩn nút
    // phân trang, giữ lại nút lịch sử để người dùng không "mất" lối vào.
    if show_history {
        let next_anchor = if show_paging {
            area.right().saturating_sub(next_w + 1)
        } else {
            area.right().saturating_sub(hist_w + 1)
        };
        let prev_x = next_anchor.saturating_sub(prev_w + 1);
        let hist_x = if show_paging {
            prev_x.saturating_sub(hist_w + 1)
        } else {
            area.right().saturating_sub(hist_w + 1)
        };
        let next_x = next_anchor;

        let can_prev = show_paging && home.page > 1 && !home.loading;
        let can_next = show_paging && home.page < home.total_pages && !home.loading;

        let hist_rect = Rect {
            x: hist_x,
            y: area.y,
            width: hist_w,
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                hist_txt,
                Style::default()
                    .bg(theme::BG_BTN_ACCENT)
                    .fg(theme::GOLD)
                    .add_modifier(Modifier::BOLD),
            )),
            hist_rect,
        );
        hits.btn_history_list = Some(hist_rect);

        if show_paging {
            let prev_rect = Rect {
                x: prev_x,
                y: area.y,
                width: prev_w,
                height: 1,
            };
            let next_rect = Rect {
                x: next_x,
                y: area.y,
                width: next_w,
                height: 1,
            };

            f.render_widget(
                Paragraph::new(Span::styled(
                    prev_txt,
                    if can_prev {
                        Style::default()
                            .bg(theme::BG_BTN)
                            .fg(theme::CYAN)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().bg(theme::BG_HEADER).fg(theme::TEXT_DIM)
                    },
                )),
                prev_rect,
            );
            f.render_widget(
                Paragraph::new(Span::styled(
                    next_txt,
                    if can_next {
                        Style::default()
                            .bg(theme::BG_BTN_OK)
                            .fg(theme::TEXT_PRIMARY)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().bg(theme::BG_HEADER).fg(theme::TEXT_DIM)
                    },
                )),
                next_rect,
            );

            if can_prev {
                hits.btn_prev_page = Some(prev_rect);
            }
            if can_next {
                hits.btn_next_page = Some(next_rect);
            }
        }
    }
}

fn draw_category_picker(
    f: &mut ratatui::Frame,
    area: Rect,
    home: &mut HomeState,
    hits: &mut LayoutHits,
) {
    let modal_w = (area.width.saturating_sub(8)).clamp(36, 76);
    let modal_h = (area.height.saturating_sub(6)).clamp(12, 32);
    let modal = centered_rect(area, modal_w, modal_h);
    hits.picker_area = modal;

    f.render_widget(Clear, modal);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER_MODAL))
        .style(Style::default().bg(theme::BG_MODAL))
        .title(Line::from(vec![
            Span::styled(" ☰ Chọn chuyên mục / thể loại ", Style::default().fg(theme::GOLD).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("({}) ", home.listings.len()),
                Style::default().fg(theme::LAVENDER),
            ),
        ]));
    let inner = block.inner(modal);
    f.render_widget(block, modal);

    // Nút đóng ở góc trên phải viền modal
    let close_txt = " ✕ Đóng ";
    let close_w = display_width(close_txt) as u16;
    let close_rect = Rect {
        x: modal.right().saturating_sub(close_w + 2),
        y: modal.y,
        width: close_w,
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            close_txt,
            Style::default()
                .bg(theme::BG_BTN_DANGER)
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        close_rect,
    );
    hits.picker_close_btn = Some(close_rect);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Filter input
            Constraint::Min(3),    // Filtered list
            Constraint::Length(1), // Hint
        ])
        .split(inner);

    let Some(picker) = &mut home.picker else {
        return;
    };

    // Ô lọc nhanh
    let filter_box = Paragraph::new(Line::from(vec![
        Span::styled(" 🔍 ", Style::default().fg(theme::TEAL)),
        Span::styled(
            if picker.filter.is_empty() {
                "Gõ để lọc nhanh (hỗ trợ không dấu, vd: tien hiep)...".to_string()
            } else {
                format!("{}▌", picker.filter)
            },
            if picker.filter.is_empty() {
                Style::default().fg(theme::TEXT_DIM)
            } else {
                Style::default()
                    .fg(theme::TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD)
            },
        ),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme::CYAN))
            .style(Style::default().bg(theme::BG_HEADER)),
    );
    f.render_widget(filter_box, chunks[0]);

    // Danh sách thể loại
    let filtered = picker.filtered_indices(&home.listings);
    let rows_area = Rect {
        width: chunks[1].width.saturating_sub(1),
        ..chunks[1]
    };
    hits.picker_rows_area = rows_area;

    if filtered.is_empty() {
        f.render_widget(
            Paragraph::new("  Không có thể loại khớp từ khóa.")
                .style(Style::default().fg(theme::CORAL).bg(theme::BG_MODAL)),
            rows_area,
        );
    } else {
        let cur_sel = picker
            .list_state
            .selected()
            .unwrap_or(0)
            .min(filtered.len() - 1);
        picker.list_state.select(Some(cur_sel));

        let items: Vec<ListItem> = filtered
            .iter()
            .enumerate()
            .map(|(row_i, &orig_idx)| {
                let (id, label) = &home.listings[orig_idx];
                let (grp_name, grp_color) = listing_group(id);
                let is_active = orig_idx == home.listing;
                let is_sel = row_i == cur_sel;
                let marker = if is_active { " ✦ " } else if is_sel { " ▸ " } else { "   " };
                let badge = format!("[{:^9}]", grp_name);
                ListItem::new(Line::from(vec![
                    Span::styled(
                        marker,
                        Style::default().fg(if is_active { theme::GOLD } else { theme::CYAN }),
                    ),
                    Span::styled(
                        format!("{:>2}. ", orig_idx + 1),
                        Style::default().fg(theme::TEXT_DIM),
                    ),
                    Span::styled(badge, Style::default().fg(grp_color)),
                    Span::raw(" "),
                    Span::styled(
                        label.clone(),
                        Style::default()
                            .fg(if is_active {
                                theme::GOLD
                            } else if is_sel {
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_PRIMARY
                            })
                            .add_modifier(if is_active || is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                ]))
            })
            .collect();

        let list = List::new(items)
            .style(Style::default().bg(theme::BG_MODAL))
            .highlight_style(
                Style::default()
                    .bg(theme::BG_SELECTED)
                    .add_modifier(Modifier::BOLD),
            );
        f.render_stateful_widget(list, rows_area, &mut picker.list_state);
        hits.picker_offset = picker.list_state.offset();

        let mut sb_state = ScrollbarState::new(filtered.len()).position(cur_sel);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_symbol("┃")
            .track_symbol(Some("│"))
            .thumb_style(Style::default().fg(theme::LAVENDER))
            .track_style(Style::default().fg(theme::TEXT_DIM));
        f.render_stateful_widget(scrollbar, chunks[1], &mut sb_state);
    }

    let hint = keycap_line(&[
        ("↑↓/Cuộn", "Di chuyển", theme::GOLD),
        ("Enter/Click", "Chọn thể loại", theme::MINT),
        ("Esc", "Đóng", theme::CORAL),
    ]);
    f.render_widget(
        Paragraph::new(hint).style(Style::default().bg(theme::BG_MODAL)),
        chunks[2],
    );
}

fn draw_search(f: &mut ratatui::Frame, area: Rect, input: &str, hits: &mut LayoutHits) {
    let card_w = (area.width.saturating_sub(6)).clamp(38, 72);
    let card_h = 11.min(area.height);
    let card = centered_rect(area, card_w, card_h);

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER))
        .title(Line::from(vec![
            Span::styled(
                " 📖 NOVEL ",
                Style::default()
                    .bg(theme::BG_TAB_ACTIVE)
                    .fg(theme::FG_TAB_ACTIVE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  Tìm kiếm truyện ", Style::default().fg(theme::TEAL)),
        ]));
    f.render_widget(outer, area);

    f.render_widget(Clear, card);
    let card_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::TEAL))
        .style(Style::default().bg(theme::BG_MODAL))
        .padding(Padding::horizontal(1))
        .title(Line::from(Span::styled(
            " 🔍 TÌM KIẾM TRUYỆN ",
            Style::default()
                .fg(theme::GOLD)
                .add_modifier(Modifier::BOLD),
        )));
    let inner = card_block.inner(card);
    f.render_widget(card_block, card);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(Span::styled(
            "Nhập tên truyện, tác giả hoặc dán trực tiếp từ clipboard:",
            Style::default().fg(theme::TEXT_MUTED),
        ))
        .style(Style::default().bg(theme::BG_MODAL)),
        chunks[0],
    );

    let input_box = Paragraph::new(Line::from(vec![
        Span::styled(
            " ❯ ",
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            input.to_string(),
            Style::default()
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("▌", Style::default().fg(theme::GOLD)),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme::CYAN))
            .style(Style::default().bg(theme::BG_HEADER)),
    );
    f.render_widget(input_box, chunks[1]);

    // Nút hành động click được
    let submit_txt = " ↵ Tìm kiếm ";
    let cancel_txt = " ✕ Quay lại ";
    let submit_w = display_width(submit_txt) as u16;
    let cancel_w = display_width(cancel_txt) as u16;

    let btn_row = chunks[3];
    let submit_rect = Rect {
        x: btn_row.x,
        y: btn_row.y,
        width: submit_w.min(btn_row.width),
        height: 1,
    };
    let cancel_rect = Rect {
        x: btn_row.x.saturating_add(submit_w + 2),
        y: btn_row.y,
        width: cancel_w.min(btn_row.width.saturating_sub(submit_w + 2)),
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            submit_txt,
            Style::default()
                .bg(theme::BG_BTN_OK)
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        submit_rect,
    );
    f.render_widget(
        Paragraph::new(Span::styled(
            cancel_txt,
            Style::default()
                .bg(theme::BG_BTN_DANGER)
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        cancel_rect,
    );
    hits.search_submit_btn = Some(submit_rect);
    hits.search_cancel_btn = Some(cancel_rect);

    let footer = keycap_line(&[
        ("Enter", "Tìm kiếm", theme::MINT),
        ("Ctrl+U", "Xóa nhanh", theme::GOLD),
        ("Esc", "Quay lại", theme::CORAL),
    ]);
    f.render_widget(
        Paragraph::new(footer),
        Rect {
            y: area.bottom().saturating_sub(1),
            height: 1,
            ..area
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_results(
    f: &mut ratatui::Frame,
    area: Rect,
    query: &str,
    loading: bool,
    items: &[SiteStory],
    list_state: &mut ListState,
    note: &str,
    frame_idx: usize,
    hits: &mut LayoutHits,
) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
        ])
        .split(area);

    // Top bar
    f.render_widget(
        Paragraph::new("").style(Style::default().bg(theme::BG_HEADER)),
        layout[0],
    );

    let back_txt = " ← Trang chủ ";
    let new_txt = " 🔍 Tìm mới ";
    let back_w = display_width(back_txt) as u16;
    let new_w = display_width(new_txt) as u16;

    let back_rect = Rect {
        x: layout[0].x,
        y: layout[0].y,
        width: back_w.min(layout[0].width),
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            back_txt,
            Style::default()
                .bg(theme::BG_BTN)
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        )),
        back_rect,
    );
    hits.results_back_btn = Some(back_rect);

    let new_rect = Rect {
        x: layout[0].right().saturating_sub(new_w + 1),
        y: layout[0].y,
        width: new_w.min(layout[0].width),
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            new_txt,
            Style::default()
                .bg(theme::BG_BTN_ACCENT)
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        new_rect,
    );
    hits.results_new_search_btn = Some(new_rect);

    let title_x = back_rect.right().saturating_add(1);
    let title_w = new_rect.x.saturating_sub(title_x);
    if title_w > 4 {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" Kết quả: ", Style::default().fg(theme::TEXT_MUTED)),
                Span::styled(
                    format!("\"{query}\""),
                    Style::default()
                        .fg(theme::GOLD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  ({} truyện)", items.len()),
                    Style::default().fg(theme::MINT),
                ),
            ]))
            .style(Style::default().bg(theme::BG_HEADER)),
            Rect {
                x: title_x,
                y: layout[0].y,
                width: title_w,
                height: 1,
            },
        );
    }

    // List box
    let mut res_title = vec![
        Span::styled(" 🔍 ", Style::default().fg(theme::TEAL)),
        Span::styled(
            format!("Kết quả tìm kiếm ({}) ", items.len()),
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if loading && !items.is_empty() {
        res_title.push(Span::styled(
            format!(" {} Đang tải thêm... ", SPINNER[frame_idx % SPINNER.len()]),
            Style::default().fg(theme::GOLD),
        ));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::TEAL))
        .title(Line::from(res_title));
    let inner = block.inner(layout[1]);
    f.render_widget(block, layout[1]);

    if loading && items.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!("\n  {} ", SPINNER[frame_idx % SPINNER.len()]),
                    Style::default()
                        .fg(theme::GOLD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("Đang tìm kiếm \"{query}\" trên tất cả nguồn..."),
                    Style::default().fg(theme::TEXT_PRIMARY),
                ),
            ])),
            inner,
        );
    } else if items.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "  {}",
                        if note.is_empty() {
                            "Không có kết quả nào."
                        } else {
                            note
                        }
                    ),
                    Style::default().fg(theme::CORAL),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "  Nhấn / để tìm từ khóa khác hoặc b để về trang chủ.",
                    Style::default().fg(theme::TEXT_MUTED),
                )),
            ]),
            inner,
        );
    } else {
        let has_header = inner.height >= 4;
        let (hdr_area, rows_area) = if has_header {
            (
                Rect {
                    height: 1,
                    ..inner
                },
                Rect {
                    y: inner.y + 1,
                    height: inner.height.saturating_sub(1),
                    ..inner
                },
            )
        } else {
            (Rect::default(), inner)
        };

        let cols = StoryColumns::for_width(rows_area.width.saturating_sub(1) as usize, true);
        if has_header {
            f.render_widget(
                Paragraph::new(cols.header_line(true)).style(Style::default().bg(theme::BG_HEADER)),
                hdr_area,
            );
        }

        hits.results_rows_area = Rect {
            width: rows_area.width.saturating_sub(1),
            ..rows_area
        };
        hits.list_visible_rows = rows_area.height as usize;

        let sel = list_state.selected().unwrap_or(0).min(items.len() - 1);
        list_state.select(Some(sel));

        let rows: Vec<ListItem> = items
            .iter()
            .enumerate()
            .map(|(i, (sid, st))| ListItem::new(cols.story_line(i, sid, st, i == sel, true)))
            .collect();

        let list = List::new(rows).highlight_style(
            Style::default()
                .bg(theme::BG_SELECTED)
                .add_modifier(Modifier::BOLD),
        );
        f.render_stateful_widget(list, hits.results_rows_area, list_state);
        hits.results_offset = list_state.offset();

        let mut sb_state = ScrollbarState::new(items.len()).position(sel);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_symbol("┃")
            .track_symbol(Some("│"))
            .thumb_style(Style::default().fg(theme::TEAL))
            .track_style(Style::default().fg(theme::TEXT_DIM));
        f.render_stateful_widget(scrollbar, rows_area, &mut sb_state);
    }

    let footer = if !note.is_empty() && !items.is_empty() {
        Line::from(Span::styled(
            format!(" {note}"),
            Style::default().fg(theme::GOLD),
        ))
    } else {
        keycap_line(&[
            ("↑↓/Cuộn", "Chọn", theme::GOLD),
            ("Click×2/Enter/1-9", "Đọc truyện", theme::MINT),
            ("/", "Tìm mới", theme::TEAL),
            ("b", "Trang chủ", theme::CYAN),
            ("q", "Thoát", theme::CORAL),
        ])
    };
    f.render_widget(Paragraph::new(footer), layout[2]);
}

fn draw_history(
    f: &mut ratatui::Frame,
    area: Rect,
    entries: &[HistoryEntry],
    list_state: &mut ListState,
    note: &str,
    hits: &mut LayoutHits,
) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
        ])
        .split(area);

    f.render_widget(
        Paragraph::new("").style(Style::default().bg(theme::BG_HEADER)),
        layout[0],
    );
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " 📚 Lịch sử đã đọc ",
                Style::default()
                    .fg(theme::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {} truyện", entries.len()),
                Style::default().fg(theme::MINT),
            ),
        ]))
        .style(Style::default().bg(theme::BG_HEADER)),
        layout[0],
    );

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER_FOCUS))
        .title(" Chọn truyện để tiếp tục đọc ");
    let inner = block.inner(layout[1]);
    f.render_widget(block, layout[1]);

    if entries.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "  {}",
                        if note.is_empty() {
                            "Chưa có truyện nào trong lịch sử đọc."
                        } else {
                            note
                        }
                    ),
                    Style::default().fg(theme::CORAL),
                )),
            ]),
            inner,
        );
    } else {
        // Thông báo lỗi (vd mở truyện từ lịch sử thất bại) phải hiện cả khi
        // danh sách không trống, dành 1 dòng trên cùng của khung cho note.
        let note_h: u16 = if note.is_empty() { 0 } else { 1 };
        if note_h == 1 {
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" ⚠ {note}"),
                    Style::default().fg(theme::CORAL),
                )),
                Rect {
                    height: 1,
                    ..inner
                },
            );
        }
        let content = Rect {
            y: inner.y + note_h,
            height: inner.height.saturating_sub(note_h),
            ..inner
        };
        let has_header = content.height >= 4;
        let (header_area, rows_area) = if has_header {
            (
                Rect {
                    height: 1,
                    ..content
                },
                Rect {
                    y: content.y + 1,
                    height: content.height.saturating_sub(1),
                    ..content
                },
            )
        } else {
            (Rect::default(), content)
        };

        if has_header {
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" Tên truyện ", Style::default().fg(theme::GOLD)),
                    Span::styled(" Tác giả ", Style::default().fg(theme::TEAL)),
                    Span::styled(
                        " Đang đọc ",
                        Style::default().fg(theme::LAVENDER),
                    ),
                ]))
                .style(Style::default().bg(theme::BG_HEADER)),
                header_area,
            );
        }

        hits.history_rows_area = Rect {
            width: rows_area.width.saturating_sub(1),
            ..rows_area
        };
        let selected = list_state.selected().unwrap_or(0).min(entries.len() - 1);
        list_state.select(Some(selected));

        let rows: Vec<ListItem> = entries
            .iter()
            .map(|entry| {
                let title_width = (rows_area.width as usize / 2).max(16);
                let author_width = (rows_area.width as usize / 4).max(10);
                ListItem::new(Line::from(vec![
                    Span::styled(
                        pad_right(&entry.story.title, title_width),
                        Style::default().fg(theme::TEXT_PRIMARY),
                    ),
                    Span::styled(" ", Style::default()),
                    Span::styled(
                        pad_right(entry.story.author.as_deref().unwrap_or("—"), author_width),
                        Style::default().fg(theme::TEAL),
                    ),
                    Span::styled(
                        format!(" Chương {}", entry.chapter_number),
                        Style::default()
                            .fg(theme::LAVENDER)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(" · {}", entry.chapter_title),
                        Style::default().fg(theme::TEXT_MUTED),
                    ),
                ]))
            })
            .collect();
        let list = List::new(rows).highlight_style(
            Style::default()
                .bg(theme::BG_SELECTED)
                .add_modifier(Modifier::BOLD),
        );
        f.render_stateful_widget(list, hits.history_rows_area, list_state);
        hits.history_offset = list_state.offset();

        let mut scrollbar = ScrollbarState::new(entries.len()).position(selected);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("┃")
                .track_symbol(Some("│"))
                .thumb_style(Style::default().fg(theme::CYAN))
                .track_style(Style::default().fg(theme::TEXT_DIM)),
            rows_area,
            &mut scrollbar,
        );
    }

    let footer = keycap_line(&[
        ("↑↓/Cuộn", "Chọn", theme::GOLD),
        ("Enter/Click×2", "Tiếp tục đọc", theme::MINT),
        ("Esc/b", "Quay lại", theme::ORANGE),
        ("q", "Thoát", theme::CORAL),
    ]);
    f.render_widget(Paragraph::new(footer), layout[2]);
}

fn draw_loading_story(
    f: &mut ratatui::Frame,
    area: Rect,
    site_name: &str,
    story: &Story,
    frame_idx: usize,
    hits: &mut LayoutHits,
) {
    let card_w = (area.width.saturating_sub(8)).clamp(36, 66);
    let card_h = 9.min(area.height);
    let card = centered_rect(area, card_w, card_h);

    f.render_widget(Clear, card);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::CYAN))
        .style(Style::default().bg(theme::BG_MODAL))
        .padding(Padding::horizontal(1))
        .title(Line::from(Span::styled(
            format!(" 📖 {site_name} "),
            Style::default()
                .fg(theme::GOLD)
                .add_modifier(Modifier::BOLD),
        )));
    let inner = block.inner(card);
    f.render_widget(block, card);

    let author = story.author.as_deref().unwrap_or("Đang cập nhật");
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(
                format!(" {} ", SPINNER[frame_idx % SPINNER.len()]),
                Style::default()
                    .fg(theme::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Đang tải danh sách chương...",
                Style::default().fg(theme::TEXT_PRIMARY),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            format!(" {}", story.title),
            Style::default()
                .fg(theme::GOLD)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(" ✍ {author}"),
            Style::default().fg(theme::TEAL),
        )),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(theme::BG_MODAL))
            .wrap(Wrap { trim: false }),
        inner,
    );

    let cancel_txt = " ✕ Hủy (Esc) ";
    let cw = display_width(cancel_txt) as u16;
    let cancel_rect = Rect {
        x: card.right().saturating_sub(cw + 2),
        y: card.bottom().saturating_sub(1),
        width: cw,
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            cancel_txt,
            Style::default()
                .bg(theme::BG_BTN_DANGER)
                .fg(theme::TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        cancel_rect,
    );
    hits.loading_cancel_btn = Some(cancel_rect);
}

fn draw_reader(
    f: &mut ratatui::Frame,
    area: Rect,
    reader: &mut ReaderState,
    frame_idx: usize,
    hits: &mut LayoutHits,
    comic_graphics: ComicGraphics,
) {
    let vchunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Top toolbar
            Constraint::Min(5),    // Split TOC + Body
            Constraint::Length(1), // Footer keycaps
        ])
        .split(area);

    let top_bar = vchunks[0];
    let main_area = vchunks[1];
    let footer_area = vchunks[2];

    // ---- Main Split Layout ----
    let show_toc = reader.show_toc && main_area.width >= 56;
    let (toc_area, body_area) = if show_toc {
        let toc_w = (main_area.width * 28 / 100).clamp(24, 38);
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(toc_w), Constraint::Min(24)])
            .split(main_area);
        (Some(cols[0]), cols[1])
    } else {
        (None, main_area)
    };

    // ---- Left Panel: Mục lục ----
    if let Some(toc_rect) = toc_area {
        hits.reader_toc_area = toc_rect;
        let mut toc_title = vec![
            Span::styled(
                " 📑 Mục lục ",
                Style::default()
                    .fg(theme::LAVENDER)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if reader.chapters_loading {
                    format!("({}…) ", reader.chapters.len())
                } else {
                    format!("({}) ", reader.chapters.len())
                },
                Style::default().fg(theme::TEXT_MUTED),
            ),
        ];
        if reader.chapters_loading {
            toc_title.push(Span::styled(
                format!(
                    "{} {}/{} ",
                    SPINNER[frame_idx % SPINNER.len()],
                    reader.chapters_loaded_pages,
                    reader.chapters_total_pages
                ),
                Style::default().fg(theme::GOLD),
            ));
        }
        let toc_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme::BORDER))
            .title(Line::from(toc_title));
        let toc_inner = toc_block.inner(toc_rect);
        f.render_widget(toc_block, toc_rect);

        let rows_rect = Rect {
            width: toc_inner.width.saturating_sub(1),
            ..toc_inner
        };
        hits.reader_toc_rows_area = rows_rect;

        let max_w = rows_rect.width as usize;
        let items: Vec<ListItem> = reader
            .chapters
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let is_cur = i == reader.sel;
                let prefix = if is_cur { "▶ " } else { "  " };
                let label = truncate_ellipsis(&c.title, max_w.saturating_sub(2));
                ListItem::new(Line::from(vec![
                    Span::styled(
                        prefix,
                        Style::default().fg(if is_cur { theme::GOLD } else { theme::TEXT_DIM }),
                    ),
                    Span::styled(
                        label,
                        if is_cur {
                            Style::default()
                                .fg(theme::GOLD)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(theme::TEXT_PRIMARY)
                        },
                    ),
                ]))
            })
            .collect();

        let list = List::new(items).highlight_style(
            Style::default()
                .bg(theme::BG_SELECTED)
                .add_modifier(Modifier::BOLD),
        );
        f.render_stateful_widget(list, rows_rect, &mut reader.toc_state);
        hits.reader_toc_offset = reader.toc_state.offset();

        if !reader.chapters.is_empty() {
            let mut sb_state = ScrollbarState::new(reader.chapters.len()).position(reader.toc_cursor);
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("┃")
                .track_symbol(Some("│"))
                .thumb_style(Style::default().fg(theme::LAVENDER))
                .track_style(Style::default().fg(theme::TEXT_DIM));
            f.render_stateful_widget(scrollbar, toc_inner, &mut sb_state);
        }
    }

    // ---- Right Panel: Nội dung chương ----
    hits.reader_body_area = body_area;
    let ch_title = reader
        .chapters
        .get(reader.sel)
        .map(|c| c.title.as_str())
        .unwrap_or("Không có chương");

    let body_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER_FOCUS))
        .title(Line::from(vec![
            Span::styled(
                if reader.is_comic() {
                    " 🖼️ Tranh "
                } else {
                    " 📖 Nội dung "
                },
                Style::default()
                    .fg(theme::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if reader.chapters_loading {
                    format!("Chương {}/{}… ", reader.sel + 1, reader.chapters.len())
                } else {
                    format!("Chương {}/{} ", reader.sel + 1, reader.chapters.len())
                },
                Style::default().fg(theme::TEXT_MUTED),
            ),
        ]));
    let body_inner = body_block.inner(body_area);
    f.render_widget(body_block, body_area);

    let text_area = Rect {
        x: body_inner.x.saturating_add(1),
        y: body_inner.y,
        width: body_inner.width.saturating_sub(3), // 1 trái + 1 phải + 1 scrollbar
        height: body_inner.height,
    };
    hits.reader_body_height = text_area.height as usize;

    let mut progress_pct: u16 = 0;

    if reader.chapters.is_empty() {
        hits.reader_max_scroll = 0;
        f.render_widget(
            Paragraph::new("Truyện này không có chương nào.")
                .style(Style::default().fg(theme::CORAL)),
            text_area,
        );
    } else if reader.is_comic() {
        progress_pct = draw_reader_comic(
            f,
            text_area,
            body_inner,
            reader,
            frame_idx,
            hits,
            comic_graphics,
        );
    } else if reader.content_loading && reader.content.is_none() {
        hits.reader_max_scroll = 0;
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        format!(" {} ", SPINNER[frame_idx % SPINNER.len()]),
                        Style::default()
                            .fg(theme::GOLD)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("Đang tải {ch_title}..."),
                        Style::default().fg(theme::TEXT_PRIMARY),
                    ),
                ]),
            ]),
            text_area,
        );
    } else {
        // Khi ẩn mục lục, giới hạn độ rộng chữ tối đa ~96 cột và căn giữa cho dễ đọc mắt
        let wrap_width = if !show_toc && text_area.width > 100 {
            96usize
        } else {
            (text_area.width as usize).max(20)
        };
        let render_x_pad = if !show_toc && (text_area.width as usize) > wrap_width {
            ((text_area.width as usize) - wrap_width) / 2
        } else {
            0
        };
        let render_area = Rect {
            x: text_area.x.saturating_add(render_x_pad as u16),
            width: (wrap_width as u16).min(text_area.width),
            ..text_area
        };

        let need_rebuild = reader
            .wrapped_cache
            .as_ref()
            .is_none_or(|(w, _)| *w != wrap_width);
        if need_rebuild {
            let raw = reader.content.as_deref().unwrap_or("—");
            let has_next = reader.sel + 1 < reader.chapters.len();
            let lines = build_reader_lines(ch_title, raw, wrap_width, has_next);
            reader.wrapped_cache = Some((wrap_width, lines));
        }

        let total_lines = reader
            .wrapped_cache
            .as_ref()
            .map(|(_, l)| l.len())
            .unwrap_or(0);
        let max_scroll = total_lines.saturating_sub(render_area.height as usize) as u16;
        hits.reader_max_scroll = max_scroll;
        reader.scroll = reader.scroll.min(max_scroll);

        progress_pct = if max_scroll == 0 {
            100
        } else {
            ((reader.scroll as u32 * 100) / max_scroll as u32).min(100) as u16
        };

        if let Some((_, lines)) = &reader.wrapped_cache {
            f.render_widget(
                Paragraph::new(lines.clone()).scroll((reader.scroll, 0)),
                render_area,
            );
        }

        let mut sb_state =
            ScrollbarState::new(max_scroll.max(1) as usize).position(reader.scroll as usize);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_symbol("┃")
            .track_symbol(Some("│"))
            .thumb_style(Style::default().fg(theme::CYAN))
            .track_style(Style::default().fg(theme::TEXT_DIM));
        f.render_stateful_widget(scrollbar, body_inner, &mut sb_state);
    }

    // ---- Top Toolbar (vẽ sau khi có progress_pct) ----
    draw_reader_top_bar(f, top_bar, reader, progress_pct, hits);

    // ---- Footer Keycaps ----
    let mut footer_items: Vec<(&str, &str, Color)> = vec![
        ("j/k/Cuộn", "Cuộn dọc", theme::CYAN),
        ("PgUp/PgDn/Space", "Lật trang", theme::TEAL),
        ("↑↓/[]", "Đổi chương", theme::GOLD),
        ("m", "Mục lục", theme::LAVENDER),
        ("r", "Tải lại", theme::MINT),
        ("Esc/b", "Quay lại", theme::ORANGE),
        ("q", "Thoát", theme::CORAL),
    ];
    if reader.is_comic() {
        // Chèn ngay sau mục đầu để không bị cắt khi terminal hẹp.
        footer_items.insert(1, ("+/-", "Zoom", theme::CORAL));
        footer_items.insert(2, ("h/l", "Lướt ngang", theme::ORANGE));
    }
    let footer = keycap_line(&footer_items);
    f.render_widget(Paragraph::new(footer), footer_area);
}

/// Vẽ nội dung truyện tranh: các trang ảnh xếp dọc (dạng webtoon), mỗi trang
/// render bằng ký tự half-block `▀` (màu trên = nửa trên điểm ảnh, nền = nửa dưới).
/// Chỉ dòng trong vùng nhìn thấy mới được dựng thành Line để vẽ nhanh.
fn draw_reader_comic(
    f: &mut ratatui::Frame,
    text_area: Rect,
    body_inner: Rect,
    reader: &mut ReaderState,
    frame_idx: usize,
    hits: &mut LayoutHits,
    comic_graphics: ComicGraphics,
) -> u16 {
    let height = text_area.height as usize;
    let ch_title = reader
        .chapters
        .get(reader.sel)
        .map(|c| c.title.clone())
        .unwrap_or_default();

    if let Some(err) = &reader.comic.error {
        hits.reader_max_scroll = 0;
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  Lỗi tải ảnh chương: {err}"),
                    Style::default().fg(theme::CORAL),
                )),
                Line::from(Span::styled(
                    "  Nhấn r để tải lại chương.",
                    Style::default().fg(theme::TEXT_MUTED),
                )),
            ]),
            text_area,
        );
        return 0;
    }

    if reader.comic.loading_urls || reader.comic.pages.is_empty() {
        hits.reader_max_scroll = 0;
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        format!(" {} ", SPINNER[frame_idx % SPINNER.len()]),
                        Style::default()
                            .fg(theme::GOLD)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("Đang tải ảnh {ch_title}..."),
                        Style::default().fg(theme::TEXT_PRIMARY),
                    ),
                ]),
            ]),
            text_area,
        );
        return 0;
    }

    let cols = (text_area.width as usize).min(200).max(1);
    let zoom = reader.comic.zoom_eff();
    // Độ lệch ngang không vượt quá phần ảnh bị tràn khỏi màn hình khi zoom.
    let max_x_off = (cols * zoom as usize).saturating_sub(cols);
    if reader.comic.x_off > max_x_off {
        reader.comic.x_off = max_x_off;
    }
    let x_off = reader.comic.x_off;
    let native_images = comic_graphics.enabled;
    let page_rows = |st: &ComicPageState| -> usize {
        match st {
            ComicPageState::Ready(img) if native_images && img.png.is_some() => {
                comic_graphics.page_rows(img.w, img.h, cols, zoom) + 1
            }
            ComicPageState::Ready(img) => comic_display_rows(img, cols, zoom) + 1,
            ComicPageState::Pending => 3,
            ComicPageState::Failed(_) => 2,
        }
    };
    let total_lines: usize = reader.comic.pages.iter().map(|p| page_rows(p)).sum();
    let max_scroll = total_lines
        .saturating_sub(height)
        .min(u16::MAX as usize) as u16;
    hits.reader_max_scroll = max_scroll;
    if reader.scroll > max_scroll {
        reader.scroll = max_scroll;
    }
    let progress_pct = if max_scroll == 0 {
        100
    } else {
        ((reader.scroll as u32 * 100) / max_scroll as u32).min(100) as u16
    };

    let start = reader.scroll as usize;
    let end = (start + height).min(total_lines);
    let total_pages = reader.comic.pages.len();
    let render_area = Rect {
        x: text_area.x + text_area.width.saturating_sub(cols as u16) / 2,
        width: (cols as u16).min(text_area.width),
        ..text_area
    };
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(end.saturating_sub(start));
    let mut placements: Vec<ImagePlacement> = Vec::new();
    let mut offset = 0usize;
    for (pi, st) in reader.comic.pages.iter().enumerate() {
        let rows = page_rows(st);
        let page_start = offset;
        offset += rows;
        if offset <= start || page_start >= end {
            continue;
        }
        let visible_start = page_start.max(start);
        let visible_end = offset.min(end);
        for vi in visible_start..visible_end {
            let r = vi - page_start;
            if r == 0 {
                let label = format!("─ Trang {}/{} ─", pi + 1, total_pages);
                let pad = cols.saturating_sub(display_width(&label)) / 2;
                lines.push(Line::from(vec![
                    Span::raw(" ".repeat(pad)),
                    Span::styled(label, Style::default().fg(theme::TEXT_MUTED)),
                ]));
                continue;
            }
            match st {
                ComicPageState::Ready(img) if native_images && img.png.is_some() => {
                    // Kitty sẽ vẽ ảnh bên dưới các ô text. Vùng text vẫn cần
                    // giữ đúng số dòng để nhãn trang và scrollbar không lệch.
                    lines.push(Line::raw(""));
                }
                ComicPageState::Ready(img) => {
                    lines.push(comic_image_row(img, r - 1, cols, zoom, x_off));
                }
                ComicPageState::Pending => {
                    if r == 1 {
                        lines.push(Line::from(vec![
                            Span::styled(
                                format!(
                                    " {} ",
                                    SPINNER[frame_idx % SPINNER.len()]
                                ),
                                Style::default().fg(theme::GOLD),
                            ),
                            Span::styled(
                                format!("Đang tải trang {}...", pi + 1),
                                Style::default().fg(theme::TEXT_MUTED),
                            ),
                        ]));
                    } else {
                        lines.push(Line::raw(""));
                    }
                }
                ComicPageState::Failed(e) => {
                    lines.push(Line::from(Span::styled(
                        truncate_ellipsis(&format!("  ✗ Lỗi tải trang {}: {e}", pi + 1), cols),
                        Style::default().fg(theme::CORAL),
                    )));
                }
            }
        }

        if let ComicPageState::Ready(img) = st {
            let Some(png) = img.png.as_ref() else {
                continue;
            };
            if !native_images || rows <= 1 {
                continue;
            }
            let logical_rows = rows - 1;
            let image_doc_start = page_start + 1;
            let image_visible_start = visible_start.max(image_doc_start);
            let image_visible_end = visible_end.min(page_start + rows);
            if image_visible_start >= image_visible_end {
                continue;
            }
            let visible_offset = image_visible_start - image_doc_start;
            let visible_rows = image_visible_end - image_visible_start;
            let viewport_row = image_visible_start - start;
            let Some(placement) = native_comic_placement(
                img,
                png,
                cols,
                zoom,
                x_off,
                max_x_off,
                logical_rows,
                visible_offset,
                visible_rows,
                render_area.x,
                text_area.y + viewport_row as u16,
            ) else {
                continue;
            };
            placements.push(placement);
        }
    }

    f.render_widget(Paragraph::new(lines), render_area);
    hits.comic_placements = placements;

    let mut sb_state =
        ScrollbarState::new(max_scroll.max(1) as usize).position(reader.scroll as usize);
    let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .thumb_symbol("┃")
        .track_symbol(Some("│"))
        .thumb_style(Style::default().fg(theme::CYAN))
        .track_style(Style::default().fg(theme::TEXT_DIM));
    f.render_stateful_widget(scrollbar, body_inner, &mut sb_state);

    progress_pct
}

/// Tạo placement Kitty cho phần ảnh đang nằm trong viewport.
///
/// Kitty protocol dùng hai loại tọa độ khác nhau:
/// - vị trí hiển thị: ô terminal (`area`);
/// - vùng ảnh nguồn: pixel (`source`).
///
/// Hàm này chỉ đưa phần ảnh đang nhìn thấy vào placement. Nhờ vậy ảnh không
/// tràn sang mục lục, toolbar hoặc footer khi người dùng cuộn.
#[allow(clippy::too_many_arguments)]
fn native_comic_placement(
    img: &ComicImage,
    png: &Arc<[u8]>,
    columns: usize,
    zoom: u32,
    x_off: usize,
    max_x_off: usize,
    logical_rows: usize,
    visible_offset: usize,
    visible_rows: usize,
    area_x: u16,
    area_y: u16,
) -> Option<ImagePlacement> {
    if columns == 0 || visible_rows == 0 || logical_rows == 0 {
        return None;
    }
    let zoom = zoom.max(1) as u64;
    let image_width = img.w.max(1);
    let image_height = img.h.max(1);

    // Zoom giữ nguyên chiều cao ảnh nhưng crop ngang, nên ảnh hiển thị cao
    // hơn và người dùng có thể lướt ngang qua phần còn lại.
    let source_width = ((u64::from(image_width) + zoom - 1) / zoom) as u32;
    let source_width = source_width.clamp(1, image_width);
    let source_x_max = image_width.saturating_sub(source_width);
    let source_x = if max_x_off == 0 || source_x_max == 0 {
        0
    } else {
        ((x_off.min(max_x_off) as u64 * u64::from(source_x_max)) / max_x_off as u64) as u32
    };

    // Crop theo đúng phần chiều cao đang hiện trong viewport.
    let visible_offset = visible_offset.min(logical_rows.saturating_sub(1));
    let visible_end = (visible_offset + visible_rows).min(logical_rows);
    let source_y = ((visible_offset as u64 * u64::from(image_height))
        / logical_rows as u64) as u32;
    let source_y_end = (((visible_end as u64 * u64::from(image_height))
        + logical_rows as u64
        - 1)
        / logical_rows as u64) as u32;
    let source_height = source_y_end.saturating_sub(source_y).max(1);

    Some(ImagePlacement {
        png: Arc::clone(png),
        area: Rect {
            x: area_x,
            y: area_y,
            width: columns.min(u16::MAX as usize) as u16,
            height: visible_rows.min(u16::MAX as usize) as u16,
        },
        source: (source_x, source_y, source_width, source_height),
    })
}

/// Chiều cao hiển thị (điểm ảnh ảo) của một trang ảnh ở mức zoom cho trước.
/// Mỗi ô terminal chứa lưới 2×2 điểm ảnh ảo (khối góc phần tư) nên bề rộng
/// ảo = `cols * 2 * zoom` điểm ảnh, chiều cao tỉ lệ theo ảnh gốc.
fn comic_display_height_px(img: &ComicImage, cols: usize, zoom: u32) -> usize {
    let virtual_w = cols * 2 * zoom.max(1) as usize;
    ((img.h as usize * virtual_w) / (img.w.max(1) as usize)).max(1)
}

/// Số dòng terminal một trang ảnh chiếm ở mức zoom cho trước
/// (mỗi dòng chứa 2 điểm ảnh dọc).
fn comic_display_rows(img: &ComicImage, cols: usize, zoom: u32) -> usize {
    comic_display_height_px(img, cols, zoom).div_ceil(2)
}

/// Màu trung bình của vùng chữ nhật điểm ảnh `[x0,x1) × [y0,y1)` trong ảnh.
fn comic_avg_color(img: &ComicImage, x0: usize, x1: usize, y0: usize, y1: usize) -> Color {
    let w = img.w.max(1) as usize;
    let h = img.h.max(1) as usize;
    let x0 = x0.min(w - 1);
    let x1 = x1.clamp(x0 + 1, w);
    let y0 = y0.min(h - 1);
    let y1 = y1.clamp(y0 + 1, h);
    let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
    for y in y0..y1 {
        let row_base = y * w * 3;
        for x in x0..x1 {
            let i = row_base + x * 3;
            if i + 2 < img.rgb.len() {
                r += img.rgb[i] as u32;
                g += img.rgb[i + 1] as u32;
                b += img.rgb[i + 2] as u32;
                n += 1;
            }
        }
    }
    if n == 0 {
        return Color::Rgb(0, 0, 0);
    }
    Color::Rgb((r / n) as u8, (g / n) as u8, (b / n) as u8)
}

/// Dựng một ô khối góc phần tư (2×2 điểm ảnh ảo trong một ô terminal) từ ảnh:
/// 4 điểm ảnh được gom thành 2 cụm màu (nền + nét) giống cách chafa hoạt động,
/// cho độ phân giải ngang/dọc gấp đôi half-block — chữ trong bong bóng rõ hơn hẳn.
fn comic_quad_cell(
    img: &ComicImage,
    vx: usize,
    vy: usize,
    virtual_w: usize,
    dh: usize,
) -> Span<'static> {
    let w = img.w.max(1) as usize;
    let h = img.h.max(1) as usize;
    let sample = |px: usize, py: usize| -> (i32, i32, i32) {
        let sx0 = px * w / virtual_w;
        let sx1 = ((px + 1) * w / virtual_w).max(sx0 + 1);
        let sy0 = py * h / dh;
        let sy1 = ((py + 1) * h / dh).max(sy0 + 1);
        match comic_avg_color(img, sx0, sx1, sy0, sy1) {
            Color::Rgb(r, g, b) => (r as i32, g as i32, b as i32),
            _ => (0, 0, 0),
        }
    };
    // Thứ tự: trên-trái, trên-phải, dưới-trái, dưới-phải.
    let cells = [
        sample(vx, vy),
        sample(vx + 1, vy),
        sample(vx, vy + 1),
        sample(vx + 1, vy + 1),
    ];
    let dist2 = |a: (i32, i32, i32), b: (i32, i32, i32)| -> i32 {
        (a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1) + (a.2 - b.2) * (a.2 - b.2)
    };
    // Cụm 2 = màu khác xa nhất so với góc trên-trái.
    let mut other = cells[0];
    let mut farthest = -1i32;
    for c in cells {
        let d = dist2(cells[0], c);
        if d > farthest {
            farthest = d;
            other = c;
        }
    }
    let to_color = |c: (i32, i32, i32)| Color::Rgb(c.0 as u8, c.1 as u8, c.2 as u8);
    if farthest <= 384 {
        // 4 điểm ảnh gần như một màu → ô đặc với màu trung bình.
        let avg = (
            cells.iter().map(|c| c.0).sum::<i32>() / 4,
            cells.iter().map(|c| c.1).sum::<i32>() / 4,
            cells.iter().map(|c| c.2).sum::<i32>() / 4,
        );
        return Span::styled("█", Style::default().fg(to_color(avg)));
    }
    // Gán mỗi điểm ảnh vào cụm gần nhất; cụm của góc trên-trái làm "nét" (fg).
    let bits = [0b1000u8, 0b0100, 0b0010, 0b0001]; // TL TR BL BR
    let mut mask = 0u8;
    let (mut fg_sum, mut fg_n) = ((0i32, 0i32, 0i32), 0i32);
    let (mut bg_sum, mut bg_n) = ((0i32, 0i32, 0i32), 0i32);
    for (i, c) in cells.iter().enumerate() {
        if dist2(*c, cells[0]) <= dist2(*c, other) {
            mask |= bits[i];
            fg_sum.0 += c.0;
            fg_sum.1 += c.1;
            fg_sum.2 += c.2;
            fg_n += 1;
        } else {
            bg_sum.0 += c.0;
            bg_sum.1 += c.1;
            bg_sum.2 += c.2;
            bg_n += 1;
        }
    }
    let avg_of = |s: (i32, i32, i32), n: i32| -> Color {
        if n <= 0 {
            Color::Rgb(0, 0, 0)
        } else {
            to_color((s.0 / n, s.1 / n, s.2 / n))
        }
    };
    let ch = match mask {
        0b1111 => "█",
        0b1110 => "▛",
        0b1101 => "▜",
        0b1011 => "▙",
        0b0111 => "▟",
        0b1100 => "▀",
        0b0011 => "▄",
        0b1010 => "▌",
        0b0101 => "▐",
        0b1001 => "▚",
        0b0110 => "▞",
        0b1000 => "▘",
        0b0100 => "▝",
        0b0010 => "▖",
        0b0001 => "▗",
        _ => " ",
    };
    Span::styled(
        ch,
        Style::default()
            .fg(avg_of(fg_sum, fg_n))
            .bg(avg_of(bg_sum, bg_n)),
    )
}

/// Dựng một dòng terminal từ ảnh: mỗi ô là một khối góc phần tư 2×2 điểm ảnh
/// ảo (`x_off`/`zoom` tính theo ô như trước). Mỗi điểm ảnh ảo tương ứng một
/// vùng trong ảnh gốc, được lấy mẫu trung bình theo vùng.
fn comic_image_row(
    img: &ComicImage,
    row: usize,
    cols: usize,
    zoom: u32,
    x_off: usize,
) -> Line<'static> {
    let virtual_w = cols * 2 * zoom.max(1) as usize;
    let dh = comic_display_height_px(img, cols, zoom);
    let mut spans = Vec::with_capacity(cols);
    for x in 0..cols {
        let vx = (x_off + x) * 2;
        spans.push(comic_quad_cell(img, vx, row * 2, virtual_w, dh));
    }
    Line::from(spans)
}

fn draw_reader_top_bar(
    f: &mut ratatui::Frame,
    area: Rect,
    reader: &ReaderState,
    progress_pct: u16,
    hits: &mut LayoutHits,
) {
    f.render_widget(
        Paragraph::new("").style(Style::default().bg(theme::BG_HEADER)),
        area,
    );

    let mut x = area.x;

    // Nút quay lại
    let back_txt = if reader.back.is_some() {
        " ← Quay lại "
    } else {
        " ✕ Thoát "
    };
    let back_w = display_width(back_txt) as u16;
    let back_rect = Rect {
        x,
        y: area.y,
        width: back_w.min(area.width),
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            back_txt,
            Style::default()
                .bg(theme::BG_BTN)
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        )),
        back_rect,
    );
    hits.reader_back_btn = Some(back_rect);
    x = x.saturating_add(back_w + 1);

    // Nút toggle mục lục
    let toc_txt = if reader.show_toc {
        " ☰ Ẩn mục lục "
    } else {
        " ☰ Mục lục "
    };
    let toc_w = display_width(toc_txt) as u16;
    if x + toc_w < area.right() {
        let toc_rect = Rect {
            x,
            y: area.y,
            width: toc_w,
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                toc_txt,
                Style::default()
                    .bg(theme::BG_BTN_ACCENT)
                    .fg(theme::TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            )),
            toc_rect,
        );
        hits.reader_toc_btn = Some(toc_rect);
        x = x.saturating_add(toc_w + 1);
    }

    // Các nút bên phải: [◀ Trước] [Sau ▶] [↻] + tiến độ %
    let pct_txt = format!(" {progress_pct:>3}% ");
    let reload_txt = " ↻ ";
    let next_txt = " Sau ▶ ";
    let prev_txt = " ◀ Trước ";

    let pct_w = display_width(&pct_txt) as u16;
    let reload_w = display_width(reload_txt) as u16;
    let next_w = display_width(next_txt) as u16;
    let prev_w = display_width(prev_txt) as u16;

    let mut rx = area.right();

    if rx >= x + pct_w {
        rx -= pct_w;
        f.render_widget(
            Paragraph::new(Span::styled(
                pct_txt,
                Style::default()
                    .bg(theme::BG_BTN_OK)
                    .fg(theme::TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            )),
            Rect {
                x: rx,
                y: area.y,
                width: pct_w,
                height: 1,
            },
        );
    }

    if rx >= x + reload_w + 1 {
        rx -= reload_w + 1;
        let rect = Rect {
            x: rx,
            y: area.y,
            width: reload_w,
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                reload_txt,
                Style::default()
                    .bg(theme::BG_BTN)
                    .fg(theme::MINT)
                    .add_modifier(Modifier::BOLD),
            )),
            rect,
        );
        hits.reader_reload_btn = Some(rect);
    }

    let can_next = reader.sel + 1 < reader.chapters.len();
    if rx >= x + next_w + 1 {
        rx -= next_w + 1;
        let rect = Rect {
            x: rx,
            y: area.y,
            width: next_w,
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                next_txt,
                if can_next {
                    Style::default()
                        .bg(theme::BG_BTN)
                        .fg(theme::GOLD)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().bg(theme::BG_HEADER).fg(theme::TEXT_DIM)
                },
            )),
            rect,
        );
        if can_next {
            hits.reader_next_btn = Some(rect);
        }
    }

    let can_prev = reader.sel > 0;
    if rx >= x + prev_w + 1 {
        rx -= prev_w + 1;
        let rect = Rect {
            x: rx,
            y: area.y,
            width: prev_w,
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                prev_txt,
                if can_prev {
                    Style::default()
                        .bg(theme::BG_BTN)
                        .fg(theme::GOLD)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().bg(theme::BG_HEADER).fg(theme::TEXT_DIM)
                },
            )),
            rect,
        );
        if can_prev {
            hits.reader_prev_btn = Some(rect);
        }
    }

    // Ở giữa: Tên truyện + số chương
    let mid_w = rx.saturating_sub(x + 1);
    if mid_w > 6 {
        let chap_badge = if reader.chapters_loading {
            format!("  {}/{}… ", reader.sel + 1, reader.chapters.len())
        } else {
            format!("  {}/{} ", reader.sel + 1, reader.chapters.len())
        };
        let title_max = (mid_w as usize).saturating_sub(display_width(&chap_badge) + 1);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    truncate_ellipsis(&reader.story.title, title_max),
                    Style::default()
                        .fg(theme::GOLD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(chap_badge, Style::default().fg(theme::LAVENDER)),
            ]))
            .style(Style::default().bg(theme::BG_HEADER)),
            Rect {
                x,
                y: area.y,
                width: mid_w,
                height: 1,
            },
        );
    }
}

// ===================== Story Table Formatting =====================

struct StoryColumns {
    idx_w: usize,
    site_w: usize,
    title_w: usize,
    author_w: usize,
    chap_w: usize,
}

impl StoryColumns {
    fn for_width(total_width: usize, show_site: bool) -> Self {
        let idx_w = 6; // "▎  01 " / "▎ 100 "
        let site_w = if show_site && total_width >= 74 {
            11
        } else {
            0
        };
        let chap_w = if total_width >= 82 {
            18
        } else if total_width >= 58 {
            14
        } else {
            0
        };
        let author_w = if total_width >= 104 {
            22
        } else if total_width >= 72 {
            16
        } else {
            0
        };
        let gaps = 1
            + usize::from(site_w > 0)
            + usize::from(author_w > 0) * 2
            + usize::from(chap_w > 0) * 2;
        let used = idx_w + site_w + author_w + chap_w + gaps;
        let title_w = total_width.saturating_sub(used).max(16);
        Self {
            idx_w,
            site_w,
            title_w,
            author_w,
            chap_w,
        }
    }

    fn header_line(&self, show_site: bool) -> Line<'static> {
        let mut spans = vec![Span::styled(
            pad_right("  #", self.idx_w),
            Style::default()
                .fg(theme::TEXT_MUTED)
                .add_modifier(Modifier::BOLD),
        )];
        if show_site && self.site_w > 0 {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                pad_right("Nguồn", self.site_w),
                Style::default()
                    .fg(theme::LAVENDER)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            pad_right("Tên truyện", self.title_w),
            Style::default()
                .fg(theme::GOLD)
                .add_modifier(Modifier::BOLD),
        ));
        if self.author_w > 0 {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                pad_right("Tác giả", self.author_w),
                Style::default()
                    .fg(theme::TEAL)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if self.chap_w > 0 {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                pad_left("Chương mới", self.chap_w),
                Style::default()
                    .fg(theme::MINT)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        Line::from(spans)
    }

    fn story_line(
        &self,
        index: usize,
        site_id: &str,
        st: &Story,
        is_selected: bool,
        show_site: bool,
    ) -> Line<'static> {
        let num = format!("{:>2}", index + 1);
        let marker = if is_selected { "▎" } else { " " };

        let mut spans = vec![
            Span::styled(
                marker,
                Style::default()
                    .fg(theme::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                pad_right(&format!(" {num}"), self.idx_w.saturating_sub(1)),
                Style::default().fg(if is_selected {
                    theme::GOLD
                } else {
                    theme::TEXT_DIM
                }),
            ),
        ];

        if show_site && self.site_w > 0 {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                pad_right(site_id, self.site_w),
                Style::default().fg(theme::LAVENDER),
            ));
        }

        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            pad_right(&st.title, self.title_w),
            if is_selected {
                Style::default()
                    .fg(theme::GOLD)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::TEXT_PRIMARY)
            },
        ));

        if self.author_w > 0 {
            let author = st.author.as_deref().unwrap_or("—");
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                pad_right(author, self.author_w),
                Style::default().fg(if is_selected {
                    theme::CYAN
                } else {
                    theme::TEAL
                }),
            ));
        }

        if self.chap_w > 0 {
            let latest = st.latest_chapter.as_deref().unwrap_or("—");
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                pad_left(latest, self.chap_w),
                Style::default().fg(if is_selected {
                    theme::MINT
                } else {
                    theme::LAVENDER
                }),
            ));
        }

        Line::from(spans)
    }
}

// ===================== Tab Window Computation =====================

#[derive(Debug, PartialEq, Eq)]
struct TabWindow {
    start: usize,
    end: usize,
}

fn tab_display_width(label: &str, is_active: bool) -> usize {
    display_width(label) + if is_active { 4 } else { 2 }
}

fn left_indicator_width(start: usize) -> usize {
    if start == 0 {
        0
    } else {
        display_width(&format!(" ◀ +{start} ")) + 1
    }
}

fn right_indicator_width(hidden_right: usize) -> usize {
    if hidden_right == 0 {
        0
    } else {
        display_width(&format!(" +{hidden_right} ▶ ")) + 1
    }
}

/// Tính khoảng tab `[start, end)` vừa khít bề rộng `available_width` (có tính chỗ cho mũi tên `◀` / `▶`).
fn compute_visible_tabs(
    listings: &[(String, String)],
    active: usize,
    start: usize,
    available_width: usize,
) -> TabWindow {
    let n = listings.len();
    if n == 0 {
        return TabWindow { start: 0, end: 0 };
    }
    let start = start.min(n - 1);
    let left_w = left_indicator_width(start);
    let mut tabs_w = 0usize;
    let mut best_end = start + 1; // luôn hiện tối thiểu 1 tab

    for i in start..n {
        let w = tab_display_width(&listings[i].1, i == active);
        let gap = if i > start { 1 } else { 0 };
        let next_tabs_w = tabs_w + gap + w;
        let right_w = right_indicator_width(n - (i + 1));
        if left_w + next_tabs_w + right_w <= available_width {
            tabs_w = next_tabs_w;
            best_end = i + 1;
        } else {
            break;
        }
    }

    TabWindow {
        start,
        end: best_end,
    }
}

/// Đảm bảo tab đang chọn `active` LUÔN nằm trong vùng hiển thị (không bao giờ bị tràn ẩn).
fn ensure_tab_visible(
    listings: &[(String, String)],
    active: usize,
    current_scroll: usize,
    available_width: usize,
) -> usize {
    let n = listings.len();
    if n == 0 {
        return 0;
    }
    let active = active.min(n - 1);
    let mut scroll = current_scroll.min(n - 1);

    if active < scroll {
        scroll = active;
    }

    // Nếu tab active nằm vượt quá bên phải → đẩy scroll sang phải cho tới khi active lọt vào khung
    while scroll < active {
        let win = compute_visible_tabs(listings, active, scroll, available_width);
        if active < win.end {
            break;
        }
        scroll += 1;
    }

    // Nếu cuối danh sách còn dư chỗ bên phải → kéo scroll lùi lại để thanh tab luôn đầy đẹp
    while scroll > 0 {
        let candidate = scroll - 1;
        let win = compute_visible_tabs(listings, active, candidate, available_width);
        if active >= win.start && active < win.end && win.end == n {
            scroll = candidate;
        } else {
            break;
        }
    }

    scroll
}

// ===================== Reader Text Formatting =====================

fn build_reader_lines(
    chapter_title: &str,
    content: &str,
    width: usize,
    has_next: bool,
) -> Vec<Line<'static>> {
    let width = width.max(16);
    let mut lines: Vec<Line<'static>> = Vec::new();

    // Banner tên chương
    lines.push(Line::from(Span::styled(
        format!("✦ {chapter_title}"),
        Style::default()
            .fg(theme::GOLD)
            .add_modifier(Modifier::BOLD),
    )));
    let rule_len = width.min(48);
    lines.push(Line::from(Span::styled(
        "─".repeat(rule_len),
        Style::default().fg(theme::BORDER),
    )));
    lines.push(Line::from(""));

    // Nội dung bọc chữ chuẩn từng đoạn, giữ nguyên xuống dòng & dòng trống
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    for raw_line in normalized.split('\n') {
        if raw_line.trim().is_empty() {
            lines.push(Line::from(""));
            continue;
        }
        for wrapped in wrap_line(raw_line, width) {
            lines.push(Line::from(Span::styled(
                wrapped,
                Style::default().fg(theme::TEXT_READER),
            )));
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "─".repeat(rule_len),
        Style::default().fg(theme::BORDER),
    )));
    let end_hint = if has_next {
        "Hết chương · Nhấn ↓ / ] hoặc click [Sau ▶] để đọc chương tiếp theo"
    } else {
        "Đã đến chương cuối cùng của truyện"
    };
    lines.push(Line::from(Span::styled(
        end_hint,
        Style::default().fg(theme::TEAL),
    )));
    lines.push(Line::from(""));

    lines
}

fn wrap_line(raw: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(8);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;

    for word in raw.split_whitespace() {
        let w = display_width(word);
        if cur.is_empty() {
            if w <= max_width {
                cur.push_str(word);
                cur_w = w;
            } else {
                // Từ quá dài (vd URL) → cắt theo ký tự
                for chunk in split_long_word(word, max_width) {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    cur_w = display_width(&chunk);
                    cur = chunk;
                }
            }
        } else if cur_w + 1 + w <= max_width {
            cur.push(' ');
            cur.push_str(word);
            cur_w += 1 + w;
        } else {
            out.push(std::mem::take(&mut cur));
            if w <= max_width {
                cur.push_str(word);
                cur_w = w;
            } else {
                for chunk in split_long_word(word, max_width) {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    cur_w = display_width(&chunk);
                    cur = chunk;
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn split_long_word(word: &str, max_width: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut buf = String::new();
    for ch in word.chars() {
        let mut next = buf.clone();
        next.push(ch);
        if !buf.is_empty() && display_width(&next) > max_width {
            parts.push(std::mem::take(&mut buf));
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        parts.push(buf);
    }
    parts
}

// ===================== UI Utilities =====================

fn listing_group(id: &str) -> (&'static str, Color) {
    if id.ends_with("/hoan") {
        ("Hoàn", theme::MINT)
    } else if id.starts_with("danh-sach/") {
        ("Danh sách", theme::GOLD)
    } else if id.starts_with("the-loai/") {
        ("Thể loại", theme::LAVENDER)
    } else if id.starts_with("top-") || id.starts_with("top-truyen/") {
        ("Top", theme::CORAL)
    } else if id == "truyen-hoan-thanh" {
        ("Hoàn", theme::MINT)
    } else {
        ("Mục", theme::CYAN)
    }
}

/// Làm rõ nhãn cho các bộ lọc `/hoan` nếu site chỉ ghi chữ chung chung kiểu "Hoàn"/"Full".
fn format_listing_label(id: &str, raw_label: &str) -> String {
    let trimmed = raw_label.trim();
    if let Some(prefix) = id.strip_suffix("/hoan") {
        let low = fold_vi(trimmed);
        let generic = low.is_empty()
            || low == "hoan"
            || low == "full"
            || low == "truyen full"
            || low == "da hoan"
            || low == "hoan thanh";
        if generic {
            if let Some(slug) = prefix.rsplit('/').next() {
                let pretty = slug
                    .split('-')
                    .filter(|s| !s.is_empty())
                    .map(|w| {
                        let mut chars = w.chars();
                        match chars.next() {
                            Some(first) => {
                                format!("{}{}", first.to_uppercase(), chars.as_str())
                            }
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                if !pretty.is_empty() {
                    return format!("{pretty} (Full)");
                }
            }
        }
    }
    trimmed.to_string()
}

fn keycap_line(items: &[(&str, &str, Color)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (i, &(key, desc, color)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ", Style::default().fg(theme::TEXT_DIM)));
        }
        spans.push(Span::styled(
            format!(" {key} "),
            Style::default()
                .bg(theme::BG_KEYCAP)
                .fg(color)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {desc}"),
            Style::default().fg(theme::TEXT_MUTED),
        ));
    }
    Line::from(spans)
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

fn display_width(s: &str) -> usize {
    Span::raw(s).width()
}

fn truncate_ellipsis(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let limit = max_width - 1;
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if display_width(&s[..next]) > limit {
            break;
        }
        end = next;
    }
    format!("{}…", &s[..end])
}

fn pad_right(s: &str, width: usize) -> String {
    let t = truncate_ellipsis(s, width);
    let w = display_width(&t);
    if w < width {
        format!("{t}{}", " ".repeat(width - w))
    } else {
        t
    }
}

fn pad_left(s: &str, width: usize) -> String {
    let t = truncate_ellipsis(s, width);
    let w = display_width(&t);
    if w < width {
        format!("{}{t}", " ".repeat(width - w))
    } else {
        t
    }
}

/// Bỏ dấu tiếng Việt để gõ lọc nhanh thể loại (vd "tien hiep" khớp "Tiên Hiệp").
fn fold_vi(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ'
            | 'ấ' | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' => 'e',
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ'
            | 'ớ' | 'ở' | 'ỡ' | 'ợ' => 'o',
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' => 'u',
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            'đ' => 'd',
            other => other,
        })
        .collect()
}

// ===================== Unit Tests =====================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_notice_is_visible_without_covering_search_controls() {
        use ratatui::backend::TestBackend;
        let (tx, rx) = channel();
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Search {
                input: String::new(),
                back: None,
            },
            rx,
            tx,
            frame: 0,
            next_req_id: 1,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };
        handle_msg(
            &mut app,
            Msg::UpdateAvailable("Có v0.1.2 · Chạy: novel update".into()),
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let rendered: String = terminal.backend().buffer().content().iter()
            .map(|c| c.symbol()).collect();
        assert!(rendered.contains("novel update"));
        assert!(app.hits.search_submit_btn.unwrap().y > 0);
    }

    fn sample_listings(n: usize) -> Vec<(String, String)> {
        (0..n)
            .map(|i| (format!("the-loai/cat-{i}"), format!("Thể Loại {i:02}")))
            .collect()
    }

    #[test]
    fn active_tab_is_always_visible_across_all_indices() {
        let listings = sample_listings(45);
        let width = 80;
        let mut scroll = 0;

        // Di chuyển sang phải hết danh sách — mọi tab active phải luôn nằm trong [start, end)
        for active in 0..listings.len() {
            scroll = ensure_tab_visible(&listings, active, scroll, width);
            let win = compute_visible_tabs(&listings, active, scroll, width);
            assert!(
                active >= win.start && active < win.end,
                "tab {active} bị ẩn với scroll={scroll}, win={win:?}"
            );
        }

        // Di chuyển ngược về 0
        for active in (0..listings.len()).rev() {
            scroll = ensure_tab_visible(&listings, active, scroll, width);
            let win = compute_visible_tabs(&listings, active, scroll, width);
            assert!(
                active >= win.start && active < win.end,
                "tab {active} bị ẩn khi quay lại với scroll={scroll}, win={win:?}"
            );
        }
    }

    #[test]
    fn active_tab_handles_narrow_terminal_without_panic() {
        let listings = sample_listings(10);
        for width in [4, 10, 15, 25] {
            for active in 0..listings.len() {
                let scroll = ensure_tab_visible(&listings, active, 0, width);
                let win = compute_visible_tabs(&listings, active, scroll, width);
                assert!(active >= win.start && active < win.end);
            }
        }
    }

    #[test]
    fn fold_vi_matches_vietnamese_genre_names() {
        assert_eq!(fold_vi("Tiên Hiệp Hay"), "tien hiep hay");
        assert_eq!(fold_vi("Đam Mỹ Hài"), "dam my hai");
        assert_eq!(fold_vi("Ngôn Tình Sủng"), "ngon tinh sung");
    }

    #[test]
    fn truncate_and_pad_respect_display_width() {
        let s = "Mẹ Kế Điên Dắt Ba Tiểu Bảo Bước Lên Đường Làm Giàu";
        let truncated = truncate_ellipsis(s, 20);
        assert!(display_width(&truncated) <= 20);
        assert!(truncated.ends_with('…'));

        let padded = pad_right("Tiên Hiệp", 15);
        assert_eq!(display_width(&padded), 15);
    }

    #[test]
    fn wrap_reader_preserves_paragraphs_and_respects_width() {
        let text = "Đoạn một có rất nhiều chữ tiếng Việt dài hơn bề rộng khung.\n\nĐoạn hai ngắn.";
        let lines = build_reader_lines("Chương 1: Mở đầu", text, 28, true);
        assert!(lines.len() >= 8);
        assert!(lines.iter().any(|l| l.width() == 0)); // giữ dòng trống ngăn đoạn
    }

    #[test]
    fn render_home_offscreen_category_and_mouse_hitboxes() {
        use ratatui::backend::TestBackend;

        let listings = sample_listings(30);
        let stories: Vec<SiteStory> = (1..=60)
            .map(|i| {
                (
                    "truyenfull",
                    Story {
                        slug: format!("story-{i}"),
                        url: format!("https://example.com/story-{i}/"),
                        title: format!("Truyện Mẫu Số {i:02} — Siêu Dài Để Test Cắt"),
                        cover: None,
                        author: Some(format!("Tác Giả {i}")),
                        description: None,
                        status: None,
                        genres: vec![],
                        latest_chapter: Some(format!("Chương {}", i * 10)),
                    },
                )
            })
            .collect();

        let (tx, rx) = channel();
        let mut list_state = ListState::default();
        list_state.select(Some(0));
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Home(HomeState {
                site_id: "truyenfull",
                kind: StoryKind::Novel,
                listings,
                listings_loading: false,
                listing: 24, // thể loại thứ 25 — chắc chắn ngoài màn hình ban đầu!
                tab_scroll: 0,
                pin_active_tab: true,
                page: 3,
                total_pages: 45,
                auto_fill_pages_loaded: 3,
                auto_fill_target: 56,
                items: stories,
                list_state,
                loading: false,
                request_id: 1,
                note: String::new(),
                picker: None,
            }),
            rx,
            tx,
            frame: 0,
            next_req_id: 2,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        // Tab 24 phải có mặt trong tab_rects và xuất hiện trên buffer màn hình!
        assert!(
            app.hits.tab_rects.iter().any(|&(_, idx)| idx == 24),
            "Tab 24 phải hiển thị và click được bằng chuột"
        );
        assert!(app.hits.tab_prev_btn.is_some());
        assert!(app.hits.tab_next_btn.is_some());
        assert!(app.hits.btn_categories.is_some());
        assert!(app.hits.btn_search.is_some());
        assert!(app.hits.btn_history.is_some());
        assert!(app.hits.btn_next_page.is_some());
        assert!(app.hits.list_rows_area.height >= 20);

        let buf = terminal.backend().buffer();
        let rendered: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(rendered.contains("✦ Thể Loại 24"));
        assert!(rendered.contains("Truyện Mẫu Số 01"));

        // Thử click vào dòng số 5 trong danh sách truyện → chọn đúng item index 4
        let click_x = app.hits.list_rows_area.x + 4;
        let click_y = app.hits.list_rows_area.y + 4;
        handle_mouse_click(&mut app, click_x, click_y);
        if let Screen::Home(home) = &app.screen {
            assert_eq!(home.selected(), 4);
        } else {
            panic!("phải đang ở màn Home");
        }

        // Mở Category Picker bằng cách click nút [☰ Thể loại]
        let cat_btn = app.hits.btn_categories.unwrap();
        handle_mouse_click(&mut app, cat_btn.x + 1, cat_btn.y);
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(matches!(&app.screen, Screen::Home(h) if h.picker.is_some()));
        assert!(app.hits.picker_close_btn.is_some());
    }

    #[test]
    fn autofill_triggers_when_page1_does_not_fill_viewport() {
        let (tx, rx) = channel();
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Home(HomeState {
                site_id: "truyenfull",
                kind: StoryKind::Novel,
                listings: sample_listings(5),
                listings_loading: false,
                listing: 0,
                tab_scroll: 0,
                pin_active_tab: true,
                page: 1,
                total_pages: 10,
                auto_fill_pages_loaded: 0,
                auto_fill_target: 52,
                items: vec![],
                list_state: ListState::default(),
                loading: true,
                request_id: 1,
                note: String::new(),
                picker: None,
            }),
            rx,
            tx,
            frame: 0,
            next_req_id: 1,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        let page1: Vec<Story> = (1..=26)
            .map(|i| Story {
                slug: format!("s-{i}"),
                url: format!("https://example.com/s-{i}/"),
                title: format!("Truyện {i}"),
                cover: None,
                author: None,
                description: None,
                status: None,
                genres: vec![],
                latest_chapter: None,
            })
            .collect();

        handle_msg(
            &mut app,
            Msg::Browse {
                request_id: 1,
                listing: 0,
                page: 1,
                append: false,
                auto_fill: true,
                result: Ok((page1, 10)),
            },
        );

        // Sau khi nhận 26 truyện (< target 52) với total_pages = 10 → tự động gọi tiếp trang 2!
        if let Screen::Home(home) = &app.screen {
            assert_eq!(home.items.len(), 26);
            assert_eq!(home.page, 2);
            assert!(home.loading);
            assert_eq!(home.selected(), 0);
        } else {
            panic!("phải đang ở màn Home");
        }
    }

    #[test]
    fn history_toolbar_button_is_visible_and_clickable() {
        use ratatui::backend::TestBackend;

        let (tx, rx) = channel();
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Home(HomeState {
                site_id: "truyenfull",
                kind: StoryKind::Novel,
                listings: sample_listings(3),
                listings_loading: false,
                listing: 0,
                tab_scroll: 0,
                pin_active_tab: true,
                page: 1,
                total_pages: 1,
                auto_fill_pages_loaded: 0,
                auto_fill_target: 52,
                items: vec![],
                list_state: ListState::default(),
                loading: false,
                request_id: 0,
                note: String::new(),
                picker: None,
            }),
            rx,
            tx,
            frame: 0,
            next_req_id: 1,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let history_button = app.hits.btn_history.expect("thiếu nút lịch sử");
        // Nút lịch sử thứ hai ngay dưới danh sách truyện (thanh trạng thái).
        let history_list_button = app
            .hits
            .btn_history_list
            .expect("thiếu nút lịch sử cạnh danh sách");
        assert!(
            history_list_button.y > history_button.y,
            "nút lịch sử cạnh danh sách phải nằm dưới thanh trên cùng"
        );
        let rendered: String = terminal.backend().buffer().content().iter()
            .map(|c| c.symbol()).collect();
        assert!(rendered.contains("Lịch sử"));

        handle_mouse_click(
            &mut app,
            history_list_button.x + 1,
            history_list_button.y,
        );
        assert!(matches!(&app.screen, Screen::History { .. }));
    }

    #[test]
    fn history_button_stays_visible_next_to_list_on_narrow_terminal() {
        use ratatui::backend::TestBackend;

        let (tx, rx) = channel();
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Home(HomeState {
                site_id: "truyenfull",
                kind: StoryKind::Novel,
                listings: sample_listings(3),
                listings_loading: false,
                listing: 0,
                tab_scroll: 0,
                pin_active_tab: true,
                page: 1,
                total_pages: 1,
                auto_fill_pages_loaded: 0,
                auto_fill_target: 52,
                items: vec![],
                list_state: ListState::default(),
                loading: false,
                request_id: 0,
                note: String::new(),
                picker: None,
            }),
            rx,
            tx,
            frame: 0,
            next_req_id: 1,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        // Terminal hẹp 40 cột: không đủ chỗ cho nút phân trang, nhưng nút
        // lịch sử cạnh danh sách vẫn phải hiện (nhãn rút gọn) và bấm được.
        let mut terminal = Terminal::new(TestBackend::new(40, 24)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let history_list_button = app
            .hits
            .btn_history_list
            .expect("nút lịch sử cạnh danh sách phải hiện cả khi terminal hẹp");
        let rendered: String = terminal.backend().buffer().content().iter()
            .map(|c| c.symbol()).collect();
        assert!(rendered.contains("LS"), "nhãn rút gọn phải hiển thị");

        handle_mouse_click(
            &mut app,
            history_list_button.x + 1,
            history_list_button.y,
        );
        assert!(matches!(&app.screen, Screen::History { .. }));
    }

    #[test]
    fn resume_index_clamps_to_available_chapters() {
        assert_eq!(resume_chapter_index(10, Some(8)), 7);
        assert_eq!(resume_chapter_index(10, Some(1)), 0);
        assert_eq!(resume_chapter_index(10, Some(11)), 0);
        assert_eq!(resume_chapter_index(10, None), 0);
        assert_eq!(resume_chapter_index(0, Some(3)), 0);
    }

    #[test]
    fn history_screen_renders_entries_and_selection() {
        use ratatui::backend::TestBackend;

        let entries = vec![HistoryEntry {
            site_id: "truyenfull".to_string(),
            story: Story {
                slug: "test-story".to_string(),
                url: "https://example.com/test-story/".to_string(),
                title: "Truyện Lịch Sử".to_string(),
                cover: None,
                author: Some("Tác Giả".to_string()),
                description: None,
                status: None,
                genres: vec![],
                latest_chapter: None,
            },
            chapter_number: 8,
            chapter_title: "Chương 8: Tiếp tục".to_string(),
        }];
        let (tx, rx) = channel();
        let mut list_state = ListState::default();
        list_state.select(Some(0));
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::History {
                entries,
                list_state,
                note: String::new(),
                back: None,
            },
            rx,
            tx,
            frame: 0,
            next_req_id: 1,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let rendered: String = terminal.backend().buffer().content().iter()
            .map(|c| c.symbol()).collect();
        assert!(rendered.contains("Lịch sử đã đọc"));
        assert!(rendered.contains("Truyện Lịch Sử"));
        assert!(rendered.contains("Chương 8"));
        assert!(app.hits.history_rows_area.height > 0);

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        if let Screen::History { list_state, .. } = &app.screen {
            assert_eq!(list_state.selected(), Some(0));
        } else {
            panic!("phải đang ở màn lịch sử");
        }
    }

    #[test]
    fn resume_message_selects_saved_chapter_in_reader() {
        let site = find_site("truyenfull").unwrap();
        let story = Story {
            slug: "resume-story".to_string(),
            url: "https://example.com/resume-story/".to_string(),
            title: "Truyện Tiếp Tục".to_string(),
            cover: None,
            author: Some("Tác Giả".to_string()),
            description: None,
            status: None,
            genres: vec![],
            latest_chapter: None,
        };
        let chapters: Vec<Chapter> = (1..=12)
            .map(|index| Chapter {
                index,
                title: format!("Chương {index}"),
                url: format!("https://example.com/resume-story/chuong-{index}/"),
            })
            .collect();
        let (tx, rx) = channel();
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::LoadingStory {
                request_id: 4,
                site,
                story,
                back: Back::Home(Box::new(HomeState {
                    site_id: "truyenfull",
                kind: StoryKind::Novel,
                    listings: vec![],
                    listings_loading: false,
                    listing: 0,
                    tab_scroll: 0,
                    pin_active_tab: true,
                    page: 1,
                    total_pages: 1,
                    auto_fill_pages_loaded: 0,
                    auto_fill_target: 52,
                    items: vec![],
                    list_state: ListState::default(),
                    loading: false,
                    request_id: 0,
                    note: String::new(),
                    picker: None,
                })),
                resume_chapter: Some(9),
            },
            rx,
            tx,
            frame: 0,
            next_req_id: 5,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        handle_msg(
            &mut app,
            Msg::ChaptersFirst {
                request_id: 4,
                result: Ok((chapters, 1)),
            },
        );

        if let Screen::Reader(reader) = &app.screen {
            assert_eq!(reader.sel, 8);
            assert_eq!(reader.toc_cursor, 8);
        } else {
            panic!("phải đang ở màn Reader");
        }
    }

    #[test]
    fn failed_history_open_returns_with_visible_error_note() {
        // Mở truyện từ lịch sử mà tải mục lục thất bại phải quay về màn
        // Lịch sử kèm thông báo lỗi, không được im lặng như chưa bấm gì.
        let entry = HistoryEntry {
            site_id: "truyenfull".to_string(),
            story: Story {
                slug: "broken-story".to_string(),
                url: "https://example.com/broken-story/".to_string(),
                title: "Truyện Lỗi Tải".to_string(),
                cover: None,
                author: Some("Tác Giả".to_string()),
                description: None,
                status: None,
                genres: vec![],
                latest_chapter: None,
            },
            chapter_number: 9,
            chapter_title: "Chương 9".to_string(),
        };
        let (tx, rx) = channel();
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::LoadingStory {
                request_id: 4,
                site: find_site("truyenfull").unwrap(),
                story: entry.story.clone(),
                back: Back::History {
                    entries: vec![entry],
                    list_state: ListState::default(),
                    note: String::new(),
                    back: None,
                },
                resume_chapter: Some(9),
            },
            rx,
            tx,
            frame: 0,
            next_req_id: 5,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        handle_msg(
            &mut app,
            Msg::ChaptersFirst {
                request_id: 4,
                result: Err("không tải được mục lục".to_string()),
            },
        );

        match &app.screen {
            Screen::History { note, entries, .. } => {
                assert_eq!(entries.len(), 1);
                assert!(
                    note.contains("không tải được mục lục"),
                    "phải hiện lỗi khi mở từ lịch sử thất bại, note: {note}"
                );
            }
            _ => panic!("phải quay về màn History khi tải thất bại"),
        }
    }

    #[test]
    fn reader_title_is_not_duplicated_and_streams_chapters() {
        use ratatui::backend::TestBackend;

        let site = find_site("truyenfull").unwrap();
        let story = Story {
            slug: "test-story".to_string(),
            url: "https://example.com/test-story/".to_string(),
            title: "Thần Đạo Hoang Vũ".to_string(),
            cover: None,
            author: Some("Tác Giả".to_string()),
            description: None,
            status: None,
            genres: vec![],
            latest_chapter: None,
        };
        let ch1 = Chapter {
            index: 1,
            title: "Chương 1: Phá đỉnh (1)".to_string(),
            url: "https://example.com/test-story/chuong-1/".to_string(),
        };
        let (tx, rx) = channel();
        let mut toc_state = ListState::default();
        toc_state.select(Some(0));
        let mut chapter_urls = HashSet::new();
        chapter_urls.insert(chapter_url_key(&ch1.url));

        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Reader(ReaderState {
                story_req_id: 7,
                site,
                story,
                chapters: vec![ch1],
                chapter_urls,
                chapters_loading: true,
                chapters_loaded_pages: 1,
                chapters_total_pages: 32,
                cancel_chapters: Arc::new(AtomicBool::new(false)),
                sel: 0,
                toc_cursor: 0,
                toc_state,
                show_toc: true,
                content: Some("Nội dung chương 1 rất rõ ràng.".to_string()),
                content_loading: false,
                chapter_cache: HashMap::new(),
                prefetching: HashSet::new(),
                scroll: 0,
                wrapped_cache: None,
                comic: ComicState::default(),
                back: None,
            }),
            rx,
            tx,
            frame: 0,
            next_req_id: 10,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        let backend = TestBackend::new(110, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let rendered: String = buf.content().iter().map(|c| c.symbol()).collect();
        // Tiêu đề chương với dấu "✦ " chỉ được xuất hiện DUY NHẤT 1 lần!
        assert_eq!(
            rendered.matches("✦ Chương 1: Phá đỉnh (1)").count(),
            1,
            "Tiêu đề chương không được lặp lại 2 lần"
        );

        // Stream thêm batch chương 2..3 → nối tiếp không đổi sel
        handle_msg(
            &mut app,
            Msg::ChaptersBatch {
                story_req_id: 7,
                chapters: vec![
                    Chapter {
                        index: 2,
                        title: "Chương 2: Khởi hành".to_string(),
                        url: "https://example.com/test-story/chuong-2/".to_string(),
                    },
                    Chapter {
                        index: 3,
                        title: "Chương 3: Đột phá".to_string(),
                        url: "https://example.com/test-story/chuong-3/".to_string(),
                    },
                ],
                loaded_pages: 32,
                total_pages: 32,
                done: true,
            },
        );
        if let Screen::Reader(r) = &app.screen {
            assert_eq!(r.chapters.len(), 3);
            assert_eq!(r.sel, 0);
            assert!(!r.chapters_loading);
        } else {
            panic!("phải đang ở màn Reader");
        }
    }

    #[test]
    fn comic_reader_renders_half_block_pages() {
        use ratatui::backend::TestBackend;

        let site = find_site("truyenqq").unwrap();
        assert_eq!(site.kind(), StoryKind::Comic);
        let story = Story {
            slug: "hoa-son-tai-khoi-11376".to_string(),
            url: "https://truyenqqko.com/truyen-tranh/hoa-son-tai-khoi-11376".to_string(),
            title: "Hoa Sơn Tái Khởi".to_string(),
            cover: None,
            author: None,
            description: None,
            status: None,
            genres: vec![],
            latest_chapter: None,
        };
        let chapter = Chapter {
            index: 1,
            title: "Chương 1".to_string(),
            url: "https://truyenqqko.com/truyen-tranh/hoa-son-tai-khoi-11376-chap-1".to_string(),
        };
        // Ảnh 4x40: nửa trên màu đỏ, nửa dưới màu xanh dương (đủ cao để phải cuộn).
        let mut rgb = Vec::new();
        for y in 0..40 {
            let px: [u8; 3] = if y < 20 { [255, 0, 0] } else { [0, 0, 255] };
            for _ in 0..4 {
                rgb.extend(px);
            }
        }
        let mut comic = ComicState::default();
        comic.urls = vec!["https://img.example/0.jpg".to_string()];
        comic.pages = vec![ComicPageState::Ready(Arc::new(ComicImage {
            w: 4,
            h: 40,
            rgb,
            png: None,
        }))];

        let (tx, rx) = channel();
        let mut toc_state = ListState::default();
        toc_state.select(Some(0));
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Reader(ReaderState {
                story_req_id: 3,
                site,
                story,
                chapters: vec![chapter],
                chapter_urls: HashSet::new(),
                chapters_loading: false,
                chapters_loaded_pages: 1,
                chapters_total_pages: 1,
                cancel_chapters: Arc::new(AtomicBool::new(false)),
                sel: 0,
                toc_cursor: 0,
                toc_state,
                show_toc: true,
                content: None,
                content_loading: false,
                chapter_cache: HashMap::new(),
                prefetching: HashSet::new(),
                scroll: 0,
                wrapped_cache: None,
                comic,
                back: None,
            }),
            rx,
            tx,
            frame: 0,
            next_req_id: 10,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let rendered: String = buf.content().iter().map(|c| c.symbol()).collect();
        const BLOCKS: &str = "▀▄█▘▝▖▗▌▐▚▞▛▜▙▟";
        assert!(
            rendered.chars().any(|c| BLOCKS.contains(c)),
            "trang tranh phải render bằng khối điểm ảnh (half/quadrant block)"
        );
        assert!(rendered.contains("Trang 1/1"), "phải có nhãn trang: {rendered}");
        assert!(rendered.contains("Mục lục"), "mục lục phải hiện mặc định");
        assert!(app.hits.reader_max_scroll >= 1);
    }

    #[test]
    fn native_placement_crops_visible_pixels_without_moving_to_source_coordinates() {
        let png: Arc<[u8]> = Arc::from(vec![1, 2, 3, 4]);
        let img = ComicImage {
            w: 1000,
            h: 2000,
            rgb: Vec::new(),
            png: Some(Arc::clone(&png)),
        };
        let placement = native_comic_placement(
            &img,
            &png,
            80,
            2,
            40,
            80,
            100,
            20,
            10,
            12,
            7,
        )
        .unwrap();

        assert_eq!(placement.area.x, 12);
        assert_eq!(placement.area.y, 7);
        assert_eq!(placement.area.width, 80);
        assert_eq!(placement.area.height, 10);
        // Zoom 2 crop còn 500 pixel ngang; ảnh cao 2000 pixel.
        assert_eq!(placement.source, (250, 400, 500, 200));
    }

    #[test]
    fn quadrant_cell_picks_expected_glyphs() {
        // Ảnh 2×2: trên đỏ, dưới xanh dương → cả ô = nửa trên ▀.
        let mut img = ComicImage {
            w: 2,
            h: 2,
            rgb: vec![255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255],
            png: None,
        };
        let line = comic_image_row(&img, 0, 1, 1, 0);
        assert_eq!(line.spans[0].content.as_ref(), "▀");

        // Chỉ góc trên-trái đỏ, còn lại xanh → ▘.
        img.rgb = vec![255, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255];
        let line = comic_image_row(&img, 0, 1, 1, 0);
        assert_eq!(line.spans[0].content.as_ref(), "▘");

        // Cả ô một màu → █ đặc.
        img.rgb = vec![10, 20, 30].repeat(4);
        let line = comic_image_row(&img, 0, 1, 1, 0);
        assert_eq!(line.spans[0].content.as_ref(), "█");
    }

    #[test]
    fn v_key_switches_home_to_comic_mode() {
        let (tx, rx) = channel();
        let mut app = App {
            comic_graphics: ComicGraphics::default(),
            update_notice: None,
            screen: Screen::Home(HomeState {
                site_id: "truyenfull",
                kind: StoryKind::Novel,
                listings: vec![("danh-sach/truyen-moi".into(), "Truyện mới".into())],
                listings_loading: false,
                listing: 0,
                tab_scroll: 0,
                pin_active_tab: true,
                page: 1,
                total_pages: 1,
                auto_fill_pages_loaded: 0,
                auto_fill_target: 56,
                items: vec![],
                list_state: ListState::default(),
                loading: false,
                request_id: 1,
                note: String::new(),
                picker: None,
            }),
            rx,
            tx,
            frame: 0,
            next_req_id: 10,
            hits: LayoutHits::default(),
            last_click: None,
            quit: false,
        };

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
        );

        match &app.screen {
            Screen::Home(home) => {
                assert_eq!(home.site_id, "truyenqq");
                assert_eq!(home.kind, StoryKind::Comic);
                assert!(home.listings.is_empty());
                assert!(home.listings_loading);
            }
            _ => panic!("phải ở màn Home sau khi chuyển mode"),
        }
    }

    #[test]
    fn last_mode_roundtrips_and_defaults_to_novel() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("last_mode.txt");

        // Chưa có file / nội dung lạ → truyện chữ.
        assert_eq!(load_last_kind_from(&path), StoryKind::Novel);

        save_last_kind_to(&path, StoryKind::Comic);
        assert_eq!(load_last_kind_from(&path), StoryKind::Comic);

        save_last_kind_to(&path, StoryKind::Novel);
        assert_eq!(load_last_kind_from(&path), StoryKind::Novel);

        std::fs::write(&path, "gibberish").unwrap();
        assert_eq!(load_last_kind_from(&path), StoryKind::Novel);
    }
}
