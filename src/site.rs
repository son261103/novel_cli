use anyhow::Result;

#[derive(Debug, Clone)]
pub struct Story {
    /// slug dùng trong URL, vd "tinh-cu-diep-kien-tinh"
    pub slug: String,
    pub url: String,
    pub title: String,
    pub cover: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    /// Thể loại trên trang truyện (nếu nguồn cung cấp).
    pub genres: Vec<String>,
    /// tên chương mới nhất (từ trang danh sách / kết quả search)
    pub latest_chapter: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Chapter {
    pub index: usize,
    pub title: String,
    pub url: String,
}

/// Một nguồn truyện. Mỗi site tự xử lý domain fallback + parse HTML.
pub trait Site: Send + Sync {
    /// id ngắn dùng trong config/cache, vd "truyenfull"
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;

    /// Danh sách domain dự phòng, thử theo thứ tự.
    fn domains(&self) -> &'static [&'static str];

    fn search(&self, query: &str) -> Result<Vec<Story>>;
    /// Tìm 1 trang kết quả (1-based) cùng tổng số trang để hỗ trợ stream nhanh trên TUI.
    fn search_page_with_total(&self, query: &str, page: usize) -> Result<(Vec<Story>, usize)> {
        if page <= 1 {
            Ok((self.search(query)?, 1))
        } else {
            Ok((vec![], 1))
        }
    }
    /// slug có thể là slug trần hoặc URL đầy đủ.
    fn story(&self, slug_or_url: &str) -> Result<Story>;
    fn chapters(&self, story: &Story) -> Result<Vec<Chapter>>;
    /// Lấy nhanh trang 1 danh sách chương cùng tổng số trang (dùng để mở Reader tức thì).
    fn chapters_first_page(&self, story: &Story) -> Result<(Vec<Chapter>, usize)> {
        Ok((self.chapters(story)?, 1))
    }
    /// Lấy 1 trang danh sách chương (page >= 2) để tải nối tiếp ở nền.
    fn chapters_page(&self, story: &Story, page: usize) -> Result<Vec<Chapter>> {
        let _ = (story, page);
        Ok(vec![])
    }
    /// Clone boxed của site (site stateless → clone qua registry).
    fn clone_site(&self) -> Box<dyn Site> {
        find_site(self.id()).expect("site id phải có trong registry")
    }
    /// Các chuyên mục browse được: (id, nhãn). Rỗng = không hỗ trợ.
    fn listings(&self) -> Vec<(String, String)> {
        vec![]
    }
    /// Danh sách truyện của 1 chuyên mục, page 1-based.
    fn browse(&self, listing: &str, page: usize) -> Result<Vec<Story>> {
        let _ = (listing, page);
        anyhow::bail!("site này không hỗ trợ browse")
    }
    /// Danh sách truyện + tổng số trang của chuyên mục, page 1-based.
    fn browse_with_total(&self, listing: &str, page: usize) -> Result<(Vec<Story>, usize)> {
        let stories = self.browse(listing, page)?;
        Ok((stories, 1))
    }
    /// Tìm tất cả trang kết quả. Site có thể override để trả về đủ truyện.
    fn search_all(&self, query: &str) -> Result<Vec<Story>> {
        self.search(query)
    }
    /// Trả về text thuần của chương (đã bóc HTML, giữ xuống dòng).
    fn chapter_text(&self, chapter: &Chapter) -> Result<String>;
}

/// Registry các site hỗ trợ. Thêm site mới = thêm 1 impl + 1 dòng ở đây.
pub fn registry() -> Vec<Box<dyn Site>> {
    vec![Box::new(crate::sites::truyenfull::TruyenFull::new())]
}

/// Tìm site theo id hoặc đoán từ input (slug/url).
pub fn find_site(id: &str) -> Result<Box<dyn Site>> {
    registry()
        .into_iter()
        .find(|s| s.id() == id)
        .ok_or_else(|| anyhow::anyhow!("không có site '{id}'. Sites: {}", list_site_ids()))
}

pub fn list_site_ids() -> String {
    registry()
        .iter()
        .map(|s| s.id())
        .collect::<Vec<_>>()
        .join(", ")
}
