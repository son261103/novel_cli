use std::io::Read;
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

/// Probe `url`; true nếu có response và body không rỗng.
pub fn reachable(url: &str) -> bool {
    agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map(|mut r| {
            let mut buf = String::new();
            r.body_mut().as_reader().read_to_string(&mut buf).is_ok() && !buf.is_empty()
        })
        .unwrap_or(false)
}

/// Thử lần lượt các base URL, trả về domain đầu tiên phản hồi 200.
/// `preferred_file` lưu domain sống gần nhất để thử trước ở lần sau.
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
