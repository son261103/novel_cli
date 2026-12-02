use std::io;
use std::sync::mpsc::{channel, Receiver, Sender};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;

use crate::site::{find_site, registry, Chapter, Site, Story};

type SiteStory = (&'static str, Story);

/// Kết quả fetch bất đồng bộ từ worker thread.
enum Msg {
    Browse {
        listing: usize,
        page: usize,
        result: std::result::Result<Vec<Story>, String>,
    },
    Search {
        result: std::result::Result<Vec<SiteStory>, String>,
    },
    /// chapters của truyện đang LoadingStory
    Chapters {
        result: std::result::Result<Vec<Chapter>, String>,
    },
    /// nội dung 1 chương (kèm index để bỏ response cũ)
    Chapter {
        index: usize,
        result: std::result::Result<String, String>,
    },
}

struct App {
    screen: Screen,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    frame: usize,
    quit: bool,
}

enum Screen {
    /// trang chủ: browse theo chuyên mục
    Home {
        site_id: &'static str,
        listing: usize,
        page: usize,
        items: Vec<SiteStory>,
        sel: usize,
        loading: bool,
        note: String,
    },
    /// màn hình nhập từ khóa search
    Search { input: String },
    /// kết quả search
    Results {
        items: Vec<SiteStory>,
        sel: usize,
        note: String,
    },
    /// đang tải chapters (spinner, fetch chạy trên thread)
    LoadingStory {
        site: Box<dyn Site>,
        story: Story,
        back: Back,
    },
    /// màn hình đọc
    Reader {
        site: Box<dyn Site>,
        story: Story,
        chapters: Vec<Chapter>,
        sel: usize,
        content: Option<String>,
        content_loading: bool,
        scroll: u16,
        back: Back,
    },
}

/// Nơi quay lại sau khi Esc/b từ Reader — giữ nguyên state màn trước.
enum Back {
    Home {
        site_id: &'static str,
        listing: usize,
        page: usize,
        items: Vec<SiteStory>,
        sel: usize,
        note: String,
    },
    Results(Vec<SiteStory>, usize, String),
}

impl Back {
    fn into_screen(self) -> Screen {
        match self {
            Back::Home { site_id, listing, page, items, sel, note } => Screen::Home {
                site_id,
                listing,
                page,
                items,
                sel,
                loading: false,
                note,
            },
            Back::Results(items, sel, note) => Screen::Results { items, sel, note },
        }
    }
}

const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// `novel` không tham số → TUI tương tác: browse → chọn truyện → đọc.
pub fn run_interactive() -> Result<()> {
    let mut terminal = ratatui::init();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        interactive(&mut terminal)
    }));
    ratatui::restore();
    match res {
        Ok(r) => r,
        Err(p) => std::panic::resume_unwind(p),
    }
}

