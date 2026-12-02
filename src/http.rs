use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Result;

pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";

/// Agent dùng chung với timeout rõ ràng — domain chết không treo CLI.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_global(Some(Duration::from_secs(25)))
            .build();
        ureq::Agent::new_with_config(config)
    })
}

/// GET `url` và trả body dạng String.
pub fn get(url: &str) -> Result<String> {
    let resp = agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept-Language", "vi-VN,vi;q=0.9,en;q=0.8")
        .call()?;
    let mut s = String::new();
    resp.into_body().as_reader().read_to_string(&mut s)?;
    Ok(s)
}

/// Domain "sống" = trả 200 VÀ body chứa marker của đúng site đó.
/// Chỉ check HTTP 200 là chưa đủ: nhiều domain truyenfull.* là clone
/// hoặc redirect sang site khác (truyenhoan.com, etruyen.io...).
fn probe_verified(base: &str, markers: &[&str]) -> bool {
    let url = format!("{}/", base.trim_end_matches('/'));
    agent()
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map(|mut r| {
            let mut buf = String::new();
            if r.body_mut().as_reader().read_to_string(&mut buf).is_err() {
                return false;
            }
            !buf.is_empty() && markers.iter().any(|m| buf.contains(m))
        })
        .unwrap_or(false)
}

/// Probe TẤT CẢ candidates song song (mỗi request có timeout riêng),
/// chọn candidate đầu tiên trong `order` verify được marker.
/// `preferred_file` lưu domain sống gần nhất để được ưu tiên thử trước.
pub fn resolve_base(candidates: &[&str], markers: &[&str], preferred_file: &Path) -> Result<String> {
    // domain sống lần trước được xếp đầu order
    let mut order: Vec<String> = Vec::new();
    let mut preferred: Option<String> = None;
    if let Ok(saved) = std::fs::read_to_string(preferred_file) {
        let s = saved.trim().to_string();
        if candidates.contains(&s.as_str()) {
            order.push(s.clone());
            preferred = Some(s);
        }
    }
    for c in candidates {
        let s = c.to_string();
        if !order.contains(&s) {
            order.push(s);
        }
    }

    // fast path: CHỈ khi có preferred file — domain đó còn sống thì 1 request
    // là đủ, không chờ probe song song toàn bộ. Không có preferred file thì
    // vào thẳng probe song song (tránh chờ timeout ở candidate đầu chết).
    if let Some(p) = &preferred {
        if probe_verified(p, markers) {
            if let Some(dir) = preferred_file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(preferred_file, p);
            return Ok(p.clone());
        }
    }

    // probe song song — domain chết không làm chậm domain sống
    let ok: Vec<bool> = std::thread::scope(|scope| {
        let handles: Vec<_> = order
            .iter()
            .map(|base| scope.spawn(move || probe_verified(base, markers)))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or(false)).collect()
    });

    for (base, good) in order.iter().zip(ok) {
        if good {
            if let Some(dir) = preferred_file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(preferred_file, base);
            return Ok(base.clone());
        }
    }
    anyhow::bail!(
        "không domain nào của site phản hồi đúng marker {:?} (đã thử song song: {})",
        markers,
        candidates.join(", ")
    )
}
