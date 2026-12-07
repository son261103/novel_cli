# novel_cli

CLI đọc truyện chữ đa nguồn (Rust). Truyện tranh sẽ thêm sau.

## Cài đặt

### Tải bản chạy sẵn (không cần Rust)

Mở [Releases mới nhất](https://github.com/son261103/novel_cli/releases/latest) và tải file trong mục **Assets** phù hợp với máy:

| Hệ điều hành | File tải về |
| --- | --- |
| Windows 10/11 x64 | `novel.exe` |
| Linux x86_64 | `novel-linux-x86_64.tar.gz` |

**Windows:** chỉ cần tải `novel.exe`, có thể nhấp đúp để mở giao diện đọc truyện. Hoặc mở PowerShell / Windows Terminal tại thư mục chứa file và chạy:

```powershell
.\novel.exe
# Xem các lệnh khác
.\novel.exe --help
```

**Linux:** giải nén và chạy trong terminal:

```bash
tar -xzf novel-linux-x86_64.tar.gz
./novel
# Nếu muốn gọi `novel` từ mọi thư mục:
mkdir -p ~/.local/bin
install -m 755 novel ~/.local/bin/novel
```

Cần có `~/.local/bin` trong `PATH` nếu cài theo cách trên. Bản Linux dùng musl với C runtime được liên kết tĩnh để giảm phụ thuộc vào bản glibc của máy người dùng. Hiện các bản tải sẵn dành cho CPU Intel/AMD 64-bit; chưa có bản riêng cho ARM hoặc macOS.

Ứng dụng cần Internet để tải truyện. Không cần tải các file **Source code** nếu chỉ muốn sử dụng. Có thể kiểm tra mã SHA-256 của file tải về bằng `SHA256SUMS` đính kèm mỗi Release.

### Tự build từ mã nguồn

Cần Rust stable và bộ công cụ biên dịch cho hệ điều hành đang dùng.

```bash
cargo install --path . --locked         # cài lệnh `novel` vào thư mục bin của Cargo
# hoặc chạy trực tiếp
cargo run --release --locked -- <lệnh>
```

## Dùng

```bash
novel                      # mở TUI tương tác: search → chọn truyện → đọc
novel sites                # danh sách nguồn truyện
novel search "tên truyện"  # tìm truyện trên TẤT CẢ trang kết quả (--limit N nếu muốn giới hạn)
novel info <slug>          # thông tin truyện
novel chapters <slug>      # TẤT CẢ chương trên mọi trang phân trang
novel read <slug> 5        # đọc chương 5 (hoặc `last`), giữ dòng xuống + đoạn văn như bản gốc
novel download <slug>      # tải full truyện ra .txt
novel tui <slug>           # TUI đọc truyện trực tiếp
novel --domain https://... <lệnh>   # override domain site thủ công
```

`<slug>` là phần cuối URL truyện, vd `tinh-cu-diep-kien-tinh` — dán cả URL cũng được.

### Phím & chuột trong TUI

- **Trang chủ (browse)**:
  - Thanh thể loại **cuộn ngang tự động** (có nút `◀`/`▶`, luôn giữ thể loại đang chọn trong màn hình), phân màu theo nhóm (`Danh sách`, `Thể loại`, `Top`, `Hoàn`)
  - Tự động tải sẵn nhiều trang ban đầu để lấp đầy chiều cao màn hình + tải tiếp tự động khi cuộn gần cuối
  - Phím: `Tab`/`←→`/`l`/`h` đổi thể loại, `g`/`c` mở **bảng chọn tất cả thể loại** (có lọc nhanh không dấu), `↑↓`/`j`/`k`/`PgUp`/`PgDn`/`Home`/`End` chọn truyện, `.`/`]` tải thêm trang, `,`/`[` trang trước, `r` tải lại, `Enter` đọc, `/` hoặc `s` tìm kiếm, `q`/`Esc` thoát
  - **Chuột**: click trực tiếp vào tab thể loại / mũi tên `◀`/`▶` / cuộn bánh xe trên thanh tab, click `[☰ Thể loại]` / `[🔍 Tìm kiếm]` / `[◀ Trang trước]` / `[Tải thêm ▶]`, cuộn bánh xe danh sách truyện, click chọn truyện & click lần 2 (hoặc double-click) để mở đọc
- **Màn tìm kiếm**: gõ hoặc dán tên truyện → `Enter` (hoặc click `[↵ Tìm kiếm]`), `Ctrl+U` xóa nhanh, `Esc` quay lại
- **Màn kết quả**: `↑↓`/`j`/`k`/cuộn chuột chọn, `Enter`/click lần 2/`1-9` mở truyện, `/` tìm mới, `b` về trang chủ
- **Màn đọc** (dùng chung cho cả `novel` và `novel tui <slug>`):
  - Phím: `j`/`k`/`u`/`d`/cuộn chuột cuộn nội dung, `PgUp`/`PgDn`/`Space` lật trang, `g`/`G`/`Home`/`End` đầu/cuối chương, `↑↓`/`←→`/`p`/`n`/`[`/`]` đổi chương, `1-9` nhảy chương, `m`/`Tab` ẩn/hiện mục lục, `r`/`Enter` tải lại, `Esc`/`b` quay lại, `q`/`Ctrl+C` thoát
  - **Chuột**: cuộn chuột bên trái để lướt mục lục & click chương bất kỳ để đọc ngay, cuộn chuột bên phải để đọc, click `[← Quay lại]` / `[☰ Mục lục]` / `[◀ Trước]` / `[Sau ▶]` / `[↻]` trên thanh công cụ

## Nguồn truyện

| id           | trang         | ghi chú                                                               |
| ------------ | ------------- | --------------------------------------------------------------------- |
| `truyenfull` | truyenfull.\* | domain tự probe song song + verify marker; clone/redirect giả bị loại |

Thêm nguồn mới: implement trait `Site` trong `src/site.rs`, đăng ký ở `registry()`.

### Đổi domain site

Khi trang đổi domain, CLI tự probe lại danh sách `DOMAINS` (song song, verify nội dung).
Biết domain mới rồi thì chỉ tay ngay, không cần rebuild:

```bash
novel --domain https://truyenfull.xxx search "..."
# hoặc env: NOVEL_TRUYENFULL_BASE / NOVEL_TRUYENFULL_URL / NOVEL_DOMAIN
```

Domain sống được cache trong thư mục dữ liệu của hệ điều hành: `~/.local/share/novel_cli/truyenfull_domain.txt` trên Linux (mặc định), `%APPDATA%\novel_cli\truyenfull_domain.txt` trên Windows.

## Phát hành trên GitHub

Workflow [Build and release](https://github.com/son261103/novel_cli/actions/workflows/release.yml) tự chạy khi push lên `main` hoặc mở pull request vào `main`: chạy test, build và kiểm tra khởi động trên cả Linux lẫn Windows. Bản build thử tải được ở mục **Artifacts** của lần chạy trong tab **Actions** (cần đăng nhập GitHub).

Để phát hành cho mọi người tải trong **Releases**:

1. Cập nhật `version` trong `Cargo.toml`, chạy `cargo check` để cập nhật `Cargo.lock` nếu đổi phiên bản.
2. Commit và push thay đổi lên `main`.
3. Tạo tag khớp với phiên bản trong `Cargo.toml` rồi push tag. Ví dụ cho phiên bản `0.1.0`:

   ```bash
   git tag -a v0.1.0 -m "Release v0.1.0"
   git push origin v0.1.0
   ```

Chỉ khi cả hai bản build và test thành công, workflow mới công bố Release với `novel.exe`, `novel-linux-x86_64.tar.gz` và `SHA256SUMS`. Không cần tạo token riêng: workflow dùng `GITHUB_TOKEN` do GitHub cấp, với quyền ghi chỉ ở bước phát hành. Nội dung hướng dẫn tải dùng nằm trong `.github/RELEASE_NOTES.md`.

Mỗi phiên bản mới dùng một tag mới; push code lên `main` sẽ kiểm tra và tạo bản build thử, chưa tự công bố Release.

## Cấu trúc

```
src/
├── main.rs          # CLI (clap) + lệnh con
├── site.rs          # trait Site + registry
├── http.rs          # ureq agent (timeout), probe domain song song
├── sites/
│   └── truyenfull.rs
└── tui.rs           # ratatui: search → results → reader
```
