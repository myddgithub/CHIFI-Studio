//! Local network media discovery (UPnP / DLNA).
//!
//! - SSDP `M-SEARCH` for MediaServer / MediaRenderer / root devices
//! - Device description → ContentDirectory `Browse` (DIDL-Lite)
//! - Item play: download `res` URL to a temp cache, then local decode
//!
//! Chromecast discovery and UPnP MediaRenderer push live in `cast`. SMB stays out of scope.

use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct UpnpDevice {
    pub name: String,
    pub location: String,
    pub usn: String,
    pub server: String,
    pub kind: String,
}

/// Run a short SSDP multicast search. Safe to call from a worker thread.
pub fn discover_upnp(timeout: Duration) -> Result<Vec<UpnpDevice>> {
    let sock = UdpSocket::bind("0.0.0.0:0").context("bind SSDP socket")?;
    sock.set_read_timeout(Some(Duration::from_millis(200)))
        .context("set read timeout")?;
    // Best-effort: join multicast group so replies addressed to 239.255.255.250 work.
    let _ = sock.join_multicast_v4(&Ipv4Addr::new(239, 255, 255, 250), &Ipv4Addr::UNSPECIFIED);
    let _ = sock.set_broadcast(true);

    let targets = [
        "urn:schemas-upnp-org:device:MediaServer:1",
        "urn:schemas-upnp-org:device:MediaRenderer:1",
        "upnp:rootdevice",
        "ssdp:all",
    ];
    let dest: SocketAddr = "239.255.255.250:1900".parse().unwrap();
    for st in targets {
        let msg = format!(
            "M-SEARCH * HTTP/1.1\r\n\
             HOST: 239.255.255.250:1900\r\n\
             MAN: \"ssdp:discover\"\r\n\
             MX: 2\r\n\
             ST: {st}\r\n\
             USER-AGENT: HiFiPlayer/0.1 UPnP/1.1\r\n\r\n"
        );
        let _ = sock.send_to(msg.as_bytes(), dest);
    }

    let deadline = Instant::now() + timeout;
    let mut by_usn: BTreeMap<String, UpnpDevice> = BTreeMap::new();
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, _from)) => {
                if let Some(dev) = parse_ssdp_reply(&buf[..n]) {
                    let key = if !dev.usn.is_empty() {
                        dev.usn.clone()
                    } else {
                        dev.location.clone()
                    };
                    if key.is_empty() {
                        continue;
                    }
                    by_usn.entry(key).or_insert(dev);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }

    let mut out: Vec<_> = by_usn.into_values().collect();
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

fn parse_ssdp_reply(bytes: &[u8]) -> Option<UpnpDevice> {
    let text = std::str::from_utf8(bytes).ok()?;
    let first = text.lines().next()?.to_ascii_uppercase();
    if !(first.contains("HTTP/1.") && (first.contains("200") || first.contains("NOTIFY"))) {
        // Some stacks reply without a clean status line — still try headers.
        if !text.to_ascii_lowercase().contains("location:") {
            return None;
        }
    }
    let mut location = String::new();
    let mut usn = String::new();
    let mut server = String::new();
    let mut st = String::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            match key.as_str() {
                "location" => location = val,
                "usn" => usn = val,
                "server" => server = val,
                "st" | "nt" => st = val,
                _ => {}
            }
        }
    }
    if location.is_empty() {
        return None;
    }
    let kind = classify(&st, &usn, &server);
    let name = friendly_name(&server, &usn, &location);
    Some(UpnpDevice {
        name,
        location,
        usn,
        server,
        kind,
    })
}

fn classify(st: &str, usn: &str, server: &str) -> String {
    let blob = format!("{st} {usn} {server}").to_ascii_lowercase();
    if blob.contains("mediaserver") {
        "MediaServer".into()
    } else if blob.contains("mediarenderer") {
        "MediaRenderer".into()
    } else if blob.contains("rootdevice") {
        "RootDevice".into()
    } else {
        "UPnP".into()
    }
}

fn friendly_name(server: &str, usn: &str, location: &str) -> String {
    if !server.is_empty() {
        // "Linux/5.x UPnP/1.0 MiniDLNA/1.3" → take last product-ish token
        if let Some(last) = server.split_whitespace().last() {
            return last.to_string();
        }
        return server.to_string();
    }
    if let Some(uuid) = usn.split("::").next() {
        if !uuid.is_empty() {
            return uuid.to_string();
        }
    }
    location.to_string()
}

