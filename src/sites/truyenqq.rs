use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use scraper::{Html, Selector};

use crate::http;
use crate::site::{Chapter, Site, Story, StoryKind};

/// Truyện tranh lấy từ TruyenQQ — một trong hai trang truyện tranh lớn nhất VN
/// (trang còn lại là NetTruyen nhưng chặn bot rất gắt nên không dùng được).
/// Domain hiện tại là truyenqqko.com; các domain cũ giữ làm dự phòng.
/// Override domain từ CLI `--domain` / env `NOVEL_TRUYENQQ_BASE`.
static OVERRIDE: OnceLock<String> = OnceLock::new();

pub fn set_base_override(url: &str) {
    let _ = OVERRIDE.set(url.trim().trim_end_matches('/').to_string());
}

/// Base domain resolve MỘT LẦN cho cả process (giống hệt cơ chế truyenfull).
static BASE: OnceLock<String> = OnceLock::new();
/// HTML `/doc-truyen` tải lúc mồi cookie, dùng luôn để suy ra thể loại.
static DOC_HTML: OnceLock<String> = OnceLock::new();
/// Session cookie mồi từ `/doc-truyen`, gửi thủ công bằng header Cookie
/// (jar tích hợp của ureq không gửi lại cookie này cho trang tìm kiếm).
static COOKIE: Mutex<String> = Mutex::new(String::new());

const DOMAINS: &[&str] = &[
    "https://truyenqqko.com",
    "https://truyenqqq.com",
    "https://truyenqqgo.com",
    "https://truyenqqno.com",
    "https://truyenqq.com",
];

/// Marker chứng minh domain đúng TruyenQQ (trang chủ landing chứa cả hai).
const MARKERS: &[&str] = &["tim-kiem?q=", "/truyen-tranh/"];

const NOT_FOUND_MARKER: &str = "Trang không tồn tại";

pub struct TruyenQQ;

impl TruyenQQ {
    pub fn new() -> Self {
        Self
    }

    fn base(&self) -> Result<&str> {
        if let Some(b) = BASE.get() {
            return Ok(b);
        }
        let custom = OVERRIDE
            .get()
            .cloned()
            .or_else(|| std::env::var("NOVEL_TRUYENQQ_BASE").ok())
            .or_else(|| std::env::var("NOVEL_TRUYENQQ_URL").ok());
        let base = match custom {
            Some(c) if !c.trim().is_empty() => c.trim().trim_end_matches('/').to_string(),
            _ => {
                let dir = dirs::data_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("novel_cli");
                let preferred = dir.join("truyenqq_domain.txt");
                http::resolve_base_with_body(self.domains(), MARKERS, &preferred)?.0
            }
        };
        // Bootstrap session cookie + HTML trang danh sách (dùng lại cho listings()).
        self.bootstrap_cookie(&base);
        let _ = BASE.set(base);
        Ok(BASE.get().unwrap())
    }

    /// GET `/doc-truyen` một lần để mồi session cookie (trang tìm kiếm trả
    /// body rỗng nếu chưa có cookie), đồng thời giữ lại HTML này để
    /// `listings()` suy ra thể loại.
    fn bootstrap_cookie(&self, base: &str) {
        let url = format!("{}/doc-truyen", base.trim_end_matches('/'));
        if let Ok((body, cookies)) = http::get_with_cookies(&url, None) {
            let _ = DOC_HTML.set(body);
            if let Ok(mut slot) = COOKIE.lock() {
                *slot = cookies;
            }
        }
    }

    fn cookie_header(&self) -> Option<String> {
        COOKIE
            .lock()
            .ok()
            .map(|s| s.clone())
            .filter(|c| !c.is_empty())
    }

    /// GET một trang kèm session cookie; nếu body rỗng (thường do thiếu/hết
    /// hạn cookie, hay gặp ở trang tìm kiếm) thì mồi lại cookie rồi thử lại.
    fn get(&self, url: &str) -> Result<String> {
        let (body, _) = http::get_with_cookies(url, self.cookie_header().as_deref())?;
        if !body.trim().is_empty() {
            return Ok(body);
        }
        if let Ok(base) = self.base() {
            let base = base.to_string();
            self.bootstrap_cookie(&base);
        }
        Ok(http::get_with_cookies(url, self.cookie_header().as_deref())?.0)
    }

