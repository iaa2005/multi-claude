//! Downloading the deep link `iconUrl`.
//!
//! A link can come from any web page, which means the download address is chosen by the other
//! party, so treat it as an untrusted server-side request:
//! - Only https, the default port and domain hosts are allowed; IP literals and addresses with a
//!   username and password are not accepted;
//! - All resolved addresses must be public (private, loopback, link-local, CGNAT, ULA and so on
//!   are rejected), and the connection is then pinned to these verified addresses, to prevent DNS
//!   rebinding from swapping in an internal address after verification (the fake-ip range is an
//!   exception, see `is_public_ipv4`);
//! - Automatic redirects are not followed; at most 3 hops are followed manually, with every hop
//!   verified again;
//! - The system proxy is not used (a proxy resolves domain names for us, which voids the verified
//!   addresses), and no Cookie / Referer is sent;
//! - The whole process has a 5 second timeout; the response body is read as a stream and abandoned
//!   immediately once it exceeds 256 KB;
//! - Content-Type and the file header must agree and be one of PNG / JPEG / WebP / SVG; for
//!   bitmaps the width and height are also read and verified.
//!
//! This module is only responsible for fetching the bytes safely and returns a data URI with a
//! verified type. The frontend re-encodes it on a canvas as a 96×96 PNG before it is stored in the
//! provider, and on save the backend validates it fully once more under the rules for custom
//! icons.
//! A failed download is not reported to the user as an error; the confirmation dialog falls back
//! to the initial letter or the built-in icon from the link.

use base64::Engine;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use url::{Host, Url};

const MAX_ICON_URL_LENGTH: usize = 2048;
const MAX_ICON_BYTES: usize = 256 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 3;
/// Width and height limit before decoding, matching `MAX_SOURCE_DIMENSION` in the frontend's
/// `customIcon.ts`
const MAX_SOURCE_DIMENSION: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconFormat {
    Png,
    Jpeg,
    Webp,
    Svg,
}

impl IconFormat {
    fn from_content_type(value: &str) -> Option<Self> {
        let mime = value.split(';').next()?.trim().to_ascii_lowercase();
        match mime.as_str() {
            "image/png" => Some(Self::Png),
            "image/jpeg" | "image/jpg" => Some(Self::Jpeg),
            "image/webp" => Some(Self::Webp),
            "image/svg+xml" => Some(Self::Svg),
            _ => None,
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Svg => "image/svg+xml",
        }
    }
}

/// Whether the shape of the link's `iconUrl` is usable: https, domain host, default port, no
/// username or password.
/// Used to filter it during parsing, and applied again to every redirect hop during download.
pub(crate) fn parse_icon_url(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_ICON_URL_LENGTH {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    // WHATWG parsing normalizes forms such as 0x7f.1 and 2130706433 into IPv4; block those here
    // too
    let Some(Host::Domain(domain)) = url.host() else {
        return None;
    };
    let domain = domain.trim_end_matches('.');
    if !domain.contains('.') || domain == "localhost" || domain.ends_with(".localhost") {
        return None;
    }
    Some(url)
}

/// Only allow public unicast addresses
fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

/// 198.18.0.0/15 (the benchmarking range) is deliberately allowed: the TUN mode (fake-ip) of tools
///     such as Clash and Surge resolves every domain name into this range, so rejecting it would
///     mean these users can never get an icon.
///
/// The cost is that under fake-ip the real address the proxy finally connects to cannot be
/// verified: when a link points to an internal domain that uses a public certificate, the proxy
/// resolves it to an internal address and completes the TLS handshake, and we send it one GET. Why
/// this cost is accepted: the request carries no Cookie or authentication, and the response never
/// reaches the party that made the link; and when the user clicks the link, that party's web page
/// is open, and the page can send the same request from the same machine through the same TUN with
/// an `<img>`, with the browser's cookies on top (under fake-ip the browser sees this range too).
/// No new capability is given to the other party here.
fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0 // This network 0.0.0.0/8
        || a == 10 // Private network
        || a == 127 // Loopback
        || (a == 100 && (64..128).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 169 && b == 254) // Link-local
        || (a == 172 && (16..32).contains(&b)) // Private network
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments 192.0.0.0/24
        || (a == 192 && b == 0 && c == 2) // Documentation
        || (a == 192 && b == 168) // Private network
        || (a == 198 && b == 51 && c == 100) // Documentation
        || (a == 203 && b == 0 && c == 113) // Documentation
        || a >= 224) // Multicast, reserved, broadcast
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    // NAT64 well-known prefix 64:ff9b::/96: on an IPv6-only network, IPv4 sites resolve to it, so
    // judge by the embedded address
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return is_public_ipv4(embedded_ipv4(segments[6], segments[7]));
    }
    // Only accept global unicast 2000::/3; loopback, ULA, link-local, multicast and IPv4-mapped
    // addresses are not in it
    if segments[0] & 0xe000 != 0x2000 {
        return false;
    }
    // 2001::/23 is IETF protocol assignments (including Teredo), 2001:db8::/32 is documentation
    // addresses
    if segments[0] == 0x2001 && (segments[1] < 0x0200 || segments[1] == 0x0db8) {
        return false;
    }
    // 6to4 2002::/16 embeds IPv4
    if segments[0] == 0x2002 {
        return is_public_ipv4(embedded_ipv4(segments[1], segments[2]));
    }
    true
}

