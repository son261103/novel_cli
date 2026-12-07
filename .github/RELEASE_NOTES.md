CLI đọc truyện chữ chạy trực tiếp trên máy, không cần cài Rust.

### Windows 10/11 x64

Tải **novel.exe**, mở PowerShell hoặc Windows Terminal tại thư mục chứa file và chạy:

```powershell
.\novel.exe
```

Có thể nhấp đúp `novel.exe` để mở giao diện đọc truyện trong cửa sổ console.
Chỉ cần tải file `.exe`; không cần tải Source code.

### Linux x86_64

Tải **novel-linux-x86_64.tar.gz**, giải nén rồi chạy:

```bash
tar -xzf novel-linux-x86_64.tar.gz
./novel
```

### Kiểm tra file tải về

File **SHA256SUMS** chứa mã SHA-256 của hai bản tải xuống.
Trên Linux, tải cả hai bản và `SHA256SUMS` vào cùng thư mục rồi chạy `sha256sum -c SHA256SUMS`.
Trên PowerShell, dùng `Get-FileHash .\novel.exe -Algorithm SHA256` và so sánh với dòng `novel.exe` trong `SHA256SUMS`.

Ứng dụng cần Internet để tải nội dung từ nguồn truyện.
