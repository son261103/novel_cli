use std::io::Read;

use anyhow::Result;
pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";

/// GET `url` and return the body as a String.
pub fn get(url: &str) -> Result<String> {
    let resp = ureq::get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept-Language", "vi-VN,vi;q=0.9,en;q=0.8")
        .call()?;
    let mut s = String::new();
    resp.into_body().as_reader().read_to_string(&mut s)?;
    Ok(s)
}

/// Probe `url`; returns true on a 2xx/3xx response with non-empty body.
pub fn reachable(url: &str) -> bool {
    ureq::get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map(|mut r| {
            let mut buf = String::new();
            r.body_mut().as_reader().read_to_string(&mut buf).is_ok() && !buf.is_empty()
        })
        .unwrap_or(false)
}

/// Try each base URL in order, return the first that responds 200.
/// `preferred` (last known good) is tried first to save time.
pub fn resolve_base(candidates: &[&str], preferred_file: &std::path::Path) -> Result<String> {
    let mut order: Vec<String> = Vec::new();
    if let Ok(saved) = std::fs::read_to_string(preferred_file) {
        let s = saved.trim().to_string();
        if candidates.contains(&s.as_str()) {
            order.push(s);
        }
    }
    for c in candidates {
        let s = c.to_string();
        if !order.contains(&s) {
            order.push(s);
        }
    }
    for base in &order {
        if reachable(&format!("{}/", base)) {
            let _ = std::fs::create_dir_all(preferred_file.parent().unwrap());
            let _ = std::fs::write(preferred_file, base);
            return Ok(base.clone());
        }
    }
    anyhow::bail!("không domain nào của site này phản hồi (đã thử: {:?})", candidates)
}