fn embedded_ipv4(high: u16, low: u16) -> Ipv4Addr {
    let [a, b] = high.to_be_bytes();
    let [c, d] = low.to_be_bytes();
    Ipv4Addr::new(a, b, c, d)
}

/// Identify the format by the file header
fn sniff_format(bytes: &[u8]) -> Option<IconFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(IconFormat::Png);
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(IconFormat::Jpeg);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(IconFormat::Webp);
    }
    // SVG is text: after removing the BOM and whitespace it starts with `<` (`<?xml`, `<!--`,
    // `<svg`), and `<svg` appears within the first 1 KB
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let text = &text[text.iter().take_while(|b| b.is_ascii_whitespace()).count()..];
    if text.first() == Some(&b'<') {
        let head = &text[..text.len().min(1024)];
        if head.windows(4).any(|w| w.eq_ignore_ascii_case(b"<svg")) {
            return Some(IconFormat::Svg);
        }
    }
    None
}

/// For bitmaps, read width and height from the file header; SVG has no reliable pixel size, so
/// leave it to the frontend to verify after loading
fn read_dimensions(format: IconFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    match format {
        IconFormat::Png => {
            if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
                return None;
            }
            Some((be_u32(&bytes[16..20]), be_u32(&bytes[20..24])))
        }
        IconFormat::Jpeg => jpeg_dimensions(bytes),
        IconFormat::Webp => webp_dimensions(bytes),
        IconFormat::Svg => None,
    }
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut offset = 2;
    while offset + 4 <= bytes.len() {
        if bytes[offset] != 0xff {
            return None;
        }
        let marker = bytes[offset + 1];
        // Fill bytes
        if marker == 0xff {
            offset += 1;
            continue;
        }
        // Markers without a length field
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            offset += 2;
            continue;
        }
        let length = u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]) as usize;
        if length < 2 {
            return None;
        }
        // SOF0–SOF15, excluding DHT(C4), JPG(C8), DAC(CC)
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let segment = bytes.get(offset + 4..offset + 9)?;
            let height = u16::from_be_bytes([segment[1], segment[2]]) as u32;
            let width = u16::from_be_bytes([segment[3], segment[4]]) as u32;
            return Some((width, height));
        }
        offset += 2 + length;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let chunk = bytes.get(12..16)?;
    match chunk {
        // Lossy: the 14-bit width and height follow the frame header start code 9d 01 2a
        b"VP8 " => {
            let frame = bytes.get(20..30)?;
            if frame[3..6] != [0x9d, 0x01, 0x2a] {
                return None;
            }
            let width = u16::from_le_bytes([frame[6], frame[7]]) & 0x3fff;
            let height = u16::from_le_bytes([frame[8], frame[9]]) & 0x3fff;
            Some((width as u32, height as u32))
        }
        // Lossless: after the signature 0x2f, bit-packed 14-bit (width-1), (height-1)
        b"VP8L" => {
            let header = bytes.get(20..25)?;
            if header[0] != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes([header[1], header[2], header[3], header[4]]);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        // Extended: 24-bit (width-1), (height-1)
        b"VP8X" => {
            let header = bytes.get(24..30)?;
            let width = u32::from_le_bytes([header[0], header[1], header[2], 0]) + 1;
            let height = u32::from_le_bytes([header[3], header[4], header[5], 0]) + 1;
            Some((width, height))
        }
        _ => None,
    }
}