    fn abs(&self, path_or_url: &str) -> String {
        if path_or_url.starts_with("http") {
            path_or_url.to_string()
        } else if let Some(b) = BASE.get() {
            if path_or_url.starts_with('/') {
                format!("{b}{path_or_url}")
            } else {
                format!("{b}/{path_or_url}")
            }
        } else {
            path_or_url.to_string()
        }
    }

    /// Slug truyện từ input: slug trần `hoa-son-tai-khoi-11376`, URL truyện,
    /// hoặc URL chương (…-chap-12) đều được.
    fn slug_of(input: &str) -> String {
        let input = input.trim().split('#').next().unwrap_or("");
        let input = input.split('?').next().unwrap_or("");
        let segments: Vec<&str> = input
            .trim_end_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        // URL dạng /truyen-tranh/<slug>[/...] → lấy segment ngay sau "truyen-tranh"
        if let Some(pos) = segments.iter().position(|s| *s == "truyen-tranh") {
            if let Some(seg) = segments.get(pos + 1) {
                return strip_chap_suffix(seg);
            }
        }
        segments
            .last()
            .map(|s| strip_chap_suffix(s))
            .unwrap_or_default()
    }

    fn story_url(&self, base: &str, slug: &str) -> String {
        format!("{}/truyen-tranh/{slug}", base.trim_end_matches('/'))
    }

    fn search_page(&self, query: &str, page: usize) -> Result<(Vec<Story>, usize)> {
        let base = self.base()?.to_string();
        let page = page.max(1);
        let url = if page <= 1 {
            format!("{base}/tim-kiem?q={}", urlencoding(query))
        } else {
            format!("{base}/tim-kiem/trang-{page}?q={}", urlencoding(query))
        };
        let body = self.get(&url)?;
        let html = Html::parse_document(&body);
        if body.contains(NOT_FOUND_MARKER) {
            return Ok((vec![], 1));
        }
        let stories = parse_items(&html, &base);
        let total = total_pages(&html).max(1);
        Ok((stories, total))
    }
}

