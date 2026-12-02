use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{Context, Result};
use scraper::{Html, Selector};

use crate::http;
use crate::site::{Chapter, Site, Story};

/// truyenfull.live là domain hiện tại; các domain cũ giữ làm dự phòng
/// phòng khi site đổi domain (truyenfull.vn → .com → .live...).
/// Override domain từ CLI `--domain` (set 1 lần lúc khởi động).
static OVERRIDE: OnceLock<String> = OnceLock::new();

pub fn set_base_override(url: &str) {
    let _ = OVERRIDE.set(url.trim().trim_end_matches('/').to_string());
}

/// Base domain resolve MỘT LẦN cho cả process — mọi instance chia sẻ,
/// tránh probe lại 12 domain mỗi lần clone_site/find_site.
static BASE: OnceLock<String> = OnceLock::new();

pub struct TruyenFull;

impl TruyenFull {
    pub fn new() -> Self {
        Self
    }

    fn base(&self) -> Result<&str> {
        if let Some(b) = BASE.get() {
            return Ok(b);
        }
        // override thủ công qua env hoặc --domain:
        //   NOVEL_TRUYENFULL_BASE / NOVEL_TRUYENFULL_URL = https://truyenfull.xxx
        let custom = OVERRIDE
            .get()
            .cloned()
            .or_else(|| std::env::var("NOVEL_TRUYENFULL_BASE").ok())
            .or_else(|| std::env::var("NOVEL_TRUYENFULL_URL").ok())
            .or_else(|| std::env::var("NOVEL_DOMAIN").ok());
        let base = match custom {
            Some(c) if !c.trim().is_empty() => c.trim().trim_end_matches('/').to_string(),
            _ => {
                let dir = dirs::data_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("novel_cli");
                let preferred = dir.join("truyenfull_domain.txt");
                http::resolve_base(self.domains(), MARKERS, &preferred)?
            }
        };
        let _ = BASE.set(base);
        Ok(BASE.get().unwrap())
    }

    fn abs(&self, path_or_url: &str) -> String {
        if path_or_url.starts_with("http") {
            path_or_url.to_string()
        } else {
            format!("{}{}", self.base().unwrap_or(""), path_or_url)
        }
    }

    /// Trích slug từ input: chấp nhận slug trần, URL truyện, hoặc URL chương.
    fn slug_of(input: &str) -> String {
        let trimmed = input.trim().trim_end_matches('/');
        if !trimmed.contains('/') {
            return trimmed.to_string();
        }
        // segment cuối không phải 'chuong-*' → slug; ngược lại lấy segment trước
        let segs: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
        let last = segs.last().copied().unwrap_or("");
        if last.starts_with("chuong") && segs.len() >= 2 {
            segs[segs.len() - 2].to_string()
        } else {
            last.to_string()
        }
    }
}

impl Site for TruyenFull {
    fn id(&self) -> &'static str {
        "truyenfull"
    }
    fn display_name(&self) -> &'static str {
        "Truyện Full"
    }
    fn domains(&self) -> &'static [&'static str] {
        DOMAINS
    }

    fn search(&self, query: &str) -> Result<Vec<Story>> {
        let base = self.base()?.to_string();
        let url = format!("{base}/tim-kiem/?tukhoa={}", urlencoding(query));
        let html = Html::parse_document(&http::get(&url)?);
        Ok(parse_items(&html, &base))
    }

    fn listings(&self) -> Vec<(&'static str, &'static str)> {
        LISTINGS.to_vec()
    }

    fn browse(&self, listing: &str, page: usize) -> Result<Vec<Story>> {
        let base = self.base()?.to_string();
        let url = if page <= 1 {
            format!("{base}/danh-sach/{listing}/")
        } else {
            format!("{base}/danh-sach/{listing}/trang-{page}/")
        };
        let html = Html::parse_document(&http::get(&url)?);
        Ok(parse_items(&html, &base))
    }

    fn story(&self, slug_or_url: &str) -> Result<Story> {
        let slug = Self::slug_of(slug_or_url);
        let base = self.base()?.to_string();
        let url = format!("{base}/{slug}/");
        let html = Html::parse_document(&http::get(&url)?);

        let title = first_text(&html, "h3.title")
            .context("không tìm thấy tiêu đề truyện (sai slug hoặc site đổi layout)?")?;
        let cover = Selector::parse(".books img, .book img").ok().and_then(|sel| {
            html.select(&sel).next().and_then(|e| e.value().attr("src")).map(|s| s.to_string())
        });

        // .info > div: <h3>Nhãn:</h3><a>giá trị</a> — map theo nhãn
        let info_sel = Selector::parse(".info > div").unwrap();
        let mut author = None;
        let mut status = None;
        for row in html.select(&info_sel) {
            let label = row.select(&Selector::parse("h3").unwrap()).next()
                .map(|e| e.text().collect::<String>())
                .unwrap_or_default();
            let value = row.select(&Selector::parse("a").unwrap()).next()
                .map(|e| e.text().collect::<String>().trim().to_string());
            if let Some(v) = value {
                if label.contains("Tác giả") {
                    author = Some(v);
                } else if label.contains("Tình trạng") {
                    status = Some(v);
                }
            }
        }
        let description = first_text(&html, ".desc-text");

        Ok(Story {
            slug,
            url,
            title,
            cover,
            author,
            description,
            status,
            latest_chapter: None,
        })
    }

    fn chapters(&self, story: &Story) -> Result<Vec<Chapter>> {
        let html = Html::parse_document(&http::get(&story.url)?);
        let sel = Selector::parse("ul.list-chapter li a").unwrap();
        let mut out = Vec::new();
        for a in html.select(&sel) {
            let href = a.value().attr("href").unwrap_or("");
            if href.is_empty() {
                continue;
            }
            // ưu tiên text link "Chương N: tên"; fallback title attr (bỏ prefix tên truyện)
            let mut title = a.text().collect::<String>();
            title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            if title.is_empty() {
                title = a.value().attr("title").unwrap_or("").trim().to_string();
                if let Some(stripped) = title.strip_prefix(&format!("{} - ", story.title)) {
                    title = stripped.to_string();
                }
            }
            title = dedup_chapter_title(&title);
            out.push(Chapter {
                index: out.len() + 1,
                title,
                url: self.abs(href),
            });
        }
        if out.is_empty() {
            anyhow::bail!("không lấy được danh sách chương");
        }
        Ok(out)
    }

    fn chapter_text(&self, chapter: &Chapter) -> Result<String> {
        let html = Html::parse_document(&http::get(&chapter.url)?);
        let body_sel = Selector::parse("#chapter-c").unwrap();
        let body = html
            .select(&body_sel)
            .next()
            .context("không tìm thấy #chapter-c (site đổi layout)?")?;

        // mỗi <p> là một đoạn; bỏ qua div quảng cáo
        let p_sel = Selector::parse("p").unwrap();
        let mut paras: Vec<String> = Vec::new();
        for p in body.select(&p_sel) {
            let t = p.text().collect::<String>();
            let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
            if !t.is_empty() {
                paras.push(t);
            }
        }
        // fallback: toàn bộ text của #chapter-c nếu không có <p>
        let text = if paras.is_empty() {
            body.text().collect::<Vec<_>>().join(" ")
        } else {
            paras.join("\n\n")
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            anyhow::bail!("chương rỗng");
        }
        Ok(text)
    }
}

