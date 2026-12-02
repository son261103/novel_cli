use std::io;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;

use crate::site::{Chapter, Site, Story};

/// Màn hình đọc truyện: trái = danh sách chương, phải = nội dung.
pub fn run(site: &dyn Site, story: &Story, chapters: &[Chapter]) -> Result<()> {
    let mut terminal = ratatui::init();
    // panic cũng phải restore terminal (tắt raw mode, thoát alt screen)
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reader(&mut terminal, site, story, chapters)
    }));
    ratatui::restore();
    match res {
        Ok(r) => r,
        Err(p) => std::panic::resume_unwind(p),
    }
}

fn reader(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    site: &dyn Site,
    story: &Story,
    chapters: &[Chapter],
) -> Result<()> {
    let mut sel = 0usize;
    let mut list_state = ListState::default();
    list_state.select(Some(sel));
    let mut content: Option<String> = None;
    let mut scroll: u16 = 0;
    let mut quit = false;

    while !quit {
        // vẽ
        terminal.draw(|f| {
            let area = f.area();
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(30), Constraint::Percentage(70)])
                .split(area);

            // header
            let header = Paragraph::new(Line::from(vec![
                Span::styled(story.title.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!("  —  {}/{} chương", chapters.len(), chapters.len())),
            ]))
            .block(Block::default().borders(Borders::BOTTOM));
            let header_area = Rect { height: 1, ..cols[0] };
            f.render_widget(header, header_area);

            let list_area = Rect { y: cols[0].y + 1, ..cols[0] };
            let items: Vec<ListItem> = chapters
                .iter()
                .map(|c| ListItem::new(Line::from(c.title.clone())))
                .collect();
            let list = List::new(items)
                .block(Block::default().title("Chương").borders(Borders::ALL))
                .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD));
            f.render_stateful_widget(list, list_area, &mut list_state);

            // content pane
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

            let text = content.clone().unwrap_or_else(|| {
                "Đang tải... (hoặc nhấn Enter để tải chương này)".to_string()
            });
            let p = Paragraph::new(text)
                .block(Block::default().borders(Borders::ALL))
                .wrap(Wrap { trim: true })
                .scroll((scroll, 0));
            f.render_widget(p, body_area);

            // footer
            let footer = Paragraph::new("↑↓: chương | j/k: cuộn | PgUp/PgDn: trang | Enter: tải lại | q: thoát");
            f.render_widget(footer, Rect { y: area.bottom().saturating_sub(1), height: 1, ..area });
        })?;

        // sự kiện
        if event::poll(std::time::Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => quit = true,
                    // Up/Down: đổi chương trong list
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
                    // j/k/u/d, PgUp/PgDn, Ctrl+u/d: cuộn nội dung
                    KeyCode::Char('k') | KeyCode::Char('u') => {
                        scroll = scroll.saturating_sub(3);
                    }
                    KeyCode::Char('j') | KeyCode::Char('d') => {
                        scroll = scroll.saturating_add(3);
                    }
                    KeyCode::PageUp => scroll = scroll.saturating_sub(20),
                    KeyCode::PageDown => scroll = scroll.saturating_add(20),
                    KeyCode::Enter => {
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

        // tự tải chương đang chọn khi chưa có content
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
