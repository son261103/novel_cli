# novel_cli

CLI đọc truyện chữ & truyện tranh đa nguồn (Rust). Hai mode **Truyện chữ** và **Truyện tranh** chuyển qua lại bằng phím `v` (hoặc nút trên thanh trên cùng của trang chủ); app **nhớ mode cuối cùng** — đang ở mode tranh khi tắt thì lần mở sau vẫn vào mode tranh (file `last_mode.txt` trong thư mục dữ liệu). Lịch sử đã đọc dùng chung cho cả hai mode.

## Cài đặt

### Tải bản chạy sẵn (không cần Rust)

Mở [Releases mới nhất](https://github.com/son261103/novel_cli/releases/latest) và tải file trong mục **Assets** phù hợp với máy:

| Hệ điều hành                             | File tải về                 |
| ---------------------------------------- | --------------------------- |
| Windows 10/11 x64 (bộ cài, tự thêm PATH) | `novel-setup.exe`           |
| Windows 10/11 x64 (chạy trực tiếp)       | `novel.exe`                 |
| Linux x86_64                             | `novel-linux-x86_64.tar.gz` |

**Windows — bộ cài:** tải và chạy `novel-setup.exe`. Chương trình cài cho tài khoản hiện tại vào `%LOCALAPPDATA%\Programs\novel`, tự thêm thư mục đó vào **PATH** và tạo shortcut trong Start Menu, không cần quyền quản trị. Đóng các cửa sổ terminal đang mở rồi mở lại PowerShell / Windows Terminal, gõ:

```powershell
novel
novel --version
```

Có thể gỡ bằng **Settings → Apps → Novel**. Bộ gỡ chỉ xóa mục PATH do bộ cài thêm, giữ nguyên các mục PATH khác và thư mục dữ liệu truyện.

**Windows — bản chạy trực tiếp:** tải `novel.exe`, có thể nhấp đúp để mở giao diện đọc truyện. Hoặc mở PowerShell / Windows Terminal tại thư mục chứa file và chạy (bản này không tự thêm PATH):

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

## Cập nhật

Từ **v0.1.1**, giao diện đọc truyện tự kiểm tra GitHub Releases ở nền và hiện thông báo nếu có bản ổn định mới. Kết quả được lưu tối đa 24 giờ giữa các lần kiểm tra; lỗi kết nối không làm gián đoạn giao diện. Để kiểm tra ngay hoặc cập nhật:

```bash
novel update --check   # chỉ kiểm tra, không thay chương trình
novel update           # hỏi xác nhận rồi tải và cài bản mới nhất
novel update --yes     # cập nhật không hỏi xác nhận
```

Nếu dùng bản Windows chạy trực tiếp chưa thêm PATH, dùng `.\novel.exe update` trong PowerShell tại thư mục chứa file.

Lệnh cập nhật chọn đúng bản cho Windows/Linux x64, kiểm tra SHA-256 từ `SHA256SUMS`, giải nén nếu cần và kiểm tra phiên bản của executable mới trước khi thay file đang dùng. Sau khi cập nhật, mở lại chương trình. Thư mục chứa chương trình cần có quyền ghi; đóng các cửa sổ Novel khác trước khi cập nhật. Truyện tải về và cache domain nằm riêng trong thư mục dữ liệu nên được giữ nguyên.

Cũng có thể cập nhật thủ công: đóng Novel rồi chạy bộ cài Windows mới để nâng cấp tại chỗ, hoặc chép executable mới đè vào vị trí cũ. **Người dùng v0.1.0 cần tải v0.1.1 bằng tay một lần**, sau đó dùng `novel update` cho các phiên bản tiếp theo. Hiện tính năng tự cập nhật hỗ trợ Windows/Linux x64; không tự hạ phiên bản hoặc cài bản thử nghiệm.

## Dùng

```bash
novel                      # mở TUI tương tác: search → chọn truyện → đọc
novel sites                # danh sách nguồn truyện
novel update               # cập nhật chương trình từ GitHub Releases
novel search "tên truyện"  # tìm truyện trên TẤT CẢ trang kết quả (--limit N nếu muốn giới hạn)
novel info <slug>          # thông tin truyện
novel chapters <slug>      # TẤT CẢ chương trên mọi trang phân trang
novel read <slug> 5        # truyện chữ: đọc chương 5 (hoặc `last`); truyện tranh: liệt kê URL ảnh của chương
novel download <slug>      # tải full truyện chữ ra .txt (truyện tranh chỉ đọc trong TUI)
novel tui <slug>           # TUI đọc truyện trực tiếp (dùng ảnh gốc nếu terminal hỗ trợ Kitty, không thì dùng khối màu ▀▄)
novel --site truyenqq ...  # chỉ thao tác trên truyện tranh (mặc định tìm trên mọi nguồn)
novel --domain https://... <lệnh>   # override domain site thủ công
```

`<slug>` là phần cuối URL truyện, vd `tinh-cu-diep-kien-tinh` — dán cả URL cũng được.

### Phím & chuột trong TUI

- **Trang chủ (browse)**:
  - Thanh thể loại **cuộn ngang tự động** (có nút `◀`/`▶`, luôn giữ thể loại đang chọn trong màn hình), phân màu theo nhóm (`Danh sách`, `Thể loại`, `Top`, `Hoàn`)
  - Tự động tải sẵn nhiều trang ban đầu để lấp đầy chiều cao màn hình + tải tiếp tự động khi cuộn gần cuối
  - Phím: `Tab`/`←→`/`l`/`h` đổi thể loại, `g`/`c` mở **bảng chọn tất cả thể loại** (có lọc nhanh không dấu), `↑↓`/`j`/`k`/`PgUp`/`PgDn`/`Home`/`End` chọn truyện, `.`/`]` tải thêm trang, `,`/`[` trang trước, `r` tải lại, `Enter` đọc, `H` mở **lịch sử đã đọc**, `v` chuyển mode **Truyện chữ ⇄ Truyện tranh**, `/` hoặc `s` tìm kiếm, `q`/`Esc` thoát. Nút `[📖 Chữ ⇄]`/`[🖼️ Tranh ⇄]` trên thanh trên cùng cũng chuyển mode khi bấm chuột
  - **Chuột**: click trực tiếp vào tab thể loại / mũi tên `◀`/`▶` / cuộn bánh xe trên thanh tab, click `[☰ Thể loại]` / `[🔍 Tìm kiếm]` / `[📚 Lịch sử]` trên thanh trên cùng hoặc `[📚 Lịch sử (H)]` ngay dưới danh sách truyện (cạnh nút phân trang; terminal hẹp sẽ rút thành `[📚 LS]` nhưng vẫn hiện) / `[◀ Trang trước]` / `[Tải thêm ▶]`, cuộn bánh xe danh sách truyện, click chọn truyện & click lần 2 (hoặc double-click) để mở đọc
- **Lịch sử đã đọc**: lưu bằng SQLite tại thư mục dữ liệu ứng dụng; hiển thị truyện đang đọc và chương đã đọc. `↑↓`/`j`/`k` chọn, `Enter` hoặc click lần 2 để tiếp tục đúng chương, `Esc`/`b` quay lại, `q` thoát.
- **Màn tìm kiếm**: gõ hoặc dán tên truyện → `Enter` (hoặc click `[↵ Tìm kiếm]`), `Ctrl+U` xóa nhanh, `Esc` quay lại
- **Màn kết quả**: `↑↓`/`j`/`k`/cuộn chuột chọn, `Enter`/click lần 2/`1-9` mở truyện, `/` tìm mới, `b` về trang chủ
- **Màn đọc** (dùng chung cho cả `novel` và `novel tui <slug>`):
  - Phím: `j`/`k`/`u`/`d`/cuộn chuột cuộn nội dung, `PgUp`/`PgDn`/`Space` lật trang, `g`/`G`/`Home`/`End` đầu/cuối chương, `↑↓`/`←→`/`p`/`n`/`[`/`]` đổi chương, `1-9` nhảy chương, `m`/`Tab` ẩn/hiện mục lục, `r`/`Enter` tải lại, `Esc`/`b` quay lại, `q`/`Ctrl+C` thoát
  - **Chuột**: cuộn chuột bên trái để lướt mục lục & click chương bất kỳ để đọc ngay, cuộn chuột bên phải để đọc, click `[← Quay lại]` / `[☰ Mục lục]` / `[◀ Trước]` / `[Sau ▶]` / `[↻]` trên thanh công cụ
  - **Truyện tranh**: ảnh các trang được tải dần (tối đa 4 trang cùng lúc). Terminal hỗ trợ Kitty graphics sẽ hiển thị ảnh gốc và được clip theo đúng vùng đọc; terminal khác dùng khối góc phần tư (mỗi ô chữ chứa lưới điểm ảnh 2×2, độ nét gấp đôi half-block) xếp dọc như webtoon ngay trong màn hình trên, mục lục hiện mặc định như truyện chữ; nhấn `+`/`-` để zoom 1–4x và `h`/`l` lướt ngang khi đã zoom (đọc chữ trong bong bóng), `m` ẩn/hiện mục lục. Giảm cỡ chữ terminal (Ctrl+-) sẽ có thêm cột và ảnh nét hơn. Các phím cuộn/`PgDn`/`End`/đổi chương dùng như truyện chữ, `r` tải lại chương

Có thể ép chế độ hiển thị ảnh khi terminal không tự nhận diện:

```bash
# Ép dùng ảnh gốc qua Kitty graphics (terminal phải hỗ trợ giao thức này)
NOVEL_COMIC_GRAPHICS=kitty novel

# Ép dùng khối màu, tương thích mọi terminal
NOVEL_COMIC_GRAPHICS=blocks novel
```

Trên PowerShell: `$env:NOVEL_COMIC_GRAPHICS="blocks"; .\novel.exe` (hoặc đổi `"blocks"` thành `"kitty"`).

Lưu ý: terminal tích hợp bên trong IDE (VS Code, Antigravity, ...) thường không hỗ trợ Kitty graphics, nên ảnh sẽ được vẽ bằng khối màu. Muốn xem ảnh gốc, hãy chạy Novel trong terminal độc lập hỗ trợ giao thức này (Kitty, Ghostty hoặc WezTerm). Trên Unix, Novel tự dò hỗ trợ; trên Windows, hãy đặt `NOVEL_COMIC_GRAPHICS=kitty` nếu terminal của bạn hỗ trợ giao thức Kitty.

## Nguồn truyện

| id           | trang          | ghi chú                                                                                            |
| ------------ | -------------- | -------------------------------------------------------------------------------------------------- |
| `truyenfull` | truyenfull.\*  | truyện chữ; domain tự probe song song + verify marker; clone/redirect giả bị loại                  |
| `truyenqq`   | truyenqqko.com | truyện tranh (20.000+ bộ); cần session cookie cho trang tìm kiếm; ảnh tải kèm Referer trang chương |

NetTruyen là trang truyện tranh lớn nhất Việt Nam nhưng chặn bot rất gắt (Cloudflare từ chối kết nối ngay cả trước khi trả nội dung) nên chưa dùng làm nguồn được; TruyenQQ là lựa chọn lớn nhất còn lại truy cập được ổn định.

Thêm nguồn mới: implement trait `Site` trong `src/site.rs`, đăng ký ở `registry()`.

### Đổi domain site

Khi trang đổi domain, CLI tự probe lại danh sách `DOMAINS` (song song, verify nội dung).
Biết domain mới rồi thì chỉ tay ngay, không cần rebuild:

```bash
novel --domain https://truyenfull.xxx search "..."
novel --domain https://truyenqqko.com --site truyenqq search "..."
# hoặc env: NOVEL_TRUYENFULL_BASE / NOVEL_TRUYENFULL_URL / NOVEL_DOMAIN (chữ), NOVEL_TRUYENQQ_BASE (tranh)
```

Domain sống được cache trong thư mục dữ liệu của hệ điều hành: `~/.local/share/novel_cli/truyenfull_domain.txt` trên Linux (mặc định), `%APPDATA%\novel_cli\truyenfull_domain.txt` trên Windows.

## Phát hành trên GitHub

Workflow [Build and release](https://github.com/son261103/novel_cli/actions/workflows/release.yml) tự chạy khi push lên `main` hoặc mở pull request vào `main`: chạy test, build và kiểm tra khởi động trên cả Linux lẫn Windows. Bản build thử tải được ở mục **Artifacts** của lần chạy trong tab **Actions** (cần đăng nhập GitHub).

Để phát hành cho mọi người tải trong **Releases**:

1. Cập nhật `version` trong `Cargo.toml`, chạy `cargo check` để cập nhật `Cargo.lock` nếu đổi phiên bản.
2. Commit và push thay đổi lên `main`.
3. Tạo tag khớp với phiên bản trong `Cargo.toml` rồi push tag. Ví dụ cho phiên bản `0.1.2`:

   ```bash
   git tag -a v0.1.2 -m "Release v0.1.2"
   git push origin v0.1.2
   ```

Chỉ khi cả hai bản build và test thành công, workflow mới công bố Release với `novel.exe`, `novel-setup.exe`, `novel-linux-x86_64.tar.gz` và `SHA256SUMS`. Windows còn kiểm tra cài đặt, gọi lệnh qua PATH, cài lại và gỡ cài đặt. Không cần tạo token riêng: workflow dùng `GITHUB_TOKEN` do GitHub cấp, với quyền ghi chỉ ở bước phát hành. Nội dung hướng dẫn tải dùng nằm trong `.github/RELEASE_NOTES.md`.

Mỗi phiên bản mới dùng một tag mới; push code lên `main` sẽ kiểm tra và tạo bản build thử, chưa tự công bố Release.

## Cấu trúc

```
src/
├── main.rs          # CLI (clap) + lệnh con
├── update.rs        # kiểm tra phiên bản, checksum và tự cập nhật
├── site.rs          # trait Site + registry
├── http.rs          # ureq agent (timeout), probe domain song song
├── sites/
│   ├── truyenfull.rs    # truyện chữ
│   └── truyenqq.rs      # truyện tranh (TruyenQQ)
└── tui.rs           # ratatui: search → results → reader
```
