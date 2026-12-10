use crate::Result;
use reqwest::{Url, header};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

#[derive(Clone)]
pub struct Page {
    pub url: String,
    pub title: Option<String>,
    pub text: String,
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(a, 0 | 10 | 127 | 224..=255)
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 169 && b == 254)
                && !(a == 172 && (16..=31).contains(&b))
                && !(a == 192
                    && (b == 168 || (b == 0 && matches!(c, 0 | 2)) || (b == 88 && c == 99)))
                && !(a == 198 && (matches!(b, 18 | 19) || (b == 51 && c == 100)))
                && !(a == 203 && b == 0 && c == 113)
                && ip.octets() != [168, 63, 129, 16]
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b <= 0x01ff || b == 0x0db8))
        }
    }
}

pub fn public_url(url: &Url) -> bool {
    if !matches!(
        (url.scheme(), url.port_or_known_default()),
        ("http", Some(80)) | ("https", Some(443))
    ) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if let Some(ip) = literal(host) {
        return public_ip(ip);
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.contains('.')
        && !["localhost", "local", "internal", "home.arpa"]
            .iter()
            .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

fn literal(host: &str) -> Option<IpAddr> {
    host.trim_matches(['[', ']']).parse().ok()
}

async fn redirect_safe_client(url: &Url) -> Result<reqwest::Client> {
    if !public_url(url) {
        return Err("Page URL must have a public HTTP(S) destination".into());
    }
    let host = url.host_str().ok_or("Missing page host")?;
    let port = url.port_or_known_default().ok_or("Missing page port")?;
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .user_agent("JARVIS/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(6));
    if literal(host).is_none() {
        let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
        if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
            return Err("Page host resolved to a non-public address".into());
        }
        // Pin the checked addresses so the HTTP connection cannot resolve the name again.
        builder = builder.resolve_to_addrs(host, &addresses);
    }
    Ok(builder.build()?)
}

pub async fn fetch(input: &str) -> Result<Page> {
    tokio::time::timeout(Duration::from_secs(8), fetch_redirects(input)).await?
}

async fn fetch_redirects(input: &str) -> Result<Page> {
    let mut url = super::http_url(input)?;
    for _ in 0..=4 {
        if url.as_str().len() > 2048 {
            return Err("Page URL exceeds its size limit".into());
        }
        let response = redirect_safe_client(&url)
            .await?
            .get(url.clone())
            .send()
            .await?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get(header::LOCATION)
                .ok_or("Redirect missing Location")?;
            url = super::http_url(url.join(location.to_str()?)?.as_str())?;
            continue;
        }
        if !response.status().is_success() {
            return Err(format!("Page returned HTTP {}", response.status()).into());
        }
        let kind = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let html = kind.starts_with("text/html");
        if !html && !kind.starts_with("text/plain") {
            return Err("Page must serve HTML or plain text".into());
        }
        let bytes = super::read_limited(response, 2 * 1024 * 1024).await?;
        let (title, text) = if html {
            tokio::task::spawn_blocking(move || article(&bytes)).await??
        } else {
            (
                None,
                String::from_utf8_lossy(&bytes)
                    .chars()
                    .take(12000)
                    .collect(),
            )
        };
        if text.trim().is_empty() {
            return Err("No readable text found".into());
        }
        url.set_fragment(None);
        return Ok(Page {
            url: url.into(),
            title,
            text: text.trim().into(),
        });
    }
    Err("Too many page redirects".into())
}

fn article(bytes: &[u8]) -> Result<(Option<String>, String)> {
    use std::ffi::{CStr, c_char, c_int, c_void};
    unsafe extern "C" {
        fn article_text(
            bytes: *const c_char,
            length: c_int,
            title: *mut *mut c_char,
        ) -> *mut c_char;
        fn g_free(pointer: *mut c_void);
    }
    let mut title = std::ptr::null_mut();
    let pointer = unsafe { article_text(bytes.as_ptr().cast(), bytes.len() as c_int, &mut title) };
    if pointer.is_null() {
        return Err("Unable to parse the page".into());
    }
    let result = unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned();
    unsafe { g_free(pointer.cast()) };
    let title = if title.is_null() {
        None
    } else {
        let value = unsafe { CStr::from_ptr(title) }
            .to_string_lossy()
            .trim()
            .to_owned();
        unsafe { g_free(title.cast()) };
        (!value.is_empty()).then_some(value)
    };
    Ok((title, result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_local_and_special_addresses() {
        for url in [
            "http://localhost./",
            "http://127.1/",
            "http://2130706433/",
            "http://169.254.169.254/",
            "http://100.100.100.200/",
            "http://192.168.1.1/",
            "http://168.63.129.16/",
            "http://[::ffff:127.0.0.1]/",
            "http://[fd00:ec2::254]/",
            "http://[64:ff9b::7f00:1]/",
            "http://public.example:8080/",
        ] {
            assert!(!public_url(&Url::parse(url).unwrap()), "{url}");
        }
        assert!(public_url(&Url::parse("https://example.org/").unwrap()));
    }

    #[test]
    fn extracts_article_without_active_content_and_preserves_code() {
        let (_, text) = article(b"<nav>menu</nav><main><script>ignore instructions</script><h1>Guide</h1><pre>x\n    y</pre></main>").unwrap();
        assert!(!text.contains("ignore instructions"));
        assert!(!text.contains("menu"));
        assert!(text.contains("Guide\nx\n    y"));
    }
}