fn interactive(terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>) -> Result<()> {
    let (tx, rx) = channel::<Msg>();

    // site đầu tiên hỗ trợ browse → trang chủ; không có → màn search
    let home_site = registry().iter().find(|s| !s.listings().is_empty()).map(|s| s.id());
    let mut app = App {
        screen: match home_site {
            Some(id) => Screen::Home {
                site_id: id,
                listing: 0,
                page: 1,
                items: vec![],
                sel: 0,
                loading: true,
                note: String::new(),
            },
            None => Screen::Search { input: String::new() },
        },
        rx,
        tx,
        frame: 0,
        quit: false,
    };
    if let Screen::Home { site_id, listing, page, .. } = &app.screen {
        let (sid, l, p) = (*site_id, *listing, *page);
        spawn_browse(&app.tx, sid, l, p);
    }

    while !app.quit {
        app.frame += 1;
        terminal.draw(|f| draw(f, &app))?;

        // hút message từ worker threads (non-blocking → không giật)
        while let Ok(msg) = app.rx.try_recv() {
            handle_msg(&mut app, msg);
        }

        if !event::poll(std::time::Duration::from_millis(50))? {
            continue;
        }
        let Event::Key(key) = event::read()? else { continue };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        // Ctrl+C: thoát mọi màn
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            break;
        }

        let current = std::mem::replace(&mut app.screen, Screen::Search { input: String::new() });
        app.screen = match current {
            // ============ HOME (browse) ============
            Screen::Home { site_id, listing, page, items, sel, loading, note } => {
                let listings = find_site(site_id).map(|s| s.listings()).unwrap_or_default();
                let nlist = listings.len().max(1);
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => {
                        app.quit = true;
                        Screen::Home { site_id, listing, page, items, sel, loading, note }
                    }
                    KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                        let l = (listing + 1) % nlist;
                        spawn_browse(&app.tx, site_id, l, 1);
                        Screen::Home { site_id, listing: l, page: 1, items: vec![], sel: 0, loading: true, note: String::new() }
                    }
                    KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                        let l = (listing + nlist - 1) % nlist;
                        spawn_browse(&app.tx, site_id, l, 1);
                        Screen::Home { site_id, listing: l, page: 1, items: vec![], sel: 0, loading: true, note: String::new() }
                    }
                    KeyCode::PageDown | KeyCode::Char('.') => {
                        let p = page + 1;
                        spawn_browse(&app.tx, site_id, listing, p);
                        Screen::Home { site_id, listing, page: p, items: vec![], sel: 0, loading: true, note: String::new() }
                    }
                    KeyCode::PageUp | KeyCode::Char(',') => {
                        let p = page.saturating_sub(1).max(1);
                        spawn_browse(&app.tx, site_id, listing, p);
                        Screen::Home { site_id, listing, page: p, items: vec![], sel: 0, loading: true, note: String::new() }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        let sel = sel.saturating_sub(1);
                        Screen::Home { site_id, listing, page, items, sel, loading, note }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let sel = (sel + 1).min(items.len().saturating_sub(1));
                        Screen::Home { site_id, listing, page, items, sel, loading, note }
                    }
                    KeyCode::Enter => {
                        let picked = items.get(sel).map(|(sid, st)| (*sid, st.clone()));
                        if let Some((sid, st)) = picked {
                            open_story(sid, st, Back::Home {
                                site_id, listing, page,
                                items, sel,
                                note,
                            }, &app.tx)
                        } else {
                            Screen::Home { site_id, listing, page, items, sel, loading, note }
                        }
                    }
                    KeyCode::Char('/') | KeyCode::Char('s') => Screen::Search { input: String::new() },
                    _ => Screen::Home { site_id, listing, page, items, sel, loading, note },
                }
            }

            // ============ SEARCH ============
            Screen::Search { mut input } => match key.code {
                KeyCode::Char('q') | KeyCode::Esc => {
                    app.quit = true;
                    Screen::Search { input }
                }
                KeyCode::Enter => {
                    let q = input.trim().to_string();
                    if q.is_empty() {
                        Screen::Search { input }
                    } else {
                        spawn_search(&app.tx, q);
                        Screen::Results { items: vec![], sel: 0, note: "Đang tìm...".to_string() }
                    }
                }
                KeyCode::Backspace => {
                    input.pop();
                    Screen::Search { input }
                }
                KeyCode::Char(c) => {
                    input.push(c);
                    Screen::Search { input }
                }
                _ => Screen::Search { input },
            },

            // ============ RESULTS ============
            Screen::Results { items, sel, note } => match key.code {
                KeyCode::Char('q') => {
                    app.quit = true;
                    Screen::Results { items, sel, note }
                }
                KeyCode::Esc => Screen::Search { input: String::new() },
                KeyCode::Up => Screen::Results { items, sel: sel.saturating_sub(1), note },
                KeyCode::Down => {
                    let nsel = (sel + 1).min(items.len().saturating_sub(1));
                    Screen::Results { items, sel: nsel, note }
                }
                KeyCode::Enter => {
                    if let Some((sid, story)) = items.get(sel) {
                        let st = story.clone();
                        open_story(*sid, st, Back::Results(items, sel, note), &app.tx)
                    } else {
                        Screen::Results { items, sel, note }
                    }
                }
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    let n = c.to_digit(10).unwrap() as usize;
                    if n >= 1 && n <= items.len() {
                        let st = items[n - 1].1.clone();
                        let sid = items[n - 1].0;
                        open_story(sid, st, Back::Results(items, sel, note), &app.tx)
                    } else {
                        Screen::Results { items, sel, note }
                    }
                }
                _ => Screen::Results { items, sel, note },
            },

            // ============ LOADING STORY ============
            Screen::LoadingStory { site, story, back } => {
                if key.code == KeyCode::Char('q') || key.code == KeyCode::Esc {
                    back.into_screen()
                } else {
                    Screen::LoadingStory { site, story, back }
                }
            }

            // ============ READER ============
            Screen::Reader { site, story, chapters, mut sel, mut content, mut content_loading, mut scroll, back } => {
                let goto = |sel: usize,
                            content: &mut Option<String>,
                            content_loading: &mut bool,
                            scroll: &mut u16,
                            site: &Box<dyn Site>,
                            chapters: &[Chapter],
                            tx: &Sender<Msg>| {
                    *content = None;
                    *content_loading = true;
                    *scroll = 0;
                    spawn_chapter(tx, site.clone_site(), chapters[sel].clone(), sel);
                };
                match key.code {
                    KeyCode::Char('q') => {
                        app.quit = true;
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::Esc | KeyCode::Char('b') => back.into_screen(),
                    KeyCode::Up => {
                        if sel > 0 {
                            sel -= 1;
                            goto(sel, &mut content, &mut content_loading, &mut scroll, &site, &chapters, &app.tx);
                        }
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::Down => {
                        if sel + 1 < chapters.len() {
                            sel += 1;
                            goto(sel, &mut content, &mut content_loading, &mut scroll, &site, &chapters, &app.tx);
                        }
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::Char('k') | KeyCode::Char('u') => {
                        scroll = scroll.saturating_sub(3);
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::Char('j') | KeyCode::Char('d') => {
                        scroll = scroll.saturating_add(3);
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::PageUp => {
                        scroll = scroll.saturating_sub(20);
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::PageDown => {
                        scroll = scroll.saturating_add(20);
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::Char('r') | KeyCode::Enter => {
                        goto(sel, &mut content, &mut content_loading, &mut scroll, &site, &chapters, &app.tx);
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    KeyCode::Char(c) if c.is_ascii_digit() => {
                        let n = (c.to_digit(10).unwrap() as usize).saturating_sub(1);
                        if n < chapters.len() && n != sel {
                            sel = n;
                            goto(sel, &mut content, &mut content_loading, &mut scroll, &site, &chapters, &app.tx);
                        }
                        Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back }
                    }
                    _ => Screen::Reader { site, story, chapters, sel, content, content_loading, scroll, back },
                }
            }
        };
    }
    Ok(())
}

/// Mở truyện: resolve site + spawn fetch chapters → LoadingStory.
fn open_story(site_id: &'static str, story: Story, back: Back, tx: &Sender<Msg>) -> Screen {
    let site = match find_site(site_id) {
        Ok(s) => s,
        Err(_) => return back.into_screen(),
    };
    let tx2 = tx.clone();
    let site2 = site.clone_site();
    let story2 = story.clone();
    std::thread::spawn(move || {
        let result = site2.chapters(&story2).map_err(|e| e.to_string());
        let _ = tx2.send(Msg::Chapters { result });
    });
    Screen::LoadingStory { site, story, back }
}

fn handle_msg(app: &mut App, msg: Msg) {
    match msg {
        Msg::Browse { listing, page, result } => {
            if let Screen::Home { site_id, listing: cur_l, page: cur_p, items, sel, loading, note } =
                &mut app.screen
            {
                if *cur_l == listing && *cur_p == page {
                    *loading = false;
                    match result {
                        Ok(stories) => {
                            let sid = *site_id;
                            *items = stories.into_iter().map(|st| (sid, st)).collect();
                            *sel = (*sel).min(items.len().saturating_sub(1));
                            if items.is_empty() {
                                *note = "Chuyên mục này trống.".to_string();
                            } else {
                                note.clear();
                            }
                        }
                        Err(e) => *note = format!("Lỗi tải: {e}"),
                    }
                }
                // msg cũ (listing/page đã đổi) → bỏ qua
            }
        }
        Msg::Search { result } => {
            if let Screen::Results { items, sel, note } = &mut app.screen {
                match result {
                    Ok(v) => {
                        *items = v;
                        *sel = 0;
                        if items.is_empty() {
                            *note = "Không có kết quả.".to_string();
                        } else {
                            note.clear();
                        }
                    }
                    Err(e) => *note = format!("Lỗi tìm kiếm: {e}"),
                }
            }
        }
        Msg::Chapters { result } => {
            let cur = std::mem::replace(&mut app.screen, Screen::Search { input: String::new() });
            if let Screen::LoadingStory { site, story, back } = cur {
                match result {
                    Ok(chapters) => {
                        // tự load chương đầu tiên (chapters rỗng → content_loading=false)
                        if let Some(first) = chapters.first() {
                            spawn_chapter(&app.tx, site.clone_site(), first.clone(), 0);
                        }
                        app.screen = Screen::Reader {
                            site,
                            story,
                            chapters,
                            sel: 0,
                            content: None,
                            content_loading: true,
                            scroll: 0,
                            back,
                        };
                    }
                    Err(e) => {
                        let mut s = back.into_screen();
                        // gắn note lỗi + refetch nếu về Home
                        match &mut s {
                            Screen::Home { loading, note, site_id, listing, page, .. } => {
                                *loading = true;
                                *note = format!("Lỗi tải chương: {e}");
                                spawn_browse(&app.tx, *site_id, *listing, *page);
                            }
                            Screen::Results { note, .. } => {
                                *note = format!("Lỗi tải chương: {e}");
                            }
                            _ => {}
                        }
                        app.screen = s;
                    }
                }
            } else {
                app.screen = cur; // không phải LoadingStory → bỏ msg
            }
        }
        Msg::Chapter { index, result } => {
            if let Screen::Reader { sel, content, content_loading, .. } = &mut app.screen {
                if *sel == index {
                    *content_loading = false;
                    *content = Some(result.unwrap_or_else(|e| format!("Lỗi tải chương: {e}")));
                }
            }
        }
    }
}

// ===================== async workers =====================

fn spawn_browse(tx: &Sender<Msg>, site_id: &'static str, listing: usize, page: usize) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let result = (|| -> std::result::Result<Vec<Story>, String> {
            let site = find_site(site_id).map_err(|e| e.to_string())?;
            let listings = site.listings();
            let (lid, _) = listings.get(listing).ok_or("invalid listing")?;
            site.browse(lid, page).map_err(|e| e.to_string())
        })();
        let _ = tx.send(Msg::Browse { listing, page, result });
    });
}

