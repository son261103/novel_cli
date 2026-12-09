use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, params};

use crate::site::Story;

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub site_id: String,
    pub story: Story,
    /// 1-based chapter number shown to the user.
    pub chapter_number: usize,
    pub chapter_title: String,
}

pub fn database_path() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join("novel_cli").join("history.sqlite"))
}

pub fn list() -> Result<Vec<HistoryEntry>> {
    let path = database_path().context("không xác định được thư mục dữ liệu ứng dụng")?;
    list_from(&path)
}

pub fn save(
    site_id: &str,
    story: &Story,
    chapter_number: usize,
    chapter_title: &str,
) -> Result<()> {
    let path = database_path().context("không xác định được thư mục dữ liệu ứng dụng")?;
    save_to(&path, site_id, story, chapter_number, chapter_title)
}

fn list_from(path: &Path) -> Result<Vec<HistoryEntry>> {
    let conn = open(path)?;
    let mut stmt = conn.prepare(
        "SELECT site_id, story_slug, story_url, title, author, chapter_number, chapter_title, updated_at
         FROM reading_history
         ORDER BY updated_at DESC, title COLLATE NOCASE ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(HistoryEntry {
            site_id: row.get(0)?,
            story: Story {
                slug: row.get(1)?,
                url: row.get(2)?,
                title: row.get(3)?,
                cover: None,
                author: row.get(4)?,
                description: None,
                status: None,
                genres: Vec::new(),
                latest_chapter: None,
            },
            chapter_number: row.get::<_, i64>(5)?.max(1) as usize,
            chapter_title: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn save_to(
    path: &Path,
    site_id: &str,
    story: &Story,
    chapter_number: usize,
    chapter_title: &str,
) -> Result<()> {
    let conn = open(path)?;
    let updated_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    conn.execute(
        "INSERT INTO reading_history
            (site_id, story_slug, story_url, title, author, chapter_number, chapter_title, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(site_id, story_slug) DO UPDATE SET
            story_url = excluded.story_url,
            title = excluded.title,
            author = excluded.author,
            chapter_number = excluded.chapter_number,
            chapter_title = excluded.chapter_title,
            updated_at = excluded.updated_at",
        params![
            site_id,
            story.slug,
            story.url,
            story.title,
            story.author,
            chapter_number.max(1) as i64,
            chapter_title,
            updated_at,
        ],
    )?;
    Ok(())
}

fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("không tạo được thư mục {}", parent.display()))?;
    }
    let conn = Connection::open(path)
        .with_context(|| format!("không mở được database {}", path.display()))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS reading_history (
            site_id TEXT NOT NULL,
            story_slug TEXT NOT NULL,
            story_url TEXT NOT NULL,
            title TEXT NOT NULL,
            author TEXT,
            chapter_number INTEGER NOT NULL CHECK (chapter_number > 0),
            chapter_title TEXT NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (site_id, story_slug)
        );
        CREATE INDEX IF NOT EXISTS idx_reading_history_updated_at
            ON reading_history(updated_at DESC);",
    )
    .context("không khởi tạo được bảng lịch sử đọc")?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn story(slug: &str) -> Story {
        Story {
            slug: slug.to_string(),
            url: format!("https://example.com/{slug}/"),
            title: format!("Truyện {slug}"),
            cover: None,
            author: Some("Tác giả".to_string()),
            description: None,
            status: None,
            genres: Vec::new(),
            latest_chapter: None,
        }
    }

    #[test]
    fn saving_same_story_updates_its_latest_chapter() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("history.sqlite");

        save_to(&db, "truyenfull", &story("a"), 3, "Chương 3").unwrap();
        save_to(&db, "truyenfull", &story("a"), 8, "Chương 8").unwrap();

        let entries = list_from(&db).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].chapter_number, 8);
        assert_eq!(entries[0].chapter_title, "Chương 8");
    }

    #[test]
    fn history_survives_database_reopen() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("history.sqlite");

        save_to(&db, "truyenfull", &story("a"), 12, "Chương 12").unwrap();
        drop(open(&db).unwrap());

        let entries = list_from(&db).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].chapter_number, 12);
        assert_eq!(entries[0].chapter_title, "Chương 12");
        assert_eq!(entries[0].story.title, "Truyện a");
    }

    #[test]
    fn list_keeps_each_story_separately() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("history.sqlite");

        save_to(&db, "truyenfull", &story("a"), 3, "Chương 3").unwrap();
        save_to(&db, "truyenfull", &story("b"), 4, "Chương 4").unwrap();

        let entries = list_from(&db).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|entry| entry.story.slug == "a"));
        assert!(entries.iter().any(|entry| entry.story.slug == "b"));
    }
}
