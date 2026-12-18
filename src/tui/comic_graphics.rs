use std::io::{self, Write};
use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use crossterm::cursor::MoveTo;
use image::codecs::png::PngEncoder;
use image::{DynamicImage, ImageEncoder};
use ratatui::layout::Rect;

#[derive(Clone, Copy)]
pub(super) struct ComicGraphics {
    pub enabled: bool,
    cell_size: (u16, u16),
}

impl Default for ComicGraphics {
    fn default() -> Self {
        Self {
            enabled: false,
            cell_size: (1, 2),
        }
    }
}

impl ComicGraphics {
    pub fn detect() -> Self {
        let mut graphics = Self::default();
        let setting = std::env::var("NOVEL_COMIC_GRAPHICS")
            .ok()
            .map(|value| value.trim().to_ascii_lowercase());
        match setting.as_deref() {
            Some("blocks") => return graphics,
            Some("kitty") => {
                // Người dùng đã ép chế độ: không cần gửi capability query và
                // không nên chờ phản hồi của terminal.
                graphics.enabled = true;
                graphics.update_cell_size();
                return graphics;
            }
            _ => {}
        }

        let reply = query_terminal();
        graphics.enabled = reply.contains("\x1b_Gi=31;OK\x1b\\");
        if let Some(size) = cell_size_from_reply(&reply) {
            graphics.cell_size = size;
        }
        graphics.update_cell_size();
        graphics
    }

    pub fn update_cell_size(&mut self) {
        if let Ok(size) = crossterm::terminal::window_size() {
            if size.columns > 0 && size.rows > 0 && size.width > 0 && size.height > 0 {
                self.cell_size = (
                    (size.width / size.columns).max(1),
                    (size.height / size.rows).max(1),
                );
            }
        }
    }

    /// Số dòng terminal cần dùng để hiển thị trọn chiều cao ảnh khi ảnh được
    /// thu nhỏ vừa đúng số cột của vùng đọc.
    ///
    /// Với Kitty graphics, `zoom` chỉ crop theo chiều ngang nhưng vẫn giữ
    /// chiều cao gốc. Vì vậy ảnh sẽ cao hơn ở các mức zoom lớn.
    pub fn page_rows(self, width: u32, height: u32, columns: usize, zoom: u32) -> usize {
        let zoom = zoom.max(1) as u64;
        let source_width = (u64::from(width.max(1)) + zoom - 1) / zoom;
        let (cell_width, cell_height) = self.cell_size;
        let display_width = columns as u64 * u64::from(cell_width);
        let rows = (u64::from(height) * display_width)
            .div_ceil(source_width * u64::from(cell_height));
        rows.max(1) as usize
    }
}

fn cell_size_from_reply(reply: &str) -> Option<(u16, u16)> {
    let (_, size) = reply.split_once("\x1b[6;")?;
    let (height, width) = size.split_once('t')?.0.split_once(';')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

// Read the probe before crossterm takes over terminal input.
#[cfg(unix)]
fn query_terminal() -> String {
    use std::io::IsTerminal;
    use std::time::{Duration, Instant};

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    if !stdin.is_terminal() || !stdout.is_terminal() || std::env::var_os("TMUX").is_some() {
        return String::new();
    }

    // Ở canonical mode, terminal giữ phản hồi trong line discipline cho tới khi
    // có newline. Bật raw mode tạm thời để query trả về ngay, rồi khôi phục
    // chế độ terminal trước khi ratatui khởi tạo.
    let raw_was_enabled = crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
    if !raw_was_enabled && crossterm::terminal::enable_raw_mode().is_err() {
        return String::new();
    }

    // Kitty query, cell dimensions, then primary DA to delimit the responses.
    let query = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[c";
    let write_ok = stdout
        .write_all(query)
        .and_then(|()| stdout.flush())
        .is_ok();
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut reply = String::new();
    let mut buffer = [0; 256];
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    if write_ok {
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            let timeout = Timespec {
                tv_sec: 0,
                tv_nsec: remaining.subsec_nanos().into(),
            };
            if !matches!(poll(&mut fds, Some(&timeout)), Ok(1))
                || !fds[0].revents().contains(PollFlags::IN)
            {
                break;
            }
            let Ok(len) = rustix::io::read(&stdin, &mut buffer[..]) else {
                break;
            };
            if len == 0 {
                break;
            }
            reply.push_str(&String::from_utf8_lossy(&buffer[..len]));
            if reply.rsplit_once("\x1b[?").is_some_and(|(_, da)| da.contains('c')) {
                break;
            }
        }
    }

    if !raw_was_enabled {
        let _ = crossterm::terminal::disable_raw_mode();
    }
    reply
}

#[cfg(not(unix))]
fn query_terminal() -> String {
    String::new()
}

pub(super) fn encode_png(
    image: DynamicImage,
    original: Vec<u8>,
) -> image::ImageResult<(u32, u32, Vec<u8>)> {
    let (width, height) = (image.width(), image.height());
    if original.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok((width, height, original));
    }
    let mut png = Vec::new();
    let encoder = PngEncoder::new(&mut png);
    if image.color().has_alpha() {
        encoder.write_image(&image.into_rgba8(), width, height, image::ExtendedColorType::Rgba8)?;
    } else {
        encoder.write_image(&image.into_rgb8(), width, height, image::ExtendedColorType::Rgb8)?;
    }
    Ok((width, height, png))
}

#[derive(Clone)]
pub(super) struct ImagePlacement {
    pub png: Arc<[u8]>,
    pub area: Rect,
    /// Source rectangle in image pixels.
    pub source: (u32, u32, u32, u32),
}

impl ImagePlacement {
    fn same_image(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.png, &other.png)
    }

    fn same_view(&self, other: &Self) -> bool {
        self.same_image(other) && self.area == other.area && self.source == other.source
    }
}