/// Resolved ContentDirectory control endpoint.
#[derive(Clone, Debug)]
pub struct ContentDirectory {
    pub friendly_name: String,
    pub control_url: String,
}

#[derive(Clone, Debug)]
pub struct DidlEntry {
    pub id: String,
    pub parent_id: String,
    pub title: String,
    pub is_container: bool,
    /// First playable HTTP(S) resource, if any.
    pub res_url: Option<String>,
}

/// Fetch device XML and locate a ContentDirectory control URL.
pub fn resolve_content_directory(device_location: &str) -> Result<ContentDirectory> {
    let xml = http_get_text(device_location)?;
    let base = base_from_url(device_location);
    let friendly = xml_tag_text(&xml, "friendlyName")
        .unwrap_or_else(|| "MediaServer".into());
    // Find ContentDirectory service block.
    let lower = xml.to_ascii_lowercase();
    let needle = "urn:schemas-upnp-org:service:contentdirectory:";
    let Some(svc_idx) = lower.find(needle) else {
        bail!("no ContentDirectory service in device description");
    };
    // Search backwards for <service> then forwards for controlURL within ~2KB.
    let window_start = xml[..svc_idx].rfind("<service").unwrap_or(svc_idx);
    let window_end = (window_start + 2500).min(xml.len());
    let window = &xml[window_start..window_end];
    let control = xml_tag_text(window, "controlURL")
        .ok_or_else(|| anyhow!("ContentDirectory missing controlURL"))?;
    let control_url = resolve_url(&base, &control);
    Ok(ContentDirectory {
        friendly_name: friendly,
        control_url,
    })
}

/// Browse a container (ObjectID `"0"` = root).
pub fn browse_direct_children(cd: &ContentDirectory, object_id: &str) -> Result<Vec<DidlEntry>> {
    let oid = xml_escape(object_id);
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
 <s:Body>
  <u:Browse xmlns:u="urn:schemas-upnp-org:service:ContentDirectory:1">
   <ObjectID>{oid}</ObjectID>
   <BrowseFlag>BrowseDirectChildren</BrowseFlag>
   <Filter>*</Filter>
   <StartingIndex>0</StartingIndex>
   <RequestedCount>200</RequestedCount>
   <SortCriteria></SortCriteria>
  </u:Browse>
 </s:Body>
</s:Envelope>"#
    );
    let resp = ureq::post(&cd.control_url)
        .set(
            "Content-Type",
            "text/xml; charset=\"utf-8\"",
        )
        .set(
            "SOAPACTION",
            "\"urn:schemas-upnp-org:service:ContentDirectory:1#Browse\"",
        )
        .timeout(Duration::from_secs(8))
        .send_string(&body)
        .with_context(|| format!("Browse {}", cd.control_url))?;
    let text = resp.into_string().context("read Browse response")?;
    // Result is XML-escaped DIDL inside <Result>…</Result>
    let result_esc = xml_tag_text(&text, "Result").unwrap_or_default();
    let didl = xml_unescape(&result_esc);
    Ok(parse_didl(&didl))
}

/// Largest track kept from a UPnP server. A file of this size or more
/// without a stated length is not cached at all.
const MAX_MEDIA_BYTES: u64 = 512 * 1024 * 1024;

