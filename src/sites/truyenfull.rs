use std::collections::HashSet;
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
/// Giữ lại HTML trang chủ đã tải lúc probe domain để `listings()` dùng ngay không cần GET lần 2.
static HOME_HTML: OnceLock<String> = OnceLock::new();

const PARALLEL_BATCH: usize = 6;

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
                let (b, html) = http::resolve_base_with_body(self.domains(), MARKERS, &preferred)?;
                let _ = HOME_HTML.set(html);
                b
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
        let input = input.trim().split('#').next().unwrap_or("");
        let input = input.split('?').next().unwrap_or("");
        let trimmed = input.trim_end_matches('/');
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

    /// Tìm 1 trang kết quả; trả về base + kết quả + tổng số trang.
    fn search_page(&self, query: &str, page: usize) -> Result<(String, Vec<Story>, usize)> {
        let base = self.base()?.trim_end_matches('/').to_string();
        let mut url = format!("{base}/tim-kiem/?tukhoa={}", urlencoding(query));
        if page > 1 {
            url.push_str(&format!("&page={page}"));
        }
        let html = Html::parse_document(&http::get(&url)?);
        let stories = parse_items(&html, &base);
        let total_pages = total_pages(&html).max(1);
        Ok((base, stories, total_pages))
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
        let (_, stories, _) = self.search_page(query, 1)?;
        Ok(stories)
    }

    fn search_page_with_total(&self, query: &str, page: usize) -> Result<(Vec<Story>, usize)> {
        let (_, stories, total) = self.search_page(query, page.max(1))?;
        Ok((stories, total))
    }

    fn search_all(&self, query: &str) -> Result<Vec<Story>> {
        let (base, mut out, total_pages) = self.search_page(query, 1)?;
        let query_url = format!(
            "{}/tim-kiem/?tukhoa={}",
            base.trim_end_matches('/'),
            urlencoding(query)
        );
        let mut seen: HashSet<String> = out.iter().map(|s| s.slug.clone()).collect();
        let pages: Vec<usize> = (2..=total_pages).collect();
        for chunk in pages.chunks(PARALLEL_BATCH) {
            let batch: Vec<Result<Vec<Story>>> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|&page| {
                        let url = format!("{query_url}&page={page}");
                        let base = base.clone();
                        scope.spawn(move || {
                            let html = Html::parse_document(&http::get(&url)?);
                            Ok(parse_items(&html, &base))
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("worker panic")))
                    })
                    .collect()
            });
            let before = out.len();
            for res in batch {
                for story in res? {
                    if seen.insert(story.slug.clone()) {
                        out.push(story);
                    }
                }
            }
            if out.len() == before {
                break;
            }
        }
        Ok(out)
    }

    fn listings(&self) -> Vec<(String, String)> {
        static CACHE: OnceLock<Vec<(String, String)>> = OnceLock::new();
        if let Some(cached) = CACHE.get() {
            return cached.clone();
        }
        let Ok(base) = self.base() else { return vec![] };
        let base = base.trim_end_matches('/').to_string();
        // Tái sử dụng HTML trang chủ đã tải khi verify domain; không quét 45 trang phụ lúc mở app.
        let body = if let Some(cached_html) = HOME_HTML.get() {
            cached_html.clone()
        } else {
            let Ok(fetched) = http::get(&format!("{base}/")) else {
                return vec![];
            };
            fetched
        };
        let html = Html::parse_document(&body);
        let found = parse_listings(&html);
        if !found.is_empty() {
            let _ = CACHE.set(found.clone());
        }
        found
    }

    fn browse(&self, listing: &str, page: usize) -> Result<Vec<Story>> {
        Ok(self.browse_with_total(listing, page)?.0)
    }

    fn browse_with_total(&self, listing: &str, page: usize) -> Result<(Vec<Story>, usize)> {
        let base = self.base()?.to_string();
        let page = page.max(1);
        let root = listing_path(listing);
        let url = if page <= 1 {
            format!("{base}/{root}/")
        } else {
            format!("{base}/{root}/trang-{page}/")
        };
        let html = Html::parse_document(&http::get(&url)?);
        let stories = parse_items(&html, &base);
        let total_pages = total_pages(&html).max(1);
        Ok((stories, total_pages))
    }

    fn story(&self, slug_or_url: &str) -> Result<Story> {
        let slug = Self::slug_of(slug_or_url);
        let base = self.base()?.to_string();
        let url = format!("{base}/{slug}/");
        let html = Html::parse_document(&http::get(&url)?);

        let title = first_text(&html, "h3.title")
            .context("không tìm thấy tiêu đề truyện (sai slug hoặc site đổi layout)?")?;
        let cover = Selector::parse(".books img, .book img")
            .ok()
            .and_then(|sel| {
                html.select(&sel)
                    .next()
                    .and_then(|e| e.value().attr("src"))
                    .map(|s| self.abs(s))
            });

        // .info > div: <h3>Nhãn:</h3>giá trị — map theo nhãn (không giả định mọi giá trị là <a>).
        let info_sel = Selector::parse(".info > div").unwrap();
        let mut author = None;
        let mut status = None;
        let mut genres = Vec::new();
        let a_sel = Selector::parse("a").unwrap();
        let span_sel = Selector::parse("span").unwrap();
        let value_sel = Selector::parse("a, span, time").unwrap();
        for row in html.select(&info_sel) {
            let label = row
                .select(&Selector::parse("h3").unwrap())
                .next()
                .map(|e| e.text().collect::<String>())
                .unwrap_or_default();
            let value = || {
                row.select(&value_sel)
                    .next()
                    .map(|e| clean_inline(&e.text().collect::<String>()))
                    .filter(|v| !v.is_empty())
            };
            if label.contains("Tác giả") {
                author = value();
            } else if label.contains("Thể loại") {
                genres = row
                    .select(&a_sel)
                    .map(|e| clean_inline(&e.text().collect::<String>()))
                    .filter(|v| !v.is_empty())
                    .collect();
                if genres.is_empty() {
                    if let Some(v) = value() {
                        genres.push(v);
                    }
                }
            } else if label.contains("Tình trạng") || label.contains("Trạng thái") {
                // `value` có thể match h3? không; h3 không thuộc value_sel.
                status = row
                    .select(&a_sel)
                    .next()
                    .map(|e| clean_inline(&e.text().collect::<String>()))
                    .filter(|v| !v.is_empty())
                    .or_else(|| {
                        row.select(&span_sel)
                            .next()
                            .map(|e| clean_inline(&e.text().collect::<String>()))
                            .filter(|v| !v.is_empty())
                    });
            }
        }
        let description = Selector::parse(".desc-text")
            .ok()
            .and_then(|sel| html.select(&sel).next())
            .and_then(chapter_body_to_text);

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

    fn chapters_first_page(&self, story: &Story) -> Result<(Vec<Chapter>, usize)> {
        let first = Html::parse_document(&http::get(&story.url)?);
        let total_pages = total_pages(&first).max(1);
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        collect_chapters(&first, story, &mut out, &mut seen, &|path| self.abs(path));
        if out.is_empty() {
            anyhow::bail!("không lấy được danh sách chương");
        }
        for (i, chapter) in out.iter_mut().enumerate() {
            chapter.index = i + 1;
        }
        Ok((out, total_pages))
    }

    fn chapters_page(&self, story: &Story, page: usize) -> Result<Vec<Chapter>> {
        let url = chapter_page_url(&story.url, page);
        let html = Html::parse_document(&http::get(&url)?);
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        collect_chapters(&html, story, &mut out, &mut seen, &|path| self.abs(path));
        Ok(out)
    }

    fn chapters(&self, story: &Story) -> Result<Vec<Chapter>> {
        let (mut out, total_pages) = self.chapters_first_page(story)?;
        let mut seen: HashSet<String> = out
            .iter()
            .map(|c| {
                c.url
                    .split('#')
                    .next()
                    .unwrap_or(&c.url)
                    .trim_end_matches('/')
                    .to_string()
            })
            .collect();

        let pages: Vec<usize> = (2..=total_pages).collect();
        for chunk in pages.chunks(PARALLEL_BATCH) {
            let batch: Vec<Result<Vec<Chapter>>> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|&page| scope.spawn(move || self.chapters_page(story, page)))
                    .collect();
                handles
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("worker panic")))
                    })
                    .collect()
            });
            let before = out.len();
            for res in batch {
                for chapter in res? {
                    let key = chapter
                        .url
                        .split('#')
                        .next()
                        .unwrap_or(&chapter.url)
                        .trim_end_matches('/')
                        .to_string();
                    if seen.insert(key) {
                        out.push(chapter);
                    }
                }
            }
            // Một số site trả về trang cuối khi page vượt quá; không quét lặp vô ích.
            if out.len() == before {
                break;
            }
        }
        for (i, chapter) in out.iter_mut().enumerate() {
            chapter.index = i + 1;
        }
        Ok(out)
    }

    fn chapter_text(&self, chapter: &Chapter) -> Result<String> {
        let html = Html::parse_document(&http::get(&chapter.url)?);
        chapter_text_from_html(&html).context("không tìm thấy nội dung chương / chương rỗng")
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
const MARKERS: &[&str] = &["tim-kiem/?tukhoa=", "ajax.php?type=", "list-chapter"];

/// Đọc các chương trên 1 trang, bỏ trùng theo URL (giữ nguyên thứ tự trên trang).
fn collect_chapters(
    html: &Html,
    story: &Story,
    out: &mut Vec<Chapter>,
    seen: &mut HashSet<String>,
    abs: &dyn Fn(&str) -> String,
) {
    let sel = Selector::parse("ul.list-chapter li a").unwrap();
    for a in html.select(&sel) {
        let href = a.value().attr("href").unwrap_or("");
        if href.is_empty() {
            continue;
        }
        // ưu tiên text link "Chương N: tên"; fallback title attr (bỏ prefix tên truyện)
        let mut title = clean_inline(&a.text().collect::<String>());
        if title.is_empty() {
            title = a.value().attr("title").unwrap_or("").trim().to_string();
            if let Some(stripped) = title.strip_prefix(&format!("{} - ", story.title)) {
                title = stripped.to_string();
            }
        }
        title = dedup_chapter_title(&title);
        let url = abs(href);
        let key = url
            .split('#')
            .next()
            .unwrap_or(&url)
            .trim_end_matches('/')
            .to_string();
        if seen.insert(key) {
            out.push(Chapter {
                index: out.len() + 1,
                title,
                url,
            });
        }
    }
}

fn chapter_page_url(story_url: &str, page: usize) -> String {
    let base = story_url
        .split('#')
        .next()
        .unwrap_or(story_url)
        .trim_end_matches('/');
    let base = base.strip_suffix("/trang-1").unwrap_or(base);
    if page <= 1 {
        format!("{base}/")
    } else {
        format!("{base}/trang-{page}/")
    }
}

fn clean_inline(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

const BR_MARK: &str = "\u{E000}";

fn chapter_text_from_html(html: &Html) -> Option<String> {
    let body_sel = Selector::parse("#chapter-c").unwrap();
    let body = html.select(&body_sel).next()?;
    chapter_body_to_text(body)
}

/// Giữ đoạn văn + `<br>`; chỉ chuẩn hóa khoảng trắng trên từng dòng, không đè `\n`.
fn chapter_body_to_text(body: scraper::ElementRef<'_>) -> Option<String> {
    let p_sel = Selector::parse("p").unwrap();
    let mut paras: Vec<String> = Vec::new();
    for p in body.select(&p_sel) {
        let t = p_inner_to_text(p);
        if !t.is_empty() {
            paras.push(t);
        }
    }
    let text = if paras.is_empty() {
        let inner = replace_br_tags(&body.inner_html(), BR_MARK);
        let fragment = Html::parse_fragment(&inner);
        let raw = fragment.root_element().text().collect::<String>();
        clean_paragraph(&raw)
    } else {
        paras.join("\n\n")
    };
    let text = text.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn p_inner_to_text(p: scraper::ElementRef<'_>) -> String {
    let inner = replace_br_tags(&p.inner_html(), BR_MARK);
    let fragment = Html::parse_fragment(&inner);
    let raw = fragment.root_element().text().collect::<String>();
    clean_paragraph(&raw)
}

fn replace_br_tags(inner: &str, replacement: &str) -> String {
    let bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0usize;
    let mut copied = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let is_br = bytes
            .get(i + 1)
            .is_some_and(|c| c.eq_ignore_ascii_case(&b'b'))
            && bytes
                .get(i + 2)
                .is_some_and(|c| c.eq_ignore_ascii_case(&b'r'))
            && bytes.get(i + 3).map_or(true, |c| {
                c.is_ascii_whitespace() || *c == b'>' || *c == b'/'
            });
        if !is_br {
            i += 1;
            continue;
        }
        let Some(tag_end) = inner[i..].find('>').map(|end| i + end + 1) else {
            break;
        };
        out.push_str(&inner[copied..i]);
        out.push_str(replacement);
        i = tag_end;
        copied = tag_end;
    }
    out.push_str(&inner[copied..]);
    out
}

fn clean_paragraph(raw: &str) -> String {
    let raw = raw.replace(BR_MARK, "\n").replace('\u{a0}', " ");
    let raw = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = raw
        .split('\n')
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn first_text(html: &Html, sel: &str) -> Option<String> {
    let s = Selector::parse(sel).ok()?;
    html.select(&s)
        .next()
        .map(|e| {
            e.text()
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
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
        let title = clean_inline(&a.text().collect::<String>());
        let title = if title.is_empty() {
            a.value().attr("title").unwrap_or(&slug).to_string()
        } else {
            title
        };
        let author = item
            .select(&author_sel)
            .next()
            .map(|e| clean_inline(&e.text().collect::<String>()));
        let cover = item
            .select(&cover_sel)
            .next()
            .and_then(|e| e.value().attr("src"))
            .map(|s| s.to_string());
        // chương mới nhất: link chương cuối trong item
        let latest = item
            .select(&chap_sel)
            .last()
            .map(|e| clean_inline(&e.text().collect::<String>()));
        out.push(Story {
            slug: slug.clone(),
            url: format!("{base}/{slug}/"),
            title,
            cover,
            author,
            description: None,
            status: None,
            genres: vec![],
            latest_chapter: latest,
        });
    }
    out
}

/// Chuấp nhận id `danh-sach/foo`, `the-loai/foo`, `top-truyen/foo`;
/// id trần cũ được hiểu là `danh-sach/<id>` để tương thích.
fn listing_path(listing: &str) -> String {
    let listing = listing.trim().trim_matches('/');
    const ROOTS: &[&str] = &["danh-sach", "the-loai", "top-truyen"];
    if ROOTS
        .iter()
        .any(|root| listing == *root || listing.starts_with(&format!("{root}/")))
    {
        listing.to_string()
    } else if listing.is_empty() {
        "danh-sach/truyen-moi".to_string()
    } else {
        format!("danh-sach/{listing}")
    }
}

/// Lấy toàn bộ chuyên mục + thể loại đang có trên menu trang chủ, không giới hạn hardcode.
fn parse_listings(html: &Html) -> Vec<(String, String)> {
    let links = Selector::parse("a[href]").unwrap();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for a in html.select(&links) {
        let href = a.value().attr("href").unwrap_or("");
        let Some(id) = listing_id_from_href(href) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let mut label = clean_inline(&a.text().collect::<String>());
        if label.is_empty() {
            label = a.value().attr("title").unwrap_or("").trim().to_string();
        }
        if label.is_empty() {
            label = id.rsplit('/').next().unwrap_or(&id).replace('-', " ");
        }
        out.push((id, label));
    }
    out
}

fn listing_id_from_href(href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    let no_fragment = href.split('#').next().unwrap_or(href);
    let no_query = no_fragment.split('?').next().unwrap_or(no_fragment);
    let path = if let Some(scheme) = no_query.find("://") {
        let rest = &no_query[scheme + 3..];
        match rest.find('/') {
            Some(i) => &rest[i..],
            None => return None,
        }
    } else {
        no_query
    };
    let path = path.trim_start_matches("./").trim_matches('/');
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let root = segments.next()?;
    if !matches!(root, "danh-sach" | "the-loai" | "top-truyen") {
        return None;
    }
    let listing = segments.next()?;
    if listing.starts_with("trang-") || listing.is_empty() {
        return None;
    }
    let mut id = format!("{root}/{listing}");
    // Một số chuyên mục có bộ lọc con, vd /danh-sach/truyen-moi/hoan/ hoặc /the-loai/foo/hoan/.
    if let Some(filter) = segments.next() {
        if !filter.starts_with("trang-") && !filter.is_empty() {
            id.push('/');
            id.push_str(filter);
        }
    }
    Some(id)
}

/// Tổng số trang từ `#total-page`, link pagination `trang-N` hoặc `page=N`.
fn total_pages(html: &Html) -> usize {
    let mut max_page = 1;
    if let Ok(sel) = Selector::parse("#total-page") {
        if let Some(value) = html
            .select(&sel)
            .next()
            .and_then(|e| e.value().attr("value"))
        {
            if let Ok(n) = value.trim().parse::<usize>() {
                max_page = max_page.max(n);
            }
        }
    }
    if let Ok(sel) = Selector::parse(".pagination a[href]") {
        for a in html.select(&sel) {
            let href = a.value().attr("href").unwrap_or("");
            if let Some(n) = number_after(href, "trang-") {
                max_page = max_page.max(n);
            }
            if let Some(n) = number_after(href, "page=") {
                max_page = max_page.max(n);
            }
        }
    }
    max_page
}

fn number_after(s: &str, marker: &str) -> Option<usize> {
    let start = s.find(marker)? + marker.len();
    let digits: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapter_preserves_explicit_and_paragraph_breaks() {
        let html = Html::parse_document(
            r#"<div id="chapter-c">
                 <p> Dòng 1 <br> Dòng 2<br/>Dòng 3 </p>
                 <p>Đoạn 2 &amp; <span>nội dung</span></p>
               </div>"#,
        );
        assert_eq!(
            chapter_text_from_html(&html).as_deref(),
            Some("Dòng 1\nDòng 2\nDòng 3\n\nĐoạn 2 & nội dung")
        );
    }

    #[test]
    fn chapter_collapses_source_whitespace_without_losing_explicit_breaks() {
        let html = Html::parse_document(
            r#"<div id="chapter-c"><p> Một   hai
                 ba <br>  Bốn   năm </p></div>"#,
        );
        assert_eq!(
            chapter_text_from_html(&html).as_deref(),
            Some("Một hai\nba\nBốn năm")
        );
    }

    #[test]
    fn discovers_danh_sach_the_loai_and_top_truyen_links() {
        let html = Html::parse_document(
            r#"
            <a href="/danh-sach/truyen-moi/">Truyện mới</a>
            <a href="https://truyenfull.live/danh-sach/truyen-moi/trang-2/">2</a>
            <a href="/the-loai/tien-hiep/">Tiên Hiệp</a>
            <a href="/the-loai/kiem-hiep/">Kiếm Hiệp</a>
            <a href="/top-truyen/duoi-100-chuong/">Dưới 100 chương</a>
            <a href="/some-story/">Truyện</a>
            "#,
        );
        let listings = parse_listings(&html);
        let ids: Vec<&str> = listings.iter().map(|(id, _)| id.as_str()).collect();
        assert!(ids.contains(&"danh-sach/truyen-moi"));
        assert!(ids.contains(&"the-loai/tien-hiep"));
        assert!(ids.contains(&"the-loai/kiem-hiep"));
        assert!(ids.contains(&"top-truyen/duoi-100-chuong"));
        assert!(!ids.iter().any(|id| id.ends_with("trang-2")));
        assert_eq!(
            ids.iter()
                .filter(|id| **id == "danh-sach/truyen-moi")
                .count(),
            1
        );

        let filtered = Html::parse_document(
            r#"<a href="/danh-sach/truyen-moi/hoan/">Truyện mới hoàn</a>
               <a href="/the-loai/tien-hiep/hoan/trang-2/">2</a>"#,
        );
        let filtered_listings = parse_listings(&filtered);
        let filtered_ids: Vec<&str> = filtered_listings
            .iter()
            .map(|(id, _)| id.as_str())
            .collect();
        assert!(filtered_ids.contains(&"danh-sach/truyen-moi/hoan"));
        assert!(filtered_ids.contains(&"the-loai/tien-hiep/hoan"));
    }

    #[test]
    fn reads_total_pages_from_hidden_input_and_pagination() {
        let html = Html::parse_document(
            r#"<input id="total-page" type="hidden" value="3">
               <ul class="pagination">
                 <li><a href="/danh-sach/truyen-moi/trang-2/">2</a></li>
                 <li><a href="/danh-sach/truyen-moi/trang-12/">Cuối</a></li>
               </ul>"#,
        );
        assert_eq!(total_pages(&html), 12);

        let search = Html::parse_document(
            r#"<ul class="pagination"><li><a href="?tukhoa=x&amp;page=53">Cuối</a></li></ul>"#,
        );
        assert_eq!(total_pages(&search), 53);
    }

    #[test]
    fn listing_paths_support_all_site_sections_and_old_ids() {
        assert_eq!(listing_path("truyen-moi"), "danh-sach/truyen-moi");
        assert_eq!(listing_path("danh-sach/truyen-moi"), "danh-sach/truyen-moi");
        assert_eq!(listing_path("the-loai/tien-hiep"), "the-loai/tien-hiep");
        assert_eq!(
            listing_path("top-truyen/duoi-100-chuong"),
            "top-truyen/duoi-100-chuong"
        );
    }
}