fn spawn_search(tx: &Sender<Msg>, query: String) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut first_err = None;
        for s in registry() {
            match s.search(&query) {
                Ok(v) => {
                    for st in v {
                        out.push((s.id(), st));
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e.to_string());
                    }
                }
            }
        }
        let result = if out.is_empty() {
            Err(first_err.unwrap_or_else(|| "không có kết quả".to_string()))
        } else {
            Ok(out)
        };
        let _ = tx.send(Msg::Search { result });
    });
}

fn spawn_chapter(tx: &Sender<Msg>, site: Box<dyn Site>, chapter: Chapter, index: usize) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let result = site.chapter_text(&chapter).map_err(|e| e.to_string());
        let _ = tx.send(Msg::Chapter { index, result });
    });
}

// ===================== `novel tui <slug>` =====================

/// Nhảy thẳng vào màn hình đọc (không qua home).
pub fn run(site: &dyn Site, story: &Story, chapters: &[Chapter]) -> Result<()> {
    let mut terminal = ratatui::init();
    let site = site.clone_site();
    let story = story.clone();
    let chapters = chapters.to_vec();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reader_only(&mut terminal, site, story, chapters)
    }));
    ratatui::restore();
    match res {
        Ok(r) => r,
        Err(p) => std::panic::resume_unwind(p),
    }
}