/// Download a remote media URL into the HiFiPlayer cache directory.
pub fn cache_media_url(url: &str, title_hint: &str) -> Result<PathBuf> {
    let dir = crate::cache::located("upnp-cache");
    fs::create_dir_all(&dir).context("create upnp-cache")?;
    let ext = guess_ext(url);
    let safe: String = title_hint
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let name = if safe.is_empty() {
        format!("track_{}", simple_hash(url))
    } else {
        format!("{safe}_{}", simple_hash(url) % 100_000)
    };
    let path = dir.join(format!("{name}{ext}"));
    // A download that ended early leaves a smaller file behind; only a file
    // recorded as complete is reused.
    let done = dir.join(format!("{name}{ext}.complete"));
    if done.is_file() && path.metadata().map(|m| m.len() > 1024).unwrap_or(false) {
        return Ok(path);
    }
    let resp = ureq::get(url)
        .timeout(Duration::from_secs(60))
        .call()
        .with_context(|| format!("GET {url}"))?;
    // The server states the length up front. If it does not, read to the end
    // and check that nothing was cut off.
    let expected: Option<u64> = resp
        .header("content-length")
        .and_then(|v| v.trim().parse().ok());
    let reader = resp.into_reader();
    let mut out = Vec::new();
    if let Err(e) = reader.take(MAX_MEDIA_BYTES).read_to_end(&mut out) {
        // Do not keep a part of a track: it would be played as the whole one.
        let _ = fs::remove_file(&path);
        return match expected {
            Some(len) => bail!(
                "download of {url} ended after {} of {len} bytes ({e})",
                out.len()
            ),
            None => Err(anyhow!("read {url}: {e}")),
        };
    }
    if out.len() < 64 {
        bail!("downloaded media too small ({} bytes)", out.len());
    }
    match expected {
        Some(len) if out.len() as u64 != len => {
            let _ = fs::remove_file(&path);
            bail!("download of {url} ended after {} of {len} bytes", out.len());
        }
        None if out.len() as u64 >= MAX_MEDIA_BYTES => {
            let _ = fs::remove_file(&path);
            bail!("{url} is larger than {} MB; not cached", MAX_MEDIA_BYTES / (1024 * 1024));
        }
        _ => {}
    }
    fs::write(&path, &out).with_context(|| format!("write {}", path.display()))?;
    fs::write(&done, b"").with_context(|| format!("write {}", done.display()))?;
    Ok(path)
}

fn http_get_text(url: &str) -> Result<String> {
    let resp = ureq::get(url)
        .timeout(Duration::from_secs(6))
        .call()
        .with_context(|| format!("GET {url}"))?;
    resp.into_string().context("response body")
}

pub(crate) fn base_from_url(url: &str) -> String {
    // http://host:port/path/desc.xml → http://host:port
    if let Some(scheme_end) = url.find("://") {
        let rest = &url[scheme_end + 3..];
        if let Some(slash) = rest.find('/') {
            return url[..scheme_end + 3 + slash].to_string();
        }
    }
    url.trim_end_matches('/').to_string()
}

pub(crate) fn resolve_url(base: &str, maybe_rel: &str) -> String {
    let t = maybe_rel.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        return t.to_string();
    }
    if t.starts_with('/') {
        format!("{base}{t}")
    } else {
        format!("{base}/{t}")
    }
}

pub(crate) fn xml_tag_text(xml: &str, tag: &str) -> Option<String> {
    // Match <tag …>text</tag> case-insensitively for the tag name.
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let open_l = open.to_ascii_lowercase();
    let close_l = close.to_ascii_lowercase();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find(&open_l) {
        let start = from + rel;
        let after_name = start + open.len();
        let gt = xml[after_name..].find('>')? + after_name;
        if xml.as_bytes().get(gt.saturating_sub(1)) == Some(&b'/') {
            from = gt + 1;
            continue; // self-closing
        }
        let content_start = gt + 1;
        let end_rel = lower[content_start..].find(&close_l)?;
        let content = &xml[content_start..content_start + end_rel];
        return Some(content.trim().to_string());
    }
    None
}

pub(crate) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn parse_didl(didl: &str) -> Vec<DidlEntry> {
    let mut out = Vec::new();
    // Split roughly on container/item open tags.
    let lower = didl.to_ascii_lowercase();
    let mut i = 0usize;
    while i < lower.len() {
        let rest = &lower[i..];
        let cont = rest.find("<container");
        let item = rest.find("<item");
        let (kind_is_c, rel) = match (cont, item) {
            (Some(c), Some(it)) if c < it => (true, c),
            (Some(c), None) => (true, c),
            (None, Some(it)) => (false, it),
            (Some(_), Some(it)) => (false, it),
            _ => break,
        };
        let abs = i + rel;
        let close_tag = if kind_is_c { "</container>" } else { "</item>" };
        let close_l = close_tag.to_ascii_lowercase();
        let Some(end_rel) = lower[abs..].find(&close_l) else {
            break;
        };
        let block = &didl[abs..abs + end_rel + close_tag.len()];
        if let Some(e) = parse_didl_block(block, kind_is_c) {
            out.push(e);
        }
        i = abs + end_rel + close_tag.len();
    }
    out
}