impl Site for TruyenQQ {
    fn id(&self) -> &'static str {
        "truyenqq"
    }
    fn display_name(&self) -> &'static str {
        "Truyện QQ (tranh)"
    }
    fn kind(&self) -> StoryKind {
        StoryKind::Comic
    }
    fn domains(&self) -> &'static [&'static str] {
        DOMAINS
    }

    fn search(&self, query: &str) -> Result<Vec<Story>> {
        Ok(self.search_page(query, 1)?.0)
    }

    fn search_page_with_total(&self, query: &str, page: usize) -> Result<(Vec<Story>, usize)> {
        self.search_page(query, page.max(1))
    }

    fn search_all(&self, query: &str) -> Result<Vec<Story>> {
        let (mut out, total) = self.search_page(query, 1)?;
        let mut seen: HashSet<String> = out.iter().map(|s| s.slug.clone()).collect();
        for page in 2..=total.min(20) {
            match self.search_page(query, page) {
                Ok((stories, _)) => {
                    let before = out.len();
                    for st in stories {
                        if seen.insert(st.slug.clone()) {
                            out.push(st);
                        }
                    }
                    if out.len() == before {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        Ok(out)
    }

    fn listings(&self) -> Vec<(String, String)> {
        static CACHE: OnceLock<Vec<(String, String)>> = OnceLock::new();
        if let Some(c) = CACHE.get() {
            return c.clone();
        }
        let mut out: Vec<(String, String)> = vec![
            ("truyen-moi-cap-nhat".into(), "Mới cập nhật".into()),
            ("top-tuan".into(), "Top tuần".into()),
            ("top-thang".into(), "Top tháng".into()),
            ("top-ngay".into(), "Top ngày".into()),
            ("truyen-hoan-thanh".into(), "Hoàn thành".into()),
        ];
        // Thể loại suy trực tiếp từ menu trên /doc-truyen, không hardcode.
        let body = match DOC_HTML.get() {
            Some(b) => Some(b.clone()),
            None => self.base().ok().and_then(|b| {
                let url = format!("{}/doc-truyen", b.trim_end_matches('/'));
                self.get(&url).ok()
            }),
        };
        if let Some(body) = body {
            let html = Html::parse_document(&body);
            let mut seen: HashSet<String> = out.iter().map(|(id, _)| id.clone()).collect();
            for (id, label) in parse_genre_listings(&html) {
                if seen.insert(id.clone()) {
                    out.push((id, label));
                }
            }
        }
        let _ = CACHE.set(out.clone());
        out
    }

    fn browse(&self, listing: &str, page: usize) -> Result<Vec<Story>> {
        Ok(self.browse_with_total(listing, page)?.0)
    }

    fn browse_with_total(&self, listing: &str, page: usize) -> Result<(Vec<Story>, usize)> {
        let base = self.base()?.to_string();
        let page = page.max(1);
        let url = listing_url(&base, listing, page);
        let body = self.get(&url)?;
        let html = Html::parse_document(&body);
        if body.contains(NOT_FOUND_MARKER) {
            return Ok((vec![], page.saturating_sub(1).max(1)));
        }
        let stories = parse_items(&html, &base);
        let total = total_pages(&html).max(1);
        Ok((stories, total))
    }

    fn story(&self, slug_or_url: &str) -> Result<Story> {
        let slug = Self::slug_of(slug_or_url);
        if slug.is_empty() {
            anyhow::bail!("không xác định được truyện từ '{slug_or_url}'");
        }
        let base = self.base()?.to_string();
        let url = self.story_url(&base, &slug);
        let body = self.get(&url)?;
        if body.contains(NOT_FOUND_MARKER) {
            anyhow::bail!("không tìm thấy truyện tranh '{slug}' trên TruyenQQ");
        }
        let html = Html::parse_document(&body);
        parse_story_page(&html, &base, slug, url, &|p| self.abs(p))
    }

    fn chapters(&self, story: &Story) -> Result<Vec<Chapter>> {
        let body = self.get(&story.url)?;
        let html = Html::parse_document(&body);
        parse_chapter_list(&html, story, &|p| self.abs(p))
    }

    fn chapter_images(&self, chapter: &Chapter) -> Result<Vec<String>> {
        let body = self.get(&chapter.url)?;
        let html = Html::parse_document(&body);
        let images = parse_chapter_images(&html, &|p| self.abs(p));
        if images.is_empty() {
            anyhow::bail!("không lấy được ảnh của chương (site đổi layout?)");
        }
        Ok(images)
    }
    // image_bytes: dùng mặc định của trait (Referer = trang chương) — CDN ảnh
    // của TruyenQQ trả 403 nếu thiếu Referer.
}

/// URL của một trang listing: trang 1 là `/<path>`, các trang sau `/<path>/trang-N`.
fn listing_url(base: &str, listing: &str, page: usize) -> String {
    let base = base.trim_end_matches('/');
    let path = listing.trim().trim_matches('/');
    if page <= 1 {
        format!("{base}/{path}")
    } else {
        format!("{base}/{path}/trang-{page}")
    }
}

fn strip_chap_suffix(segment: &str) -> String {
    match segment.find("-chap-") {
        Some(i) => segment[..i].to_string(),
        None => segment.to_string(),
    }
}

/// Parse các item truyện trong trang danh sách / tìm kiếm.
/// Mỗi item là một `<li>` chứa `.book_name a` (tiêu đề) + `.book_avatar img` + `.last_chapter a`.
fn parse_items(html: &Html, base: &str) -> Vec<Story> {
    let li_sel = Selector::parse("li").unwrap();
    let name_sel = Selector::parse(".book_name a").unwrap();
    let cover_sel = Selector::parse(".book_avatar img").unwrap();
    let latest_sel = Selector::parse(".last_chapter a").unwrap();

    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for li in html.select(&li_sel) {
        let Some(a) = li.select(&name_sel).next() else {
            continue;
        };
        let href = a.value().attr("href").unwrap_or("");
        if href.is_empty() {
            continue;
        }
        let slug = TruyenQQ::slug_of(href);
        if slug.is_empty() || href.contains("-chap-") || !seen.insert(slug.clone()) {
            continue;
        }
        let mut title = clean_inline(&a.text().collect::<String>());
        if title.is_empty() {
            title = a
                .value()
                .attr("title")
                .unwrap_or(&slug)
                .trim()
                .to_string();
        }
        let cover = li
            .select(&cover_sel)
            .next()
            .and_then(|e| e.value().attr("src"))
            .map(|s| abs_url(base, s));
        let latest = li
            .select(&latest_sel)
            .next()
            .map(|e| clean_inline(&e.text().collect::<String>()))
            .filter(|t| !t.is_empty());
        out.push(Story {
            url: format!(
                "{}/truyen-tranh/{slug}",
                base.trim_end_matches('/')
            ),
            slug,
            title,
            cover,
            author: None,
            description: None,
            status: None,
            genres: vec![],
            latest_chapter: latest,
        });
    }
    out
}

fn parse_story_page(
    html: &Html,
    base: &str,
    slug: String,
    url: String,
    abs: &dyn Fn(&str) -> String,
) -> Result<Story> {
    let title = first_text(html, "h1[itemprop=\"name\"]")
        .or_else(|| first_text(html, "h1"))
        .context("không tìm thấy tiêu đề truyện (sai slug hoặc site đổi layout)?")?;

    let cover = Selector::parse(".book_avatar img")
        .ok()
        .and_then(|sel| {
            html.select(&sel)
                .next()
                .and_then(|e| e.value().attr("src"))
                .map(|s| abs(s))
        });

    // ul.list-info li: <p class=name>Nhãn</p><p class=col-xs-9>Giá trị</p>
    let mut author = None;
    let mut status = None;
    if let Ok(li_sel) = Selector::parse("ul.list-info li") {
        let name_sel = Selector::parse("p.name").unwrap();
        let p_sel = Selector::parse("p").unwrap();
        for li in html.select(&li_sel) {
            let label = li
                .select(&name_sel)
                .next()
                .map(|e| clean_inline(&e.text().collect::<String>()))
                .unwrap_or_default();
            let value = li
                .select(&p_sel)
                .last()
                .map(|e| clean_inline(&e.text().collect::<String>()))
                .filter(|v| !v.is_empty());
            if label.contains("Tác giả") {
                author = value;
            } else if label.contains("Tình trạng") || label.contains("Trạng thái") {
                status = value;
            }
        }
    }

    // Thể loại của truyện: ul.list01 li a[href^=/the-loai/]
    let mut genres = Vec::new();
    if let Ok(sel) = Selector::parse("ul.list01 li a[href*=\"/the-loai/\"]") {
        for a in html.select(&sel) {
            let t = clean_inline(&a.text().collect::<String>());
            if !t.is_empty() && !genres.contains(&t) {
                genres.push(t);
            }
        }
    }

    // Mô tả: .story-detail-info gồm nhiều <p> (có cả đoạn SEO rất dài —
    // CLI sẽ tự cắt khi in, ở đây giữ nguyên đoạn văn).
    let description = Selector::parse(".story-detail-info")
        .ok()
        .and_then(|sel| html.select(&sel).next())
        .map(|el| {
            let p_sel = Selector::parse("p").unwrap();
            let paras: Vec<String> = el
                .select(&p_sel)
                .map(|p| clean_inline(&p.text().collect::<String>()))
                .filter(|t| !t.is_empty())
                .collect();
            if paras.is_empty() {
                clean_inline(&el.text().collect::<String>())
            } else {
                paras.join("\n\n")
            }
        })
        .filter(|d| !d.is_empty());

    let _ = base;
    Ok(Story {
        slug,
        url,
        title,
        cover,
        author,
        description,
        status,
        genres,
        latest_chapter: None,
    })
}

/// Danh sách chương trên trang truyện: `.works-chapter-item a`, thứ tự giảm dần
/// (mới nhất trước) → đảo ngược thành tăng dần và đánh index từ 1.
fn parse_chapter_list(
    html: &Html,
    story: &Story,
    abs: &dyn Fn(&str) -> String,
) -> Result<Vec<Chapter>> {
    let _ = story;
    let sel = Selector::parse(".works-chapter-item a[href]").unwrap();
    let mut items: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for a in html.select(&sel) {
        let href = a.value().attr("href").unwrap_or("");
        if href.is_empty() || !href.contains("-chap-") {
            continue;
        }
        let url = abs(href);
        if !seen.insert(url.clone()) {
            continue;
        }
        let mut title = clean_inline(&a.text().collect::<String>());
        if title.is_empty() {
            title = href.rsplit('/').next().unwrap_or("").to_string();
        }
        items.push((title, url));
    }
    if items.is_empty() {
        anyhow::bail!("không lấy được danh sách chương");
    }
    items.reverse();
    Ok(items
        .into_iter()
        .enumerate()
        .map(|(i, (title, url))| Chapter {
            index: i + 1,
            title,
            url,
        })
        .collect())
}

/// Ảnh của một chương: `img` trong `#chapter_content`, ưu tiên `src`,
/// fallback `data-original` (lazy-load).
fn parse_chapter_images(html: &Html, abs: &dyn Fn(&str) -> String) -> Vec<String> {
    let sel = Selector::parse("#chapter_content img").unwrap();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for img in html.select(&sel) {
        let src = img
            .value()
            .attr("data-original")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| img.value().attr("src"))
            .unwrap_or("")
            .trim();
        if src.is_empty() || src.starts_with("data:") {
            continue;
        }
        let url = abs(src);
        if seen.insert(url.clone()) {
            out.push(url);
        }
    }
    out
}

/// Thể loại từ menu `.book_tags_content` trên /doc-truyen:
/// id = "the-loai/<slug-xxx>", nhãn = title attr hoặc text link.
fn parse_genre_listings(html: &Html) -> Vec<(String, String)> {
    let sel = Selector::parse(".book_tags_content a[href]").unwrap();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for a in html.select(&sel) {
        let href = a.value().attr("href").unwrap_or("");
        let Some(rest) = href.split("/the-loai/").nth(1) else {
            continue;
        };
        let seg = rest.split('/').next().unwrap_or("").trim();
        if seg.is_empty() || !seg.contains('-') {
            continue;
        }
        let id = format!("the-loai/{seg}");
        if !seen.insert(id.clone()) {
            continue;
        }
        let mut label = a
            .value()
            .attr("title")
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_default();
        if label.is_empty() {
            label = clean_inline(&a.text().collect::<String>());
        }
        if label.is_empty() {
            label = seg.rsplit_once('-').map(|(p, _)| p.to_string()).unwrap_or_else(|| seg.to_string());
        }
        out.push((id, label));
    }
    out
}

/// Tổng số trang từ các link phân trang dạng `.../trang-N`.
fn total_pages(html: &Html) -> usize {
    let mut max_page = 1usize;
    if let Ok(sel) = Selector::parse("a[href]") {
        for a in html.select(&sel) {
            let href = a.value().attr("href").unwrap_or("");
            for seg in href.split('/') {
                let seg = seg.split('?').next().unwrap_or(seg);
                if let Some(num) = seg.strip_prefix("trang-") {
                    if let Ok(n) = num.parse::<usize>() {
                        max_page = max_page.max(n);
                    }
                }
            }
        }
    }
    max_page
}

fn abs_url(base: &str, path_or_url: &str) -> String {
    if path_or_url.starts_with("http") {
        path_or_url.to_string()
    } else if path_or_url.starts_with('/') {
        format!("{}{}", base.trim_end_matches('/'), path_or_url)
    } else {
        format!("{}/{}", base.trim_end_matches('/'), path_or_url)
    }
}

fn clean_inline(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first_text(html: &Html, sel_str: &str) -> Option<String> {
    let sel = Selector::parse(sel_str).ok()?;
    html.select(&sel)
        .next()
        .map(|e| clean_inline(&e.text().collect::<String>()))
        .filter(|t| !t.is_empty())
}

/// percent-encode tối thiểu cho query tiếng Việt (giống truyenfull).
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

#[cfg(test)]
mod tests {
    use super::*;

    const LIST_HTML: &str = r#"
    <ul>
      <li>
        <div class="book_avatar"><a href="/truyen-tranh/hoa-son-tai-khoi-11376"><img src="https://i.hinhhinh.com/ebook/190x247/hoa-son.jpg"></a></div>
        <div class="book_info">
          <div class="book_name"><h3><a title="Hoa Sơn Tái Khởi" href="/truyen-tranh/hoa-son-tai-khoi-11376">Hoa Sơn Tái Khởi</a></h3></div>
          <div class="last_chapter"><a href="/truyen-tranh/hoa-son-tai-khoi-11376-chap-197">Chương 197</a></div>
        </div>
      </li>
      <li>
        <div class="book_info">
          <div class="book_name"><h3><a href="https://truyenqqko.com/truyen-tranh/one-piece-123">One Piece</a></h3></div>
        </div>
      </li>
      <li><a href="/truyen-tranh/hoa-son-tai-khoi-11376">trùng lặp</a></li>
    </ul>
    <a href="/doc-truyen/trang-2">2</a>
    <a href="/truyen-moi-cap-nhat/trang-9">Cuối</a>"#;

    #[test]
    fn parses_list_items_dedupes_and_reads_pagination() {
        let html = Html::parse_document(LIST_HTML);
        let stories = parse_items(&html, "https://truyenqqko.com");
        assert_eq!(stories.len(), 2);
        assert_eq!(stories[0].slug, "hoa-son-tai-khoi-11376");
        assert_eq!(stories[0].title, "Hoa Sơn Tái Khởi");
        assert_eq!(stories[0].latest_chapter.as_deref(), Some("Chương 197"));
        assert_eq!(
            stories[0].cover.as_deref(),
            Some("https://i.hinhhinh.com/ebook/190x247/hoa-son.jpg")
        );
        assert_eq!(
            stories[0].url,
            "https://truyenqqko.com/truyen-tranh/hoa-son-tai-khoi-11376"
        );
        assert_eq!(stories[1].title, "One Piece");
        assert_eq!(total_pages(&html), 9);
    }

    #[test]
    fn slug_of_handles_plain_and_urls() {
        assert_eq!(TruyenQQ::slug_of("hoa-son-tai-khoi-11376"), "hoa-son-tai-khoi-11376");
        assert_eq!(
            TruyenQQ::slug_of("https://truyenqqko.com/truyen-tranh/hoa-son-tai-khoi-11376"),
            "hoa-son-tai-khoi-11376"
        );
        assert_eq!(
            TruyenQQ::slug_of("/truyen-tranh/hoa-son-tai-khoi-11376-chap-12"),
            "hoa-son-tai-khoi-11376"
        );
        assert_eq!(
            TruyenQQ::slug_of("https://truyenqqko.com/truyen-tranh/hoa-son-tai-khoi-11376-chap-62-5?x=1"),
            "hoa-son-tai-khoi-11376"
        );
    }

    const STORY_HTML: &str = r#"
    <div class="book_avatar"><img src="/files/cover.jpg"></div>
    <h1 itemprop="name">Hoa Sơn Tái Khởi</h1>
    <ul class="list-info">
      <li class="author row"><p class="name">Tác giả</p><p class="col-xs-9"><a href="/tac-gia/x">TruyenQQ</a></p></li>
      <li class="status row"><p class="name">Tình trạng</p><p class="col-xs-9">Đang ra</p></li>
    </ul>
    <ul class="list01">
      <li class="li03"><a href="/the-loai/action-26">Action</a></li>
      <li class="li03"><a href="/the-loai/manhwa-49">Manhwa</a></li>
    </ul>
    <div class="story-detail-info"><p>Đoạn một.</p><p>Đoạn hai.</p></div>
    <div class="works-chapter-list">
      <div class="works-chapter-item"><a href="/truyen-tranh/hoa-son-tai-khoi-11376-chap-3">Chương 3</a></div>
      <div class="works-chapter-item"><a href="/truyen-tranh/hoa-son-tai-khoi-11376-chap-2">Chương 2</a></div>
      <div class="works-chapter-item"><a href="/truyen-tranh/hoa-son-tai-khoi-11376-chap-1">Chương 1</a></div>
    </div>"#;

    #[test]
    fn parses_story_page_and_reverses_chapters() {
        let html = Html::parse_document(STORY_HTML);
        let abs = |p: &str| abs_url("https://truyenqqko.com", p);
        let story = parse_story_page(
            &html,
            "https://truyenqqko.com",
            "hoa-son-tai-khoi-11376".into(),
            "https://truyenqqko.com/truyen-tranh/hoa-son-tai-khoi-11376".into(),
            &abs,
        )
        .unwrap();
        assert_eq!(story.title, "Hoa Sơn Tái Khởi");
        assert_eq!(story.author.as_deref(), Some("TruyenQQ"));
        assert_eq!(story.status.as_deref(), Some("Đang ra"));
        assert_eq!(story.genres, vec!["Action".to_string(), "Manhwa".to_string()]);
        assert_eq!(story.description.as_deref(), Some("Đoạn một.\n\nĐoạn hai."));
        assert_eq!(story.cover.as_deref(), Some("https://truyenqqko.com/files/cover.jpg"));

        let chapters = parse_chapter_list(&html, &story, &abs).unwrap();
        assert_eq!(chapters.len(), 3);
        assert_eq!((chapters[0].index, chapters[0].title.as_str()), (1, "Chương 1"));
        assert_eq!((chapters[2].index, chapters[2].title.as_str()), (3, "Chương 3"));
    }

    #[test]
    fn parses_chapter_images_with_data_original_and_dedup() {
        let html = Html::parse_document(
            r#"<div id="chapter_content">
                 <img class="lazy" src="https://i138.truyenvua.com/11376/1/0.jpg?d=x" data-original="https://i138.truyenvua.com/11376/1/0.jpg?d=x">
                 <img class="lazy" src="/11376/1/1.jpg">
                 <img class="lazy" src="https://i138.truyenvua.com/11376/1/0.jpg?d=x">
                 <img src="data:image/gif;base64,AAAA">
               </div>"#,
        );
        let abs = |p: &str| abs_url("https://truyenqqko.com", p);
        let images = parse_chapter_images(&html, &abs);
        assert_eq!(images.len(), 2);
        assert_eq!(images[0], "https://i138.truyenvua.com/11376/1/0.jpg?d=x");
        assert_eq!(images[1], "https://truyenqqko.com/11376/1/1.jpg");
    }

    #[test]
    fn parses_genre_listings_and_builds_listing_urls() {
        let html = Html::parse_document(
            r#"<div class="book_tags_content">
                 <p><a title="Action" href="/the-loai/action-26">Action</a></p>
                 <p><a href="/the-loai/manga-469">Manga</a></p>
                 <p><a href="/the-loai/manga-469">Manga dup</a></p>
               </div>"#,
        );
        let genres = parse_genre_listings(&html);
        assert_eq!(genres.len(), 2);
        assert_eq!(genres[0], ("the-loai/action-26".into(), "Action".into()));
        assert_eq!(genres[1], ("the-loai/manga-469".into(), "Manga".into()));

        assert_eq!(
            listing_url("https://truyenqqko.com/", "the-loai/manga-469", 1),
            "https://truyenqqko.com/the-loai/manga-469"
        );
        assert_eq!(
            listing_url("https://truyenqqko.com", "top-tuan", 3),
            "https://truyenqqko.com/top-tuan/trang-3"
        );
    }
}