const DOMAINS: &[&str] = &[
    // domain sống gần nhất xếp trước; probe song song nên thứ tự chỉ để ưu tiên
    "https://truyenfull.live",
    "https://truyenfull.vn",
    "https://truyenfull.com",
    "https://truyenfull.org",
    "https://truyenfull.vip",
    "https://truyenfull.cc",
    "https://truyenfull.pro",
    "https://truyenfull.one",
    "https://truyenfull.net",
    "https://truyenfull.me",
    "https://truyenfull.site",
    "https://truyenfull.online",
];

/// Marker chứng minh domain đúng là truyenfull gốc (layout cũ),
/// loại clone/redirect sang site khác.
const MARKERS: &[&str] = &[
    "tim-kiem/?tukhoa=",
    "ajax.php?type=",
    "list-chapter",
];

fn first_text(html: &Html, sel: &str) -> Option<String> {
    let s = Selector::parse(sel).ok()?;
    html.select(&s)
        .next()
        .map(|e| e.text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty())
}

/// percent-encode tối thiểu cho query tiếng Việt
fn urlencoding(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// "Chương 12: Chương 12" → "Chương 12" (site đôi khi lặp tên chương)
fn dedup_chapter_title(title: &str) -> String {
    if let Some((head, tail)) = title.split_once(": ") {
        if head == tail {
            return head.to_string();
        }
    }
    title.to_string()
}

/// Parse các item `div.row[itemtype]` (dùng chung cho search & browse).
fn parse_items(html: &Html, base: &str) -> Vec<Story> {
    let item_sel = Selector::parse("div.row[itemtype]").unwrap();
    let title_sel = Selector::parse(".truyen-title a").unwrap();
    let author_sel = Selector::parse(".author").unwrap();
    let cover_sel = Selector::parse("img.cover").unwrap();
    let chap_sel = Selector::parse("a[href*=\"/chuong\"]").unwrap();

    let mut out = Vec::new();
    for item in html.select(&item_sel) {
        let link = item.select(&title_sel).next();
        let Some(a) = link else { continue };
        let href = a.value().attr("href").unwrap_or("");
        if href.is_empty() || href.contains("/chuong") {
            continue;
        }
        let slug = TruyenFull::slug_of(href);
        let title = a.text().collect::<String>().trim().to_string();
        let title = if title.is_empty() {
            a.value().attr("title").unwrap_or(&slug).to_string()
        } else {
            title
        };
        let author = item
            .select(&author_sel)
            .next()
            .map(|e| e.text().collect::<String>().trim().to_string());
        let cover = item
            .select(&cover_sel)
            .next()
            .and_then(|e| e.value().attr("src"))
            .map(|s| s.to_string());
        // chương mới nhất: link chương cuối trong item
        let latest = item
            .select(&chap_sel)
            .last()
            .map(|e| e.text().collect::<String>().trim().to_string());
        out.push(Story {
            slug: slug.clone(),
            url: format!("{base}/{slug}/"),
            title,
            cover,
            author,
            description: None,
            status: None,
            latest_chapter: latest,
        });
    }
    out
}

/// Chuyên mục browse trên truyenfull.live/danh-sach/...
const LISTINGS: &[(&str, &str)] = &[
    ("truyen-moi", "Mới cập nhật"),
    ("truyen-hot", "Hot"),
    ("truyen-full", "Full"),
    ("tien-hiep-hay", "Tiên Hiệp"),
    ("kiem-hiep-hay", "Kiếm Hiệp"),
    ("ngon-tinh-hay", "Ngôn Tình"),
    ("ngon-tinh-hai", "Ngôn Tình 18+"),
    ("dam-my-hay", "Đam Mỹ"),
    ("dam-my-hai", "Đam Mỹ 18+"),
    ("truyen-teen-hay", "Teen"),
];
