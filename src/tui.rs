use std::io;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;

use crate::site::{find_site, registry, Chapter, Site, Story};

type SiteStory = (&'static str, Story);

enum Screen {
    /// màn hình tìm kiếm
    Search { input: String },
    /// danh sách kết quả search
    Results { items: Vec<SiteStory>, sel: usize, note: String },
    /// đang tải chapters của truyện đã chọn
    Loading { site: Box<dyn Site>, story: Story, back: Vec<SiteStory> },
    /// màn hình đọc
    Reader {
        site: Box<dyn Site>,
        story: Story,
        chapters: Vec<Chapter>,
        sel: usize,
        content: Option<String>,
        scroll: u16,
        back: Vec<SiteStory>,
    },
}

/// `novel` không tham số → TUI tương tác: search → chọn truyện → đọc.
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
    let mut screen = Screen::Search { input: String::new() };
    let mut quit = false;

    while !quit {
        terminal.draw(|f| draw(f, &screen))?;

        if !event::poll(std::time::Duration::from_millis(100))? {
            continue;
        }
        let Event::Key(key) = event::read()? else { continue };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        // Ctrl+C: thoát ở mọi màn hình
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            break;
        }

        // move screen ra khỏi biến để match by value (transition = gán Screen mới)
        let current = std::mem::replace(&mut screen, Screen::Search { input: String::new() });
        screen = match current {
            Screen::Search { mut input } => match key.code {
                KeyCode::Char('q') | KeyCode::Esc => {
                    quit = true;
                    Screen::Search { input }
                }
                KeyCode::Enter => {
                    let q = input.trim().to_string();
                    if q.is_empty() {
                        Screen::Search { input }
                    } else {
                        let items = search_all(&q);
                        if items.is_empty() {
                            Screen::Search { input: format!("{q}  (không có kết quả — thử từ khác)") }
                        } else {
                            Screen::Results { items, sel: 0, note: String::new() }
                        }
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

            Screen::Results { mut items, mut sel, mut note } => match key.code {
                KeyCode::Char('q') => {
                    quit = true;
                    Screen::Results { items, sel, note }
                }
                KeyCode::Esc => Screen::Search { input: String::new() },
                KeyCode::Up => {
                    sel = sel.saturating_sub(1);
                    Screen::Results { items, sel, note }
                }
                KeyCode::Down => {
                    sel = (sel + 1).min(items.len().saturating_sub(1));
                    Screen::Results { items, sel, note }
                }
                KeyCode::Enter => open_result(&mut items, sel, &mut note),
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    let n = c.to_digit(10).unwrap() as usize;
                    if n >= 1 && n <= items.len() {
                        open_result(&mut items, n - 1, &mut note)
                    } else {
                        Screen::Results { items, sel, note }
                    }
                }
                _ => Screen::Results { items, sel, note },
            },

            Screen::Loading { site, story, back } => {
                // fetch chạy ngay sau transition (post-match), ở đây chỉ xử lý hủy
                if key.code == KeyCode::Char('q') || key.code == KeyCode::Esc {
                    Screen::Results { items: back, sel: 0, note: String::new() }
                } else {
                    Screen::Loading { site, story, back }
                }
            }

            Screen::Reader { site, story, chapters, mut sel, mut content, mut scroll, back } => {
                match key.code {
                    KeyCode::Char('q') => {
                        quit = true;
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    KeyCode::Esc | KeyCode::Char('b') => Screen::Results {
                        items: back,
                        sel: 0,
                        note: story.title.clone(),
                    },
                    KeyCode::Up => {
                        if sel > 0 {
                            sel -= 1;
                            content = None;
                            scroll = 0;
                        }
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    KeyCode::Down => {
                        if sel + 1 < chapters.len() {
                            sel += 1;
                            content = None;
                            scroll = 0;
                        }
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    KeyCode::Char('k') | KeyCode::Char('u') => {
                        scroll = scroll.saturating_sub(3);
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    KeyCode::Char('j') | KeyCode::Char('d') => {
                        scroll = scroll.saturating_add(3);
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    KeyCode::PageUp => {
                        scroll = scroll.saturating_sub(20);
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    KeyCode::PageDown => {
                        scroll = scroll.saturating_add(20);
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    KeyCode::Char('r') | KeyCode::Enter => {
                        content = None;
                        Screen::Reader { site, story, chapters, sel, content, scroll, back }
                    }
                    _ => Screen::Reader { site, story, chapters, sel, content, scroll, back },
                }
            }
        };

        // Loading: fetch chapters NGAY sau transition (không chờ phím)
        if matches!(screen, Screen::Loading { .. }) {
            let cur = std::mem::replace(&mut screen, Screen::Search { input: String::new() });
            if let Screen::Loading { site, story, back } = cur {
                screen = match site.chapters(&story) {
                    Ok(chapters) => Screen::Reader {
                        sel: 0,
                        content: None,
                        scroll: 0,
                        site: site.clone_site(),
                        story,
                        chapters,
                        back,
                    },
                    Err(e) => Screen::Results {
                        items: back,
                        sel: 0,
                        note: format!("Lỗi tải chương: {e}"),
                    },
                };
            }
        }

        // Reader: tự tải nội dung chương đang chọn
        if let Screen::Reader { site, chapters, sel, content, .. } = &mut screen {
            if content.is_none() {
                if let Some(ch) = chapters.get(*sel) {
                    *content = Some(
                        site.chapter_text(ch).unwrap_or_else(|e| format!("Lỗi tải chương: {e}")),
                    );
                }
            }
        }
    }
    Ok(())
}

fn open_result(items: &mut Vec<SiteStory>, idx: usize, note: &mut String) -> Screen {
    let items_clone = std::mem::take(items);
    let (site_id, story) = items_clone[idx].clone();
    match find_site(site_id) {
        Ok(site) => Screen::Loading { site, story, back: items_clone },
        Err(e) => {
            *note = format!("Lỗi: {e}");
            Screen::Results { items: items_clone, sel: idx, note: std::mem::take(note) }
        }
    }
}

fn search_all(query: &str) -> Vec<SiteStory> {
    let mut out = Vec::new();
    for s in registry() {
        if let Ok(v) = s.search(query) {
            for st in v {
                out.push((s.id(), st));
            }
        }
    }
    out
}

fn draw(f: &mut ratatui::Frame, screen: &Screen) {
    let area = f.area();
    match screen {
        Screen::Search { input } => {
            let p = Paragraph::new(vec![
                Line::from(""),
                Line::from("🔍 TÌM TRUYỆN"),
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
        Screen::Loading { story, .. } => {
            let p = Paragraph::new(format!("\n\n  Đang tải danh sách chương của\n\n  {}", story.title))
                .block(Block::default().borders(Borders::ALL).title(" novel "))
                .wrap(Wrap { trim: true });
            f.render_widget(p, area);
        }
        Screen::Reader { site: _, story, chapters, sel, content, scroll, .. } => {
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
            let text = content.clone().unwrap_or_else(|| "Đang tải chương...".to_string());
            let p = Paragraph::new(text)
                .block(Block::default().borders(Borders::ALL))
                .wrap(Wrap { trim: true })
                .scroll((*scroll, 0));
            f.render_widget(p, body_area);

            let footer = Paragraph::new("↑↓: chương | j/k: cuộn | PgUp/PgDn: trang | r/Enter: tải lại | Esc/b: kết quả | q: thoát");
            f.render_widget(footer, Rect { y: area.bottom().saturating_sub(1), height: 1, ..area });
        }
    }
}

/// `novel tui <slug>` — nhảy thẳng vào màn hình đọc.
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
    let mut sel = 0usize;
    let mut list_state = ListState::default();
    list_state.select(Some(sel));
    let mut content: Option<String> = None;
    let mut scroll: u16 = 0;
    let mut quit = false;

    while !quit {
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

            let text = content.clone().unwrap_or_else(|| "Đang tải...".to_string());
            let p = Paragraph::new(text)
                .block(Block::default().borders(Borders::ALL))
                .wrap(Wrap { trim: true })
                .scroll((scroll, 0));
            f.render_widget(p, body_area);

            let footer = Paragraph::new("↑↓: chương | j/k: cuộn | PgUp/PgDn: trang | Enter/r: tải lại | q: thoát");
            f.render_widget(footer, Rect { y: area.bottom().saturating_sub(1), height: 1, ..area });
        })?;

        if event::poll(std::time::Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => quit = true,
                    KeyCode::Up => {
                        if sel > 0 {
                            sel -= 1;
                            list_state.select(Some(sel));
                            content = None;
                            scroll = 0;
                        }
                    }
                    KeyCode::Down => {
                        if sel + 1 < chapters.len() {
                            sel += 1;
                            list_state.select(Some(sel));
                            content = None;
                            scroll = 0;
                        }
                    }
                    KeyCode::Char('k') | KeyCode::Char('u') => scroll = scroll.saturating_sub(3),
                    KeyCode::Char('j') | KeyCode::Char('d') => scroll = scroll.saturating_add(3),
                    KeyCode::PageUp => scroll = scroll.saturating_sub(20),
                    KeyCode::PageDown => scroll = scroll.saturating_add(20),
                    KeyCode::Enter | KeyCode::Char('r') => {
                        if let Some(ch) = chapters.get(sel) {
                            content = Some(
                                site.chapter_text(ch)
                                    .unwrap_or_else(|e| format!("Lỗi tải chương: {e}")),
                            );
                            scroll = 0;
                        }
                    }
                    _ => {}
                }
            }
        }

        if content.is_none() {
            if let Some(ch) = chapters.get(sel) {
                content = Some(
                    site.chapter_text(ch).unwrap_or_else(|e| format!("Lỗi tải chương: {e}")),
                );
            }
        }
    }
    Ok(())
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}
