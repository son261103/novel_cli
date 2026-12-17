mod http;
mod history;
mod site;
mod sites;
mod tui;
mod update;

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use anstream::{eprint, eprintln, print, println};
use anstyle::{AnsiColor, Color, Style};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use site::{Chapter, Site, Story, StoryKind};

const C_TITLE: Style = Style::new()
    .bold()
    .fg_color(Some(Color::Ansi(AnsiColor::Cyan)));
const C_LABEL: Style = Style::new()
    .bold()
    .fg_color(Some(Color::Ansi(AnsiColor::Yellow)));
const C_DIM: Style = Style::new().dimmed();
const C_OK: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Green)));
const C_ERR: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Red)));
const C_CHAP: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Magenta)));

#[derive(Parser)]
#[command(name = "novel", version, about = "📖 CLI đọc truyện chữ & truyện tranh đa nguồn")]
struct Cli {
    /// site id (xem `novel sites`). Bỏ trống = tìm trên tất cả site.
    #[arg(long, global = true)]
    site: Option<String>,

    /// override domain site thủ công, vd: --domain https://truyenfull.xxx
    /// (tương đương env NOVEL_TRUYENFULL_BASE; dùng khi site đổi domain lạ)
    #[arg(long, global = true)]
    domain: Option<String>,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Tìm truyện
    Search {
        query: String,
        /// Giới hạn số truyện in ra; bỏ trống = hiện tất cả kết quả.
        #[arg(short, long)]
        limit: Option<usize>,
    },
    /// Xem thông tin truyện
    Info { story: String },
    /// Liệt kê chương
    Chapters { story: String },
    /// Đọc 1 chương ra stdout
    Read {
        story: String,
        /// số chương (1-based) hoặc "last"/"mới"
        chapter: String,
    },
    /// Tải toàn bộ truyện ra file .txt
    Download {
        story: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Mở TUI đọc truyện
    Tui { story: String },
    /// Liệt kê site hỗ trợ
    Sites,
    /// Kiểm tra và cài phiên bản mới nhất từ GitHub Releases
    Update {
        /// Chỉ kiểm tra phiên bản, không tải hoặc thay chương trình
        #[arg(long)]
        check: bool,
        /// Cập nhật không cần hỏi xác nhận
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(d) = &cli.domain {
        if d.contains("truyenqq") {
            sites::truyenqq::set_base_override(d);
        } else {
            sites::truyenfull::set_base_override(d);
        }
    }
    let Some(cmd) = cli.cmd else {
        // `novel` không tham số → TUI tương tác luôn
        return tui::run_interactive();
    };
    match cmd {
        Cmd::Update { check, yes } => update::run(check, yes)?,
        Cmd::Sites => {
            println!("{}", paint(C_LABEL, "Sites hỗ trợ:"));
            for s in site::registry() {
                println!(
                    "  {}  {} {}",
                    paint(C_CHAP, format!("{:<12}", s.id())),
                    s.display_name(),
                    paint(C_DIM, format!("[{}]", s.kind().label()))
                );
            }
        }
        Cmd::Search { query, limit } => {
            let results = run_search_all(&cli.site, &query)?;
            if results.is_empty() {
                println!("{} không tìm thấy truyện nào.", paint(C_DIM, "😶"));
                return Ok(());
            }
            println!(
                "{} {}{}",
                paint(C_DIM, "Kết quả:"),
                paint(C_OK, results.len()),
                paint(C_DIM, " truyện")
            );
            let max = limit.unwrap_or(usize::MAX);
            let mut n = 0;
            for (s, r) in results {
                if n >= max {
                    break;
                }
                n += 1;
                let author = r.author.as_deref().unwrap_or("—");
                let latest = r.latest_chapter.as_deref().unwrap_or("—");
                println!(
                    "  {} {} {} {} {}",
                    paint(C_CHAP, format!("{:<12}", s.id())),
                    r.title,
                    paint(C_DIM, "·"),
                    author,
                    paint(C_DIM, format!("mới: {latest}"))
                );
            }
            println!("{} {n}", paint(C_DIM, "Đã hiện:"));
            println!(
                "{}",
                paint(C_DIM, "Dùng: novel info <slug> | novel tui <slug>")
            );
        }
        Cmd::Info { story } => {
            let (s, st) = pick_story(&cli.site, &story)?;
            print_story_info(s.as_ref(), &st);
        }
        Cmd::Chapters { story } => {
            let (s, st) = pick_story(&cli.site, &story)?;
            let chapters = s.chapters(&st)?;
            println!(
                "{} {} — {} chương",
                paint(C_TITLE, &st.title),
                paint(C_DIM, format!("({})", s.id())),
                chapters.len()
            );
            for c in &chapters {
                println!(
                    "  {} {:<4} {}",
                    paint(C_DIM, "·"),
                    paint(C_CHAP, format!("{:>3}.", c.index)),
                    c.title
                );
            }
        }
        Cmd::Read { story, chapter } => {
            let (s, st) = pick_story(&cli.site, &story)?;
            let chapters = s.chapters(&st)?;
            let ch = pick_chapter(&chapters, &chapter)?;
            if s.kind() == StoryKind::Comic {
                // Truyện tranh: CLI thường chỉ liệt kê URL ảnh; đọc ảnh dùng TUI.
                let images = s.chapter_images(&ch)?;
                println!(
                    "{}\n{} {}\n",
                    paint(C_TITLE, &st.title),
                    paint(C_CHAP, &ch.title),
                    paint(C_DIM, format!("— {} (tranh)", s.id()))
                );
                for (i, u) in images.iter().enumerate() {
                    println!("  {:>3}. {}", i + 1, u);
                }
                println!(
                    "\n{}",
                    paint(C_DIM, format!("Đọc bằng ảnh trong TUI: novel tui {}", st.slug))
                );
                return Ok(());
            }
            let text = s.chapter_text(&ch)?;
            println!(
                "{}\n{} {}\n",
                paint(C_TITLE, &st.title),
                paint(C_CHAP, &ch.title),
                paint(C_DIM, format!("— {}", s.id()))
            );
            print_wrapped(&text);
        }
        Cmd::Download { story, out } => {
            let (s, st) = pick_story(&cli.site, &story)?;
            if s.kind() == StoryKind::Comic {
                anyhow::bail!(
                    "truyện tranh không tải dạng .txt — đọc bằng ảnh trong TUI: novel tui {}",
                    st.slug
                );
            }
            let chapters = s.chapters(&st)?;
            let path = out.unwrap_or_else(|| {
                dirs::data_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("novel_cli")
                    .join("novels")
                    .join(format!("{}.txt", st.slug))
            });
            if let Some(p) = path.parent() {
                std::fs::create_dir_all(p)?;
            }
            let mut file = std::fs::File::create(&path)?;
            writeln!(file, "{}\n{}\n", st.title, st.url)?;
            for (i, ch) in chapters.iter().enumerate() {
                eprint!(
                    "{} {:>3}/{} {} ... ",
                    paint(C_DIM, "▸"),
                    i + 1,
                    chapters.len(),
                    ch.title
                );
                io::stderr().flush()?;
                match s.chapter_text(ch) {
                    Ok(t) => {
                        writeln!(file, "\n\n{}\n\n{}\n", ch.title, t)?;
                        eprintln!("{}", paint(C_OK, "✓"));
                    }
                    Err(e) => eprintln!("{} {e}", paint(C_ERR, "✗")),
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            println!("{} {}", paint(C_OK, "Đã lưu:"), path.display());
        }
        Cmd::Tui { story } => {
            let (s, st) = pick_story(&cli.site, &story)?;
            let chapters = s.chapters(&st)?;
            tui::run(s.as_ref(), &st, &chapters)?;
        }
    }
    Ok(())
}

fn paint(style: anstyle::Style, text: impl std::fmt::Display) -> String {
    format!("{}{}{}", style.render(), text, style.render_reset())
}

fn print_story_info(s: &dyn Site, st: &Story) {
    println!("{}", paint(C_TITLE, &st.title));
    println!("  {} {}", paint(C_LABEL, "site:"), paint(C_DIM, s.id()));
    println!("  {} {}", paint(C_LABEL, "slug:"), st.slug);
    println!("  {} {}", paint(C_LABEL, "url: "), paint(C_DIM, &st.url));
    if let Some(a) = &st.author {
        println!("  {} {}", paint(C_LABEL, "tác giả:"), a);
    }
    if let Some(status) = &st.status {
        println!("  {} {}", paint(C_LABEL, "tình trạng:"), status);
    }
    if !st.genres.is_empty() {
        println!("  {} {}", paint(C_LABEL, "thể loại:"), st.genres.join(", "));
    }
    if let Some(cover) = &st.cover {
        println!("  {} {}", paint(C_LABEL, "ảnh bìa:"), cover);
    }
    if let Some(d) = &st.description {
        // Mô tả của site tranh chứa đoạn SEO rất dài — cắt bớt khi in ra terminal.
        let short: String = if d.chars().count() > 600 {
            format!("{}…", d.chars().take(600).collect::<String>())
        } else {
            d.clone()
        };
        println!("  {} {}", paint(C_LABEL, "tóm tắt:"), short);
    }
}

/// Search trên site chỉ định hoặc tất cả site, trả về (site, story).
fn run_search_all(site_opt: &Option<String>, query: &str) -> Result<Vec<(Box<dyn Site>, Story)>> {
    run_search_impl(site_opt, query, true)
}

fn run_search_impl(
    site_opt: &Option<String>,
    query: &str,
    all_pages: bool,
) -> Result<Vec<(Box<dyn Site>, Story)>> {
    let mut out = Vec::new();
    if let Some(id) = site_opt {
        let s = site::find_site(id)?;
        let stories = if all_pages {
            s.search_all(query)?
        } else {
            s.search(query)?
        };
        for st in stories {
            out.push((s.clone_site(), st));
        }
    } else {
        for s in site::registry() {
            let result = if all_pages {
                s.search_all(query)
            } else {
                s.search(query)
            };
            match result {
                Ok(v) => {
                    for st in v {
                        out.push((s.clone_site(), st));
                    }
                }
                Err(e) => eprintln!("{} {}: {e}", paint(C_ERR, "[!"), s.id()),
            }
        }
    }
    Ok(out)
}

/// Tìm site theo input rồi trả (site, story). Nhiều site khớp → hỏi user.
fn pick_story(site_opt: &Option<String>, input: &str) -> Result<(Box<dyn Site>, Story)> {
    let mut matches: Vec<(Box<dyn Site>, Story)> = Vec::new();
    if let Some(id) = site_opt {
        let s = site::find_site(id)?;
        let st = s.story(input)?;
        matches.push((s, st));
    } else {
        for s in site::registry() {
            match s.story(input) {
                Ok(st) => matches.push((s.clone_site(), st)),
                Err(_) => {}
            }
        }
        // không site nào resolve trực tiếp → coi input là từ khóa search
        if matches.is_empty() {
            let results = run_search_all(site_opt, input)?;
            if results.is_empty() {
                anyhow::bail!("không tìm thấy truyện '{input}' trên site nào");
            }
            matches = results;
        }
    }

    match matches.len() {
        0 => anyhow::bail!("không tìm thấy truyện '{input}'"),
        1 => Ok(matches.pop().unwrap()),
        _ => {
            println!("{}", paint(C_LABEL, "Nhiều kết quả — chọn số:"));
            for (i, (s, st)) in matches.iter().enumerate() {
                println!(
                    "  {} {:<2} {:<12} {}",
                    paint(C_DIM, " "),
                    paint(C_CHAP, format!("{}.", i + 1)),
                    s.id(),
                    st.title
                );
            }
            if !std::io::stdin().is_terminal() {
                anyhow::bail!(
                    "nhiều truyện khớp '{}' — chạy trong terminal tương tác hoặc dùng `novel search \"{}\"` rồi `--site <id> <slug>`",
                    input,
                    input
                );
            }
            print!(
                "{} ",
                paint(C_LABEL, &format!("Chọn [1-{}]:", matches.len()))
            );
            io::stdout().flush()?;
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            let n: usize = line.trim().parse().unwrap_or(1);
            let idx = n.saturating_sub(1).min(matches.len() - 1);
            Ok(matches.swap_remove(idx))
        }
    }
}

fn pick_chapter(chapters: &[Chapter], arg: &str) -> Result<Chapter> {
    if arg.eq_ignore_ascii_case("last") || arg == "mới" || arg == "mới nhất" {
        return chapters.last().cloned().context("danh sách chương rỗng");
    }
    let n: usize = arg.parse().context("chapter phải là số hoặc 'last'")?;
    chapters
        .iter()
        .find(|c| c.index == n)
        .cloned()
        .with_context(|| format!("không có chương {n} (truyện có {} chương)", chapters.len()))
}

/// Wrap dài hơn bề rộng terminal nhưng GIỮ mọi dòng xuống dòng + dòng trống của bản gốc.
fn print_wrapped(text: &str) {
    let width = crossterm::terminal::size()
        .map(|(w, _)| w as usize)
        .unwrap_or(100)
        .max(40);
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for raw_line in normalized.split('\n') {
        if raw_line.trim().is_empty() {
            println!();
            continue;
        }
        let mut line = String::new();
        let mut line_len = 0usize;
        for word in raw_line.split_whitespace() {
            let word_len = word.chars().count();
            if !line.is_empty() && line_len + word_len + 1 > width {
                println!("{line}");
                line.clear();
                line_len = 0;
            }
            if !line.is_empty() {
                line.push(' ');
                line_len += 1;
            }
            line.push_str(word);
            line_len += word_len;
        }
        if !line.is_empty() {
            println!("{line}");
        }
    }
}