fn parse_didl_block(block: &str, is_container: bool) -> Option<DidlEntry> {
    let id = attr(block, "id").unwrap_or_default();
    let parent_id = attr(block, "parentID").unwrap_or_default();
    let title = xml_tag_text(block, "dc:title")
        .or_else(|| xml_tag_text(block, "title"))
        .unwrap_or_else(|| id.clone());
    let res_url = if is_container {
        None
    } else {
        first_res_url(block)
    };
    if id.is_empty() && title.is_empty() {
        return None;
    }
    Some(DidlEntry {
        id,
        parent_id,
        title,
        is_container,
        res_url,
    })
}

fn attr(block: &str, name: &str) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    let key = format!("{name}=");
    let key_l = key.to_ascii_lowercase();
    let idx = lower.find(&key_l)?;
    let after = &block[idx + key.len()..];
    let quote = after.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &after[1..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_string())
}

fn first_res_url(block: &str) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find("<res") {
        let start = from + rel;
        let gt = block[start..].find('>')? + start;
        let content_start = gt + 1;
        if let Some(end_rel) = lower[content_start..].find("</res>") {
            let url = block[content_start..content_start + end_rel].trim();
            if url.starts_with("http://") || url.starts_with("https://") {
                return Some(xml_unescape(url));
            }
            from = content_start + end_rel + 6;
            continue;
        }
        break;
    }
    None
}

fn guess_ext(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .filter(|e| e.len() <= 5)
        .unwrap_or_else(|| ".bin".into())
}

fn simple_hash(s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-request HTTP server on the loopback interface. `body` is sent
    /// with `stated` as Content-Length (they differ to simulate a transfer
    /// that ends early).
    fn serve_once(stated: usize, body: &'static [u8]) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                use std::io::{Read, Write};
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {stated}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        format!("http://{addr}/track.flac")
    }

    #[test]
    fn a_download_that_ends_early_is_not_kept() {
        let dir = std::env::temp_dir().join(format!("chifi-upnp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = crate::persist::use_test_data_dir(&dir.join("data"));
        let cache = dir.join("data").join("cache").join("upnp-cache");

        let body = vec![b'x'; 4096];
        let body: &'static [u8] = Box::leak(body.into_boxed_slice());
        let url = serve_once(8192, body);
        let err = match cache_media_url(&url, "half") {
            Ok(path) => panic!("a short download was kept as {}", path.display()),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("4096 of 8192"), "{err}");
        let left: Vec<_> = std::fs::read_dir(&cache)
            .map(|rd| rd.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "a partial file was kept: {left:?}");

        // The whole body: kept, and marked complete.
        let url = serve_once(body.len(), body);
        let path = cache_media_url(&url, "whole").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), body.len() as u64);
        assert!(cache.join(format!(
            "{}.complete",
            path.file_name().unwrap().to_string_lossy()
        ))
        .is_file());
        drop(data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_reply_smoke() {
        let raw = b"HTTP/1.1 200 OK\r\n\
LOCATION: http://192.168.1.10:8200/rootDesc.xml\r\n\
SERVER: Linux/5.15 UPnP/1.0 MiniDLNA/1.3.0\r\n\
ST: urn:schemas-upnp-org:device:MediaServer:1\r\n\
USN: uuid:abc-123::urn:schemas-upnp-org:device:MediaServer:1\r\n\r\n";
        let d = parse_ssdp_reply(raw).unwrap();
        assert!(d.location.contains("192.168.1.10"));
        assert_eq!(d.kind, "MediaServer");
        assert!(d.name.contains("MiniDLNA") || d.name.contains("uuid"));
    }

    #[test]
    fn parse_didl_smoke() {
        let didl = r#"<DIDL-Lite>
 <container id="1" parentID="0"><dc:title>Music</dc:title></container>
 <item id="42" parentID="1"><dc:title>Song</dc:title>
  <res protocolInfo="http-get:*:audio/mpeg:*">http://192.168.1.10/s.mp3</res>
 </item>
</DIDL-Lite>"#;
        let e = parse_didl(didl);
        assert_eq!(e.len(), 2);
        assert!(e[0].is_container);
        assert_eq!(e[0].title, "Music");
        assert!(!e[1].is_container);
        assert_eq!(e[1].res_url.as_deref(), Some("http://192.168.1.10/s.mp3"));
    }

    #[test]
    fn resolve_url_smoke() {
        assert_eq!(
            resolve_url("http://a:80", "/ctl"),
            "http://a:80/ctl"
        );
    }
}