pub(super) struct ImageDisplay {
    current: Vec<(u32, ImagePlacement)>,
    next_id: u32,
    invalidated: bool,
}

impl Default for ImageDisplay {
    fn default() -> Self {
        Self {
            current: Vec::new(),
            next_id: (std::process::id() << 12) | (1 << 31),
            invalidated: false,
        }
    }
}

impl ImageDisplay {
    pub fn invalidate(&mut self) {
        self.invalidated = true;
    }

    pub fn draw(&mut self, mut out: impl Write, visible: &[ImagePlacement]) -> io::Result<()> {
        if !self.invalidated
            && self.current.len() == visible.len()
            && self.current.iter().zip(visible).all(|((_, old), new)| old.same_view(new))
        {
            return Ok(());
        }
        for (id, old) in &self.current {
            if !visible.iter().any(|new| old.same_image(new)) {
                write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
            }
        }
        let mut current = Vec::with_capacity(visible.len());
        for new in visible {
            let existing = self.current.iter().find(|(_, old)| old.same_image(new));
            let id = if let Some((id, old)) = existing {
                if self.invalidated || !old.same_view(new) {
                    place(&mut out, *id, new)?;
                }
                *id
            } else {
                self.next_id = self.next_id.wrapping_add(1).max(1);
                let id = self.next_id;
                transmit(&mut out, id, &new.png)?;
                place(&mut out, id, new)?;
                id
            };
            current.push((id, new.clone()));
        }
        out.flush()?;
        self.current = current;
        self.invalidated = false;
        Ok(())
    }
}

impl Drop for ImageDisplay {
    fn drop(&mut self) {
        let _ = self.draw(io::stdout().lock(), &[]);
    }
}

fn transmit(out: &mut impl Write, id: u32, png: &[u8]) -> io::Result<()> {
    // 3072 binary bytes become at most 4096 base64 bytes per Kitty command.
    let mut chunks = png.chunks(3072).peekable();
    let mut encoded = [0u8; 4096];
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            write!(out, "\x1b_Ga=t,t=d,f=100,i={id},q=2,m={more};")?;
            first = false;
        } else {
            write!(out, "\x1b_Gm={more},q=2;")?;
        }
        let len = STANDARD.encode_slice(chunk, &mut encoded).expect("sized base64 buffer");
        out.write_all(&encoded[..len])?;
        out.write_all(b"\x1b\\")?;
    }
    Ok(())
}

fn place(out: &mut impl Write, id: u32, image: &ImagePlacement) -> io::Result<()> {
    let Rect {
        x: area_x,
        y: area_y,
        width,
        height,
    } = image.area;
    // Vị trí placement là tọa độ ô terminal. `source` bên dưới là tọa độ pixel
    // của ảnh và phải được truyền đúng qua x/y/w/h của Kitty protocol.
    crossterm::queue!(out, MoveTo(area_x, area_y))?;
    let (source_x, source_y, source_width, source_height) = image.source;
    write!(
        out,
        "\x1b_Ga=p,i={id},p=1,q=2,C=1,z=-1,x={source_x},y={source_y},w={source_width},h={source_height},c={width},r={height}\x1b\\"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_uses_cell_coordinates_for_position_and_pixels_for_crop() {
        let image = ImagePlacement {
            png: Arc::from(vec![1, 2, 3]),
            area: Rect {
                x: 10,
                y: 4,
                width: 20,
                height: 8,
            },
            source: (100, 200, 300, 400),
        };
        let mut out = Vec::new();
        place(&mut out, 42, &image).unwrap();
        let command = String::from_utf8(out).unwrap();

        assert!(
            command.starts_with("\x1b[5;11H"),
            "placement phải đưa cursor tới ô terminal: {command:?}"
        );
        assert!(command.contains("x=100,y=200,w=300,h=400"));
        assert!(command.contains("c=20,r=8"));
        assert!(command.contains("z=-1"));
    }

    #[test]
    fn zoom_increases_native_page_height() {
        let graphics = ComicGraphics {
            enabled: true,
            cell_size: (10, 20),
        };
        assert_eq!(graphics.page_rows(100, 200, 10, 1), 10);
        assert_eq!(graphics.page_rows(100, 200, 10, 2), 20);
    }

    #[test]
    fn image_display_reuses_data_and_replaces_moved_placement() {
        let png: Arc<[u8]> = Arc::from(vec![1, 2, 3, 4]);
        let mut display = ImageDisplay::default();
        let first = ImagePlacement {
            png: Arc::clone(&png),
            area: Rect {
                x: 2,
                y: 3,
                width: 10,
                height: 5,
            },
            source: (0, 0, 100, 200),
        };

        let mut out = Vec::new();
        display.draw(&mut out, std::slice::from_ref(&first)).unwrap();
        let first_command = String::from_utf8(out).unwrap();
        assert!(first_command.contains("a=t"));
        assert!(first_command.contains("a=p"));

        let mut unchanged = Vec::new();
        display.draw(&mut unchanged, std::slice::from_ref(&first)).unwrap();
        assert!(unchanged.is_empty());

        let moved = ImagePlacement {
            area: Rect {
                x: 2,
                y: 4,
                width: 10,
                height: 5,
            },
            ..first.clone()
        };
        let mut moved_out = Vec::new();
        display.draw(&mut moved_out, std::slice::from_ref(&moved)).unwrap();
        let moved_command = String::from_utf8(moved_out).unwrap();
        assert!(!moved_command.contains("a=t"));
        assert!(moved_command.contains("a=p"));

        let mut deleted = Vec::new();
        display.draw(&mut deleted, &[]).unwrap();
        assert!(String::from_utf8(deleted).unwrap().contains("a=d"));
    }
}