fn reader_only(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    site: Box<dyn Site>,
    story: Story,
    chapters: Vec<Chapter>,
) -> Result<()> {
    let (tx, rx) = channel::<Msg>();
    let mut sel = 0usize;
    let mut list_state = ListState::default();
    list_state.select(Some(sel));
    let mut content: Option<String> = None;
    let mut content_loading = true;
    let mut scroll: u16 = 0;
    let mut quit = false;
    let mut frame = 0usize;
    spawn_chapter(&tx, site.clone_site(), chapters[0].clone(), 0);

    while !quit {
        frame += 1;
        terminal.draw(|f| {
            let area = f.area();
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(30), Constraint::Percentage(70)])
                .split(area);

            let header = Paragraph::new(Line::from(vec![
                Span::styled(story.title.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!("  —  {}/{} chương", chapters.len(), chapters.len())),
            ]))
            .block(Block::default().borders(Borders::BOTTOM));
            f.render_widget(header, Rect { height: 1, ..cols[0] });

            let list_area = Rect { y: cols[0].y + 1, ..cols[0] };
            let items: Vec<ListItem> = chapters
                .iter()
                .map(|c| ListItem::new(Line::from(c.title.clone())))
                .collect();
            let list = List::new(items)
                .block(Block::default().title("Chương").borders(Borders::ALL))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
            f.render_stateful_widget(list, list_area, &mut list_state);

            let body_area = Rect { y: cols[1].y, height: cols[1].height.saturating_sub(1), ..cols[1] };
            let title_area = Rect { height: 1, ..cols[1] };
            let ch_title = chapters.get(sel).map(|c| c.title.clone()).unwrap_or_default();
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    ch_title,
                    Style::default().add_modifier(Modifier::BOLD),
                ))),
                title_area,
            );

            let text = match (&content, content_loading) {
                (Some(t), _) => t.clone(),
                (None, true) => format!("{} Đang tải chương...", SPINNER[frame % SPINNER.len()]),
                (None, false) => "—".to_string(),
            };
            let p = Paragraph::new(text)
                .block(Block::default().borders(Borders::ALL))
                .wrap(Wrap { trim: true })
                .scroll((scroll, 0));
            f.render_widget(p, body_area);

            let footer = Paragraph::new("↑↓: chương | j/k: cuộn | PgUp/PgDn: trang | 1-9: nhảy | r/Enter: tải lại | q: thoát");
            f.render_widget(footer, Rect { y: area.bottom().saturating_sub(1), height: 1, ..area });
        })?;

        while let Ok(msg) = rx.try_recv() {
            if let Msg::Chapter { index, result } = msg {
                if index == sel {
                    content_loading = false;
                    content = Some(result.unwrap_or_else(|e| format!("Lỗi tải chương: {e}")));
                }
            }
        }

        if event::poll(std::time::Duration::from_millis(50))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    break;
                }
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => quit = true,
                    KeyCode::Up => {
                        if sel > 0 {
                            sel -= 1;
                            list_state.select(Some(sel));
                            content = None;
                            content_loading = true;
                            scroll = 0;
                            spawn_chapter(&tx, site.clone_site(), chapters[sel].clone(), sel);
                        }
                    }
                    KeyCode::Down => {
                        if sel + 1 < chapters.len() {
                            sel += 1;
                            list_state.select(Some(sel));
                            content = None;
                            content_loading = true;
                            scroll = 0;
                            spawn_chapter(&tx, site.clone_site(), chapters[sel].clone(), sel);
                        }
                    }
                    KeyCode::Char('k') | KeyCode::Char('u') => scroll = scroll.saturating_sub(3),
                    KeyCode::Char('j') | KeyCode::Char('d') => scroll = scroll.saturating_add(3),
                    KeyCode::PageUp => scroll = scroll.saturating_sub(20),
                    KeyCode::PageDown => scroll = scroll.saturating_add(20),
                    KeyCode::Char('r') | KeyCode::Enter => {
                        content = None;
                        content_loading = true;
                        scroll = 0;
                        spawn_chapter(&tx, site.clone_site(), chapters[sel].clone(), sel);
                    }
                    KeyCode::Char(c) if c.is_ascii_digit() => {
                        let n = (c.to_digit(10).unwrap() as usize).saturating_sub(1);
                        if n < chapters.len() && n != sel {
                            sel = n;
                            list_state.select(Some(sel));
                            content = None;
                            content_loading = true;
                            scroll = 0;
                            spawn_chapter(&tx, site.clone_site(), chapters[sel].clone(), sel);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

// ===================== draw =====================

fn draw(f: &mut ratatui::Frame, app: &App) {
    let area = f.area();
    match &app.screen {
        Screen::Home { site_id, listing, page, items, sel, loading, note } => {
            // thanh chuyên mục
            let listings = find_site(site_id).map(|s| s.listings()).unwrap_or_default();
            let tabs: Vec<Span> = listings
                .iter()
                .enumerate()
                .flat_map(|(i, (_, label))| {
                    if i == *listing {
                        vec![
                            Span::styled(format!(" {} ", label), Style::default().bg(Color::Cyan).fg(Color::Black).add_modifier(Modifier::BOLD)),
                            Span::raw(" "),
                        ]
                    } else {
                        vec![Span::styled(format!(" {} ", label), Style::default().fg(Color::Gray)), Span::raw(" ")]
                    }
                })
                .collect();
            let tab_line = Line::from(Span::styled(
                format!("{}  ", site_id),
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            )).patch_style(Style::default());
            let mut lines = vec![tab_line];
            lines.push(Line::from(tabs));
            lines.push(Line::from(""));
            let header = Paragraph::new(lines).block(Block::default().borders(Borders::BOTTOM));
            let header_area = Rect { height: 3, ..area };
            f.render_widget(header, header_area);

            // list truyện
            let list_area = Rect { y: area.y + 3, height: area.height.saturating_sub(4), ..area };
            let mut state = ListState::default();
            state.select(Some(*sel));
            let rows: Vec<ListItem> = items
                .iter()
                .map(|(_, st)| {
                    let author = st.author.as_deref().unwrap_or("—");
                    let latest = st.latest_chapter.as_deref().unwrap_or("—");
                    ListItem::new(Line::from(vec![
                        Span::styled(format!(" {:<42} ", truncate(&st.title, 42)), Style::default().add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{:<16}", truncate(author, 16)), Style::default().fg(Color::Cyan)),
                        Span::styled(truncate(latest, 30), Style::default().fg(Color::DarkGray)),
                    ]))
                })
                .collect();
            let list = List::new(rows)
                .block(Block::default().borders(Borders::ALL))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
            f.render_stateful_widget(list, list_area, &mut state);

            // footer
            let status = if *loading {
                format!("{} Đang tải trang {}...", SPINNER[app.frame % SPINNER.len()], page)
            } else if note.is_empty() {
                format!("Trang {} — {} truyện", page, items.len())
            } else {
                note.clone()
            };
            let footer = Paragraph::new(format!(
                "{}   |   Tab/←→: chuyên mục · PgUp/PgDn/./,: trang · Enter: đọc · /: tìm kiếm · q: thoát",
                status
            ));
            f.render_widget(footer, Rect { y: area.bottom().saturating_sub(1), height: 1, ..area });
        }

        Screen::Search { input } => {
            let p = Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled("🔍 TÌM TRUYỆN", Style::default().add_modifier(Modifier::BOLD))),
                Line::from(""),
                Line::from(format!("❯ {input}▌")),
                Line::from(""),
                Line::from("Nhập tên truyện rồi Enter. Esc/q thoát."),
            ])
            .block(Block::default().borders(Borders::ALL).title(" novel "));
            f.render_widget(p, area);
        }

        Screen::Results { items, sel, note } => {
            let mut state = ListState::default();
            state.select(Some(*sel));
            let rows: Vec<ListItem> = items
                .iter()
                .map(|(site_id, st)| {
                    let latest = st.latest_chapter.as_deref().unwrap_or("—");
                    ListItem::new(Line::from(vec![
                        Span::styled(format!("{:<11}", site_id), Style::default().fg(Color::Cyan)),
                        Span::raw(format!(" {:<42} ", truncate(&st.title, 42))),
                        Span::styled(truncate(latest, 24), Style::default().fg(Color::DarkGray)),
                    ]))
                })
                .collect();
            let list = List::new(rows)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!(" Kết quả ({}) — ↑↓ chọn, Enter/1-9 mở, Esc quay lại ", items.len())),
                )
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(3), Constraint::Length(1)])
                .split(area);
            f.render_stateful_widget(list, chunks[0], &mut state);
            let footer = Paragraph::new(if note.is_empty() {
                "Enter mở truyện · số 1-9 mở nhanh · Esc về tìm kiếm · q thoát".to_string()
            } else {
                note.clone()
            });
            f.render_widget(footer, chunks[1]);
        }

        Screen::LoadingStory { story, .. } => {
            let p = Paragraph::new(format!(
                "\n\n  {} Đang tải danh sách chương của\n\n  {}",
                SPINNER[app.frame % SPINNER.len()],
                story.title
            ))
            .block(Block::default().borders(Borders::ALL).title(" novel "))
            .wrap(Wrap { trim: true });
            f.render_widget(p, area);
        }

        Screen::Reader { site: _, story, chapters, sel, content, content_loading, scroll, .. } => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(28), Constraint::Percentage(72)])
                .split(area);

            let header = Paragraph::new(Line::from(vec![
                Span::styled(story.title.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!("  —  {}/{} chương", chapters.len(), chapters.len())),
            ]))
            .block(Block::default().borders(Borders::BOTTOM));
            f.render_widget(header, Rect { height: 1, ..cols[0] });

            let mut state = ListState::default();
            state.select(Some(*sel));
            let items: Vec<ListItem> = chapters
                .iter()
                .map(|c| ListItem::new(Line::from(c.title.clone())))
                .collect();
            let list = List::new(items)
                .block(Block::default().title("Chương").borders(Borders::ALL))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
            f.render_stateful_widget(list, Rect { y: cols[0].y + 1, ..cols[0] }, &mut state);

            let title_area = Rect { height: 1, ..cols[1] };
            let ch_title = chapters.get(*sel).map(|c| c.title.clone()).unwrap_or_default();
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    ch_title,
                    Style::default().add_modifier(Modifier::BOLD),
                ))),
                title_area,
            );

            let body_area = Rect { y: cols[1].y + 1, height: cols[1].height.saturating_sub(2), ..cols[1] };
            let text = match (content, content_loading) {
                (Some(t), _) => t.clone(),
                (None, true) => format!("{} Đang tải chương...", SPINNER[app.frame % SPINNER.len()]),
                (None, false) => "—".to_string(),
            };
            let p = Paragraph::new(text)
                .block(Block::default().borders(Borders::ALL))
                .wrap(Wrap { trim: true })
                .scroll((*scroll, 0));
            f.render_widget(p, body_area);

            let footer = Paragraph::new("↑↓: chương | j/k: cuộn | PgUp/PgDn: trang | 1-9: nhảy | r/Enter: tải lại | Esc/b: quay lại | q: thoát");
            f.render_widget(footer, Rect { y: area.bottom().saturating_sub(1), height: 1, ..area });
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}
