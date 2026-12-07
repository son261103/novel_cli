# novel_cli

CLI đọc truyện chữ đa nguồn (Rust). Truyện tranh sẽ thêm sau.

## Cài đặt

```bash
cargo install --path . --root ~/.local   # ra lệnh `novel` (cần ~/.local/bin trong PATH)
# hoặc chạy trực tiếp
cargo run --release -- <lệnh>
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

### Phím trong TUI

- **Trang chủ (browse)**: hiện sẵn danh sách truyện theo chuyên mục — `Tab`/`←→`/`l`/`h` đổi chuyên mục/thể loại/bộ lọc **được quét trực tiếp từ site** (không hardcode), `PgUp`/`PgDn`/`.`/`,` đổi trang (có tổng số trang), `↑↓`/`j`/`k` chọn truyện, **cuộn xuống / `↓` / `j` khi ở cuối danh sách tự append trang tiếp (scroll loading)**, `Enter` đọc, `/` hoặc `s` sang search
- Màn search: gõ tên → `Enter`
- Màn kết quả: `↑↓` chọn, `Enter`/`1-9` mở, `Esc` quay lại
- Màn đọc: `↑↓` đổi chương, `j/k` cuộn, `PgUp/PgDn` trang, `1-9` nhảy chương, `r`/`Enter` tải lại, `Esc`/`b` quay lại, `q`/`Ctrl+C` thoát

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

Domain sống được cache ở `~/.local/share/novel_cli/truyenfull_domain.txt`.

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