/// Verify the downloaded content and, if it qualifies, convert it to a data URI
fn body_to_data_uri(content_type: Option<&str>, bytes: &[u8]) -> Result<String, String> {
    let declared = content_type
        .and_then(IconFormat::from_content_type)
        .ok_or_else(|| format!("unsupported content type {content_type:?}"))?;
    let actual = sniff_format(bytes).ok_or("content is not a supported image")?;
    if declared != actual {
        return Err(format!(
            "content type {} does not match the file ({})",
            declared.mime(),
            actual.mime()
        ));
    }
    match actual {
        IconFormat::Svg => {
            std::str::from_utf8(bytes).map_err(|_| "SVG is not valid UTF-8")?;
        }
        format => {
            let (width, height) =
                read_dimensions(format, bytes).ok_or("cannot read image dimensions")?;
            if width == 0
                || height == 0
                || width > MAX_SOURCE_DIMENSION
                || height > MAX_SOURCE_DIMENSION
            {
                return Err(format!("image is {width}×{height}"));
            }
        }
    }
    Ok(format!(
        "data:{};base64,{}",
        actual.mime(),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// reqwest's error text includes the full URL (with query parameters, which may be a CDN signature
/// or token), and the address after a redirect has not gone through `url_for_log` either. Remove
/// the URL and log only the error type and the underlying cause.
fn describe_request_error(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// Resolve the domain name and require every address to be public. If any one is not, reject as a
/// whole rather than picking among them.
async fn resolve_public(url: &Url) -> Result<(String, Vec<SocketAddr>), String> {
    let Some(Host::Domain(domain)) = url.host() else {
        return Err("host is not a domain".to_string());
    };
    let domain = domain.to_string();
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((domain.as_str(), 443))
        .await
        .map_err(|e| format!("DNS lookup failed: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err("DNS returned no addresses".to_string());
    }
    if let Some(addr) = addrs.iter().find(|addr| !is_public_ip(addr.ip())) {
        return Err(format!(
            "{domain} resolves to non-public address {}",
            addr.ip()
        ));
    }
    Ok((domain, addrs))
}

async fn fetch_unbounded(raw_url: &str) -> Result<String, String> {
    let mut url = parse_icon_url(raw_url).ok_or("URL is not an allowed https address")?;
    for _ in 0..=MAX_REDIRECTS {
        let (domain, addrs) = resolve_public(&url).await?;
        // Build a separate client for each hop: pin this domain name to the addresses just
        // verified
        let client = reqwest::Client::builder()
            .no_proxy()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .resolve_to_addrs(&domain, &addrs)
            .user_agent(concat!("CC-Switch/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("failed to build client: {}", describe_request_error(e)))?;
        let mut response = client
            .get(url.clone())
            .header(
                reqwest::header::ACCEPT,
                "image/png,image/jpeg,image/webp,image/svg+xml",
            )
            .send()
            .await
            .map_err(|e| format!("request failed: {}", describe_request_error(e)))?;

        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or("redirect without a Location")?;
            let next = url
                .join(location)
                .map_err(|_| "redirect Location is not a URL")?;
            url = parse_icon_url(next.as_str()).ok_or("redirect target is not allowed")?;
            continue;
        }
        if !status.is_success() {
            return Err(format!("HTTP {status}"));
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_ICON_BYTES as u64)
        {
            return Err("response is larger than 256 KB".to_string());
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("failed to read body: {}", describe_request_error(e)))?
        {
            if body.len() + chunk.len() > MAX_ICON_BYTES {
                return Err("response is larger than 256 KB".to_string());
            }
            body.extend_from_slice(&chunk);
        }
        return body_to_data_uri(content_type.as_deref(), &body);
    }
    Err("too many redirects".to_string())
}

/// Download the icon in the link and return a data URI with a verified type. The failure reason
/// only goes to the log.
pub async fn fetch_deeplink_icon(raw_url: &str) -> Option<String> {
    let result = match tokio::time::timeout(FETCH_TIMEOUT, fetch_unbounded(raw_url)).await {
        Ok(result) => result,
        Err(_) => Err("timed out".to_string()),
    };
    match result {
        Ok(data_uri) => Some(data_uri),
        Err(reason) => {
            log::info!(
                "Skipped deep link icon {}: {reason}",
                crate::url_for_log(raw_url)
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_url_shape_rules() {
        for ok in [
            "https://example.com/logo.png",
            "https://cdn.example.com/a/b.svg?v=2",
            " https://example.com/logo.png ",
        ] {
            assert!(parse_icon_url(ok).is_some(), "{ok} should be accepted");
        }
        for bad in [
            "http://example.com/logo.png",
            "https://127.0.0.1/logo.png",
            "https://2130706433/logo.png",
            "https://0x7f.1/logo.png",
            "https://[::1]/logo.png",
            "https://localhost/logo.png",
            "https://foo.localhost/logo.png",
            "https://intranet/logo.png",
            "https://user:pass@example.com/logo.png",
            "https://example.com:8443/logo.png",
            "data:image/png;base64,AAAA",
            "file:///etc/passwd",
            "",
        ] {
            assert!(parse_icon_url(bad).is_none(), "{bad} should be rejected");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_ICON_URL_LENGTH));
        assert!(parse_icon_url(&long).is_none());
    }

    #[test]
    fn only_public_addresses_pass() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "127.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.8",
            "192.168.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "2002:7f00:1::",
            "2002:c0a8:101::",
            "64:ff9b::a00:1",
        ] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(!is_public_ip(ip), "{ip} should be rejected");
        }
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "198.18.0.15",
            "198.19.255.255",
            "2606:4700::1111",
            "2400:cb00::1",
            "2002:808:808::",
            "64:ff9b::808:808",
        ] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(is_public_ip(ip), "{ip} should be accepted");
        }
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    fn jpeg_bytes(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8];
        // APP0 segment, length 16
        bytes.extend_from_slice(&[0xff, 0xe0, 0x00, 0x10]);
        bytes.extend_from_slice(&[0; 14]);
        // SOF0
        bytes.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 0x08]);
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&[3; 10]);
        bytes
    }

    fn webp_vp8x(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0".to_vec();
        bytes.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
        bytes.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
        bytes
    }

    fn webp_vp8l(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
        let bits = (width - 1) | ((height - 1) << 14);
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes
    }

    fn webp_vp8(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a".to_vec();
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes
    }

    #[test]
    fn reads_dimensions_of_each_bitmap_format() {
        assert_eq!(
            read_dimensions(IconFormat::Png, &png_bytes(64, 32)),
            Some((64, 32))
        );
        assert_eq!(
            read_dimensions(IconFormat::Jpeg, &jpeg_bytes(300, 200)),
            Some((300, 200))
        );
        assert_eq!(
            read_dimensions(IconFormat::Webp, &webp_vp8x(5000, 10)),
            Some((5000, 10))
        );
        assert_eq!(
            read_dimensions(IconFormat::Webp, &webp_vp8l(128, 96)),
            Some((128, 96))
        );
        assert_eq!(
            read_dimensions(IconFormat::Webp, &webp_vp8(48, 40)),
            Some((48, 40))
        );
    }

    #[test]
    fn body_must_match_its_content_type_and_size_limits() {
        let png = png_bytes(64, 64);
        let uri = body_to_data_uri(Some("image/png; charset=binary"), &png).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"));

        // Type and content do not match
        assert!(body_to_data_uri(Some("image/jpeg"), &png).is_err());
        assert!(body_to_data_uri(Some("application/octet-stream"), &png).is_err());
        assert!(body_to_data_uri(None, &png).is_err());
        // Declared PNG, actually GIF
        assert!(body_to_data_uri(Some("image/png"), b"GIF89a\x00\x02\x00\x02").is_err());
        // Small in size, huge width and height
        assert!(body_to_data_uri(Some("image/png"), &png_bytes(50_000, 50_000)).is_err());
        assert!(body_to_data_uri(Some("image/png"), &png_bytes(0, 10)).is_err());
        assert!(body_to_data_uri(Some("image/webp"), &webp_vp8x(5000, 10)).is_err());
        assert!(body_to_data_uri(Some("image/jpeg"), &jpeg_bytes(300, 200)).is_ok());
        // File header is truncated
        assert!(body_to_data_uri(Some("image/png"), &png[..20]).is_err());
    }

    #[test]
    fn svg_is_recognized_only_as_svg_text() {
        let svg =
            b"\xef\xbb\xbf\n<?xml version=\"1.0\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
        assert!(body_to_data_uri(Some("image/svg+xml"), svg)
            .unwrap()
            .starts_with("data:image/svg+xml;base64,"));
        assert!(body_to_data_uri(Some("image/svg+xml"), b"<html><body>hi</body></html>").is_err());
        assert!(body_to_data_uri(Some("text/html"), b"<svg/>").is_err());
        assert!(body_to_data_uri(Some("image/svg+xml"), b"<svg \xff\xfe/>").is_err());
    }

    #[tokio::test]
    async fn request_errors_leave_the_url_out_of_the_log() {
        // Connect to a local port nobody is listening on, to get a real reqwest error that
        // carries a URL
        let error = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get("http://127.0.0.1:9/logo.png?token=SECRET_TOKEN")
            .send()
            .await
            .expect_err("nothing listens on port 9");
        assert!(error.to_string().contains("SECRET_TOKEN"));

        let described = describe_request_error(error);
        assert!(!described.contains("SECRET_TOKEN"), "{described}");
        assert!(!described.contains("127.0.0.1"), "{described}");
    }

    #[tokio::test]
    async fn refuses_disallowed_urls_without_network() {
        assert_eq!(fetch_deeplink_icon("http://example.com/a.png").await, None);
        assert_eq!(fetch_deeplink_icon("https://127.0.0.1/a.png").await, None);
        assert_eq!(fetch_deeplink_icon("https://localhost/a.png").await, None);
    }
}
