CLI đọc truyện chữ chạy trực tiếp trên máy, không cần cài Rust.

Từ **v0.1.1**: có bộ cài Windows tự thêm PATH, thông báo phiên bản mới trong giao diện và lệnh `novel update` trên Windows/Linux x64.

Từ **v0.2.0**: thêm **lịch sử đã đọc** — lưu truyện và chương đang đọc vào SQLite, mở lại đúng chương bằng nút `[📚 Lịch sử]` trên thanh trên cùng, `[📚 Lịch sử (H)]` ngay dưới danh sách truyện hoặc phím `H`. Lưu ý: chương trình chỉ ghi lịch sử từ bản v0.2.0 trở đi; các truyện đã đọc bằng bản cũ chưa được lưu.

Từ **v0.3.0**: thêm **mode Truyện tranh** từ TruyenQQ (hơn 20.000 bộ manga/manhwa/manhua) — bấm nút `[📖 Chữ ⇄]` / `[🖼️ Tranh ⇄]` trên thanh trên cùng hoặc nhấn phím `v` ở trang chủ để chuyển mode. Ảnh được render ngay trong giao diện bằng khối màu (nét vẽ và chữ trong ảnh rõ nhất khi phóng to terminal). Truyện tranh vẫn lưu vào lịch sử đã đọc như truyện chữ.

### Windows 10/11 x64

**Khuyên dùng:** tải **novel-setup.exe** rồi chạy bộ cài. Chương trình cài cho tài khoản hiện tại, tự thêm PATH và tạo shortcut Start Menu. Đóng các terminal đang mở rồi mở lại, chạy:

```powershell
novel
```

Hoặc tải **novel.exe** để chạy trực tiếp. Mở PowerShell hoặc Windows Terminal tại thư mục chứa file và chạy:

```powershell
.\novel.exe
```

Có thể nhấp đúp `novel.exe` để mở giao diện đọc truyện trong cửa sổ console. Bản chạy trực tiếp không tự thêm PATH. Không cần tải Source code.

### Linux x86_64

Tải **novel-linux-x86_64.tar.gz**, giải nén rồi chạy:

```bash
tar -xzf novel-linux-x86_64.tar.gz
./novel
```

Nếu muốn gõ `novel` từ mọi thư mục, cài vào thư mục có trong PATH, ví dụ `~/.local/bin`:

```bash
mkdir -p ~/.local/bin
install -m 755 novel ~/.local/bin/novel
```

### Cập nhật lần sau

```bash
novel update --check
novel update
```

Lệnh cập nhật kiểm tra checksum và phiên bản executable trước khi thay file. Đóng các cửa sổ Novel khác trước khi cập nhật, rồi mở lại sau khi hoàn tất. Nếu chưa thêm PATH, dùng `.\novel.exe update` trên Windows hoặc `./novel update` trên Linux.

Cập nhật thủ công: đóng Novel rồi chạy bộ cài mới hoặc thay file chạy trực tiếp ở đúng vị trí cũ. Truyện tải về được giữ nguyên. **Bản v0.1.0 chưa có lệnh cập nhật: cần tải bản mới bằng tay một lần.**

### Kiểm tra file tải về

File **SHA256SUMS** chứa mã SHA-256 của các bản tải xuống.
Trên Linux, tải gói cần dùng và `SHA256SUMS` vào cùng thư mục rồi chạy `sha256sum -c --ignore-missing SHA256SUMS`.
Trên PowerShell, dùng `Get-FileHash .\novel-setup.exe -Algorithm SHA256` (hoặc `novel.exe`) và so sánh với dòng tương ứng trong `SHA256SUMS`.

Ứng dụng cần Internet để tải nội dung từ nguồn truyện.
