use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::error::Error;

const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
const MS_PROFILE: &str = "606624d44113";
const MS_ORG: &str = "y6jn8c31";
const MS_INSTANCE: &str = "560dc9f3-1aa5-4a2f-b63c-9e18f8d0e175";

#[derive(Clone, Debug)]
pub struct Product {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub releases: Vec<String>,
    pub editions: Vec<String>,
    pub languages: Vec<String>,
    pub archs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub product: String,
    pub release: Option<String>,
    pub edition: Option<String>,
    pub language: Option<String>,
    pub arch: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub url: String,
    pub file_name: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct DownloadProgress {
    pub bytes: u64,
    pub total: Option<u64>,
    pub rate: f64,
    pub verifying: bool,
}

struct WinRelease {
    name: &'static str,
    edition: &'static str,
    ids: &'static [(&'static str, u32)],
    page: &'static str,
}

const WINDOWS: [(&str, &[WinRelease]); 2] = [
    (
        "windows11",
        &[WinRelease {
            name: "26H2 (Build 26300.9457 - 2026.09)",
            edition: "Windows 11 Home/Pro/Edu",
            ids: &[("x64", 3813), ("ARM64", 3816)],
            page: "windows11",
        }],
    ),
    (
        "windows10",
        &[WinRelease {
            name: "22H2 v1 (Build 19045.2965 - 2023.05)",
            edition: "Windows 10 Home/Pro/Edu",
            ids: &[("x64", 2618)],
            page: "windows10ISO",
        }],
    ),
];

pub fn products() -> Vec<Product> {
    [
        ("windows11", "Windows 11"),
        ("windows10", "Windows 10"),
        ("ubuntu-desktop", "Ubuntu Desktop"),
        ("ubuntu-server", "Ubuntu Server"),
        ("kubuntu", "Kubuntu"),
        ("xubuntu", "Xubuntu"),
        ("mint", "Linux Mint"),
        ("debian-live", "Debian Live"),
        ("debian-netinst", "Debian (netinst)"),
        ("fedora", "Fedora"),
    ]
    .into_iter()
    .map(|(id, name)| Product { id: id.into(), name: name.into() })
    .collect()
}

#[allow(deprecated)]
fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .user_agent(UA)
        .http_status_as_error(false)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::Rustls)
                .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
                .build(),
        )
        .build();
    ureq::Agent::new_with_config(config)
}

fn get_text(url: &str, referer: Option<&str>) -> Result<String, Error> {
    crate::log!("GET {}", url.split('?').next().unwrap_or(url));
    let mut req = agent().get(url);
    if let Some(r) = referer {
        req = req.header("Referer", r);
    }
    let mut resp = req.call().map_err(|e| Error::System(format!("Cannot reach {}: {e}", host(url))))?;
    let status = resp.status().as_u16();
    if status == 429 {
        return Err(Error::System(format!("{} asked us to slow down (HTTP 429). Try again in a few minutes.", host(url))));
    }
    if !(200..300).contains(&status) {
        return Err(Error::System(format!("{} answered HTTP {status} for {}", host(url), url.split('?').next().unwrap_or(url))));
    }
    let bytes = resp
        .body_mut()
        .with_config()
        .limit(16 << 20)
        .read_to_vec()
        .map_err(|e| Error::System(format!("Cannot read the answer from {}: {e}", host(url))))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn host(url: &str) -> &str {
    url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url)
}

fn cache() -> &'static Mutex<HashMap<String, String>> {
    static C: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached(url: &str) -> Result<String, Error> {
    if let Some(v) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(url) {
        return Ok(v.clone());
    }
    let v = get_text(url, None)?;
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(url.to_string(), v.clone());
    Ok(v)
}

fn json(text: &str) -> Result<serde_json::Value, Error> {
    serde_json::from_str(text).map_err(|e| Error::System(format!("Unexpected answer from the download server: {e}")))
}

struct MsSession {
    id: String,
    skus: Vec<(String, String)>,
}

fn ms_sessions() -> &'static Mutex<HashMap<u32, MsSession>> {
    static S: OnceLock<Mutex<HashMap<u32, MsSession>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn uuid4() -> String {
    let mut b = [0u8; 16];
    if File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        b = xxhash_rust::xxh3::xxh3_128(&t.to_le_bytes()).to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn find_between<'a>(s: &'a str, start: &str, end: char) -> Option<&'a str> {
    let i = s.find(start)? + start.len();
    let rest = &s[i..];
    let j = rest.find(end)?;
    Some(&rest[..j])
}

fn ms_open(edition: u32) -> Result<(), Error> {
    if ms_sessions().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&edition) {
        return Ok(());
    }
    let sid = uuid4();
    get_text(&format!("https://vlscppe.microsoft.com/tags?org_id={MS_ORG}&session_id={sid}"), None)?;
    let js = get_text(&format!("https://ov-df.microsoft.com/mdt.js?instanceId={MS_INSTANCE}&PageId=si&session_id={sid}"), None)?;
    let w = js
        .split(['?', '&'])
        .find_map(|p| p.strip_prefix("w="))
        .map(|v| v.chars().take_while(|c| c.is_ascii_hexdigit()).collect::<String>())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::System("Microsoft's download page changed (no session token). Use the browser instead.".into()))?;
    let rticks = find_between(&js, "rticks=\"", '"')
        .map(|v| v.trim_start_matches('+').to_string())
        .ok_or_else(|| Error::System("Microsoft's download page changed (no session tick). Use the browser instead.".into()))?;
    let mdt = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    get_text(
        &format!("https://ov-df.microsoft.com/?session_id={sid}&CustomerId={MS_INSTANCE}&PageId=si&w={w}&mdt={mdt}&rticks={rticks}"),
        None,
    )?;
    let url = format!(
        "https://www.microsoft.com/software-download-connector/api/getskuinformationbyproductedition?profile={MS_PROFILE}&productEditionId={edition}&SKU=undefined&friendlyFileName=undefined&Locale=en-US&sessionID={sid}"
    );
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2));
        }
        let v = json(&get_text(&url, None)?)?;
        if let Some(errs) = v.get("Errors").and_then(|e| e.as_array()).filter(|a| !a.is_empty()) {
            last = errs[0].get("Value").and_then(|x| x.as_str()).unwrap_or("error").to_string();
            continue;
        }
        let skus: Vec<(String, String)> = v
            .get("Skus")
            .and_then(|s| s.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|s| Some((s.get("Language")?.as_str()?.to_string(), s.get("Id")?.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        if !skus.is_empty() {
            crate::log!("Microsoft: {} languages for edition {edition}", skus.len());
            ms_sessions().lock().unwrap_or_else(|e| e.into_inner()).insert(edition, MsSession { id: sid, skus });
            return Ok(());
        }
    }
    Err(Error::System(format!("Microsoft did not list the languages: {last}")))
}

fn win_release(product: &str, release: Option<&str>) -> Option<&'static WinRelease> {
    let list = WINDOWS.iter().find(|(p, _)| *p == product)?.1;
    match release {
        Some(r) => list.iter().find(|w| w.name == r),
        None => list.first(),
    }
}

struct Distro {
    base: &'static str,
    file: fn(&str, &str) -> Option<bool>,
}

fn ubuntu_versions(base: &str) -> Result<Vec<String>, Error> {
    let html = cached(base)?;
    let mut out: Vec<String> = html
        .split("href=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| {
            let parts: Vec<&str> = s.split('.').collect();
            parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    out.sort_by(|a, b| version_key(b).cmp(&version_key(a)));
    out.dedup();
    Ok(out)
}

fn version_key(v: &str) -> Vec<u64> {
    v.split(['.', '-', '_']).map(|p| p.parse().unwrap_or(0)).collect()
}

fn sums(url: &str) -> Result<Vec<(String, String)>, Error> {
    let text = cached(url)?;
    Ok(text
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let sum = it.next()?;
            let name = it.next()?.trim_start_matches('*');
            (sum.len() == 64 && sum.chars().all(|c| c.is_ascii_hexdigit())).then(|| (sum.to_ascii_lowercase(), name.to_string()))
        })
        .collect())
}

fn distro(id: &str) -> Option<Distro> {
    let d = match id {
        "ubuntu-desktop" => Distro { base: "https://releases.ubuntu.com/", file: |n, a| Some(n.contains("-desktop-") && n.ends_with(&format!("{a}.iso"))) },
        "ubuntu-server" => Distro { base: "https://releases.ubuntu.com/", file: |n, a| Some(n.contains("-live-server-") && n.ends_with(&format!("{a}.iso"))) },
        "kubuntu" => Distro { base: "https://cdimage.ubuntu.com/kubuntu/releases/", file: |n, a| Some(n.contains("-desktop-") && n.ends_with(&format!("{a}.iso"))) },
        "xubuntu" => Distro { base: "https://cdimage.ubuntu.com/xubuntu/releases/", file: |n, a| Some(n.contains("-desktop-") && n.ends_with(&format!("{a}.iso"))) },
        _ => return None,
    };
    Some(d)
}

fn ubuntu_sums_url(d: &Distro, release: &str) -> String {
    if d.base.contains("cdimage") { format!("{}{release}/release/SHA256SUMS", d.base) } else { format!("{}{release}/SHA256SUMS", d.base) }
}

fn ubuntu_file_url(d: &Distro, release: &str, file: &str) -> String {
    if d.base.contains("cdimage") { format!("{}{release}/release/{file}", d.base) } else { format!("{}{release}/{file}", d.base) }
}

fn ubuntu_iso(d: &Distro, n: &str) -> bool {
    (d.file)(n, "amd64").unwrap_or(false) && !n.contains("-beta") && !n.contains("-snapshot")
}

fn ubuntu_has_iso(d: &Distro, release: &str) -> bool {
    sums(&ubuntu_sums_url(d, release)).map(|s| s.iter().any(|(_, n)| ubuntu_iso(d, n))).unwrap_or(false)
}

fn debian_dir(product: &str) -> &'static str {
    if product == "debian-live" {
        "https://cdimage.debian.org/debian-cd/current-live/amd64/iso-hybrid/"
    } else {
        "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/"
    }
}

fn fedora_releases() -> Result<Vec<serde_json::Value>, Error> {
    let v = json(&cached("https://fedoraproject.org/releases.json")?)?;
    Ok(v.as_array().cloned().unwrap_or_default())
}

fn mint_versions() -> Result<Vec<String>, Error> {
    let html = cached("https://pub.linuxmint.io/stable/")?;
    let mut out: Vec<String> = html
        .split("href=\"")
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.') && s.contains(|c: char| c.is_ascii_digit()))
        .collect();
    out.sort_by(|a, b| version_key(b).cmp(&version_key(a)));
    out.dedup();
    out.truncate(3);
    Ok(out)
}

pub fn options(choice: &Choice) -> Result<Options, Error> {
    let p = choice.product.as_str();
    let mut o = Options::default();
    if let Some(list) = WINDOWS.iter().find(|(id, _)| *id == p).map(|(_, l)| *l) {
        o.releases = list.iter().map(|w| w.name.to_string()).collect();
        let Some(w) = win_release(p, choice.release.as_deref()) else { return Ok(o) };
        o.editions = vec![w.edition.to_string()];
        o.archs = w.ids.iter().map(|(a, _)| a.to_string()).collect();
        if choice.edition.is_some() {
            let id = w.ids[0].1;
            ms_open(id)?;
            let s = ms_sessions().lock().unwrap_or_else(|e| e.into_inner());
            o.languages = s.get(&id).map(|m| m.skus.iter().map(|(l, _)| l.clone()).collect()).unwrap_or_default();
        }
        return Ok(o);
    }
    if let Some(d) = distro(p) {
        let versions = ubuntu_versions(d.base)?;
        o.releases = versions.into_iter().filter(|r| ubuntu_has_iso(&d, r)).take(4).collect();
        o.editions = vec!["Desktop".into()];
        o.languages = vec!["English (all languages installable)".into()];
        o.archs = vec!["x64".into()];
        if p == "ubuntu-server" {
            o.editions = vec!["Live server".into()];
        }
        return Ok(o);
    }
    match p {
        "mint" => {
            o.releases = mint_versions()?;
            o.editions = vec!["Cinnamon".into(), "MATE".into(), "Xfce".into()];
            o.languages = vec!["English (all languages installable)".into()];
            o.archs = vec!["x64".into()];
        }
        "debian-live" | "debian-netinst" => {
            let s = sums(&format!("{}SHA256SUMS", debian_dir(p)))?;
            let isos: Vec<&String> = s.iter().map(|(_, n)| n).filter(|n| n.ends_with(".iso")).collect();
            let version = isos.first().and_then(|n| n.split('-').find(|x| x.chars().next().is_some_and(|c| c.is_ascii_digit())));
            o.releases = version.map(|v| vec![v.to_string()]).unwrap_or_default();
            o.editions = if p == "debian-live" {
                let mut e: Vec<String> = isos
                    .iter()
                    .filter_map(|n| n.trim_end_matches(".iso").rsplit('-').next().map(|x| x.to_string()))
                    .collect();
                e.sort();
                e.dedup();
                e
            } else {
                vec!["netinst".into()]
            };
            o.languages = vec!["English (all languages installable)".into()];
            o.archs = vec!["x64".into()];
        }
        "fedora" => {
            let all = fedora_releases()?;
            let mut rel: Vec<String> = all
                .iter()
                .filter(|r| r.get("arch").and_then(|a| a.as_str()) == Some("x86_64") && r.get("variant").and_then(|a| a.as_str()) == Some("Workstation"))
                .filter_map(|r| r.get("version").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .filter(|v| !v.contains("Beta"))
                .collect();
            rel.sort_by(|a, b| version_key(b).cmp(&version_key(a)));
            rel.dedup();
            o.releases = rel;
            o.editions = vec!["Workstation".into(), "KDE Plasma".into()];
            o.languages = vec!["English (all languages installable)".into()];
            o.archs = vec!["x64".into()];
        }
        _ => return Err(Error::System(format!("Unknown product {p}"))),
    }
    Ok(o)
}

pub fn browser_page(product: &str) -> &'static str {
    match product {
        "windows11" => "https://www.microsoft.com/software-download/windows11",
        "windows10" => "https://www.microsoft.com/software-download/windows10ISO",
        "ubuntu-desktop" | "ubuntu-server" => "https://ubuntu.com/download",
        "kubuntu" => "https://kubuntu.org/download/",
        "xubuntu" => "https://xubuntu.org/download/",
        "mint" => "https://linuxmint.com/download.php",
        "debian-live" | "debian-netinst" => "https://www.debian.org/distrib/",
        _ => "https://fedoraproject.org/workstation/download",
    }
}

pub fn resolve(choice: &Choice) -> Result<Resolved, Error> {
    let p = choice.product.as_str();
    let release = choice.release.clone().ok_or_else(|| Error::System("Choose a release first.".into()))?;
    if let Some(w) = win_release(p, Some(&release)) {
        let arch = choice.arch.clone().unwrap_or_else(|| "x64".into());
        let id = w.ids.iter().find(|(a, _)| *a == arch).map(|x| x.1).unwrap_or(w.ids[0].1);
        ms_open(id)?;
        let lang = choice.language.clone().ok_or_else(|| Error::System("Choose a language first.".into()))?;
        let (sid, sku) = {
            let s = ms_sessions().lock().unwrap_or_else(|e| e.into_inner());
            let m = s.get(&id).ok_or_else(|| Error::System("The Microsoft session expired; try again.".into()))?;
            let sku = m.skus.iter().find(|(l, _)| *l == lang).map(|x| x.1.clone()).ok_or_else(|| Error::System(format!("{lang} is not offered.")))?;
            (m.id.clone(), sku)
        };
        let url = format!(
            "https://www.microsoft.com/software-download-connector/api/GetProductDownloadLinksBySku?profile={MS_PROFILE}&productEditionId=undefined&SKU={sku}&friendlyFileName=undefined&Locale=en-US&sessionID={sid}"
        );
        let v = json(&get_text(&url, Some(&format!("https://www.microsoft.com/software-download/{}", w.page)))?)?;
        if let Some(errs) = v.get("Errors").and_then(|e| e.as_array()).filter(|a| !a.is_empty()) {
            let t = errs[0].get("Type").and_then(|x| x.as_i64()).unwrap_or(0);
            let msg = errs[0].get("Value").and_then(|x| x.as_str()).unwrap_or("error");
            ms_sessions().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(Error::System(if t == 9 {
                format!("Microsoft refused this download from your network (message 715-123130, session {sid}). Use the browser instead.")
            } else {
                format!("Microsoft refused the download: {msg}")
            }));
        }
        let want = match arch.as_str() {
            "x86" => 0,
            "ARM64" => 2,
            _ => 1,
        };
        let opts = v.get("ProductDownloadOptions").and_then(|x| x.as_array()).cloned().unwrap_or_default();
        let link = opts
            .iter()
            .find(|o| o.get("DownloadType").and_then(|t| t.as_i64()) == Some(want))
            .or(opts.first())
            .and_then(|o| o.get("Uri").and_then(|u| u.as_str()))
            .ok_or_else(|| Error::System("Microsoft returned no download link.".into()))?;
        let file_name = link.split('?').next().and_then(|u| u.rsplit('/').next()).unwrap_or("Windows.iso").to_string();
        crate::log!("Microsoft link for {file_name} (valid for 24 hours)");
        return Ok(Resolved { url: link.to_string(), file_name, size: None, sha256: None, source: "Microsoft (software-download.microsoft.com)".into() });
    }
    if let Some(d) = distro(p) {
        let s = sums(&ubuntu_sums_url(&d, &release))?;
        let (sum, name) = s
            .iter()
            .find(|(_, n)| ubuntu_iso(&d, n))
            .cloned()
            .ok_or_else(|| Error::System(format!("No amd64 image listed for {release}.")))?;
        return Ok(Resolved { url: ubuntu_file_url(&d, &release, &name), file_name: name, size: None, sha256: Some(sum), source: host(d.base).to_string() });
    }
    match p {
        "mint" => {
            let ed = choice.edition.clone().unwrap_or_else(|| "Cinnamon".into()).to_ascii_lowercase();
            let base = format!("https://pub.linuxmint.io/stable/{release}/");
            let s = sums(&format!("{base}sha256sum.txt"))?;
            let (sum, name) = s
                .iter()
                .find(|(_, n)| n.contains(&format!("-{ed}-")) && n.ends_with("64bit.iso"))
                .cloned()
                .ok_or_else(|| Error::System(format!("No {ed} image listed for Mint {release}.")))?;
            Ok(Resolved { url: format!("{base}{name}"), file_name: name, size: None, sha256: Some(sum), source: "pub.linuxmint.io".into() })
        }
        "debian-live" | "debian-netinst" => {
            let dir = debian_dir(p);
            let s = sums(&format!("{dir}SHA256SUMS"))?;
            let ed = choice.edition.clone().unwrap_or_else(|| "netinst".into());
            let (sum, name) = s
                .iter()
                .find(|(_, n)| n.ends_with(&format!("-{ed}.iso")))
                .cloned()
                .ok_or_else(|| Error::System(format!("No {ed} image listed.")))?;
            Ok(Resolved { url: format!("{dir}{name}"), file_name: name, size: None, sha256: Some(sum), source: "cdimage.debian.org".into() })
        }
        "fedora" => {
            let variant = match choice.edition.as_deref() {
                Some("KDE Plasma") => "KDE",
                _ => "Workstation",
            };
            let all = fedora_releases()?;
            let r = all
                .iter()
                .find(|r| {
                    r.get("version").and_then(|v| v.as_str()) == Some(release.as_str())
                        && r.get("arch").and_then(|a| a.as_str()) == Some("x86_64")
                        && r.get("variant").and_then(|a| a.as_str()) == Some(variant)
                        && r.get("link").and_then(|l| l.as_str()).is_some_and(|l| l.ends_with(".iso"))
                })
                .ok_or_else(|| Error::System(format!("Fedora {release} {variant} is not listed.")))?;
            let link = r.get("link").and_then(|l| l.as_str()).unwrap_or_default().to_string();
            let name = link.rsplit('/').next().unwrap_or("Fedora.iso").to_string();
            Ok(Resolved {
                url: link,
                file_name: name,
                size: r.get("size").and_then(|s| s.as_str().and_then(|x| x.parse().ok()).or(s.as_u64())),
                sha256: r.get("sha256").and_then(|s| s.as_str()).map(|s| s.to_ascii_lowercase()),
                source: "fedoraproject.org".into(),
            })
        }
        _ => Err(Error::System(format!("Unknown product {p}"))),
    }
}

fn hash_file(path: &Path, h: &mut Sha256, cancel: &AtomicBool) -> Result<u64, Error> {
    let mut f = File::open(path).map_err(|e| Error::io("Cannot read the partial download", e))?;
    let mut buf = vec![0u8; 4 << 20];
    let mut n = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let k = f.read(&mut buf).map_err(|e| Error::io("Cannot read the partial download", e))?;
        if k == 0 {
            return Ok(n);
        }
        h.update(&buf[..k]);
        n += k as u64;
    }
}

pub fn fetch(r: &Resolved, dir: &Path, cancel: &AtomicBool, on_progress: &mut dyn FnMut(&DownloadProgress)) -> Result<PathBuf, Error> {
    std::fs::create_dir_all(dir).map_err(|e| Error::io(format!("Cannot create {}", dir.display()), e))?;
    let name: String = r.file_name.chars().filter(|c| !matches!(c, '/' | '\\' | '\0')).collect();
    let target = dir.join(&name);
    let part = dir.join(format!("{name}.part"));
    let mut hasher = Sha256::new();
    let mut have = if part.exists() { hash_file(&part, &mut hasher, cancel)? } else { 0 };
    crate::log!("Downloading {} from {}{}", name, r.source, if have > 0 { format!(", resuming at {have} bytes") } else { String::new() });
    let mut req = agent().get(&r.url);
    if have > 0 {
        req = req.header("Range", &format!("bytes={have}-"));
    }
    let mut resp = req.call().map_err(|e| Error::System(format!("Cannot reach {}: {e}", host(&r.url))))?;
    let status = resp.status().as_u16();
    if status == 200 && have > 0 {
        have = 0;
        hasher = Sha256::new();
    } else if status != 200 && status != 206 {
        return Err(Error::System(format!("{} answered HTTP {status}", host(&r.url))));
    }
    let len = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    let total = len.map(|l| l + have).or(r.size);
    let mut out = OpenOptions::new()
        .create(true)
        .write(true)
        .append(have > 0)
        .truncate(have == 0)
        .open(&part)
        .map_err(|e| Error::io(format!("Cannot write {}", part.display()), e))?;
    let mut body = resp.body_mut().with_config().limit(u64::MAX).reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = have;
    let t0 = Instant::now();
    let mut last = Instant::now();
    let mut window = (Instant::now(), got);
    let mut rate = 0.0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            crate::log!("Download cancelled at {got} bytes; the partial file is kept for resuming");
            return Err(Error::Cancelled);
        }
        let k = body.read(&mut buf).map_err(|e| Error::System(format!("The download was interrupted: {e}. Start it again to resume.")))?;
        if k == 0 {
            break;
        }
        out.write_all(&buf[..k]).map_err(|e| Error::io("Cannot write the download", e))?;
        hasher.update(&buf[..k]);
        got += k as u64;
        if last.elapsed() > Duration::from_millis(250) {
            let dt = window.0.elapsed().as_secs_f64();
            if dt > 1.0 {
                rate = (got - window.1) as f64 / dt;
                window = (Instant::now(), got);
            }
            on_progress(&DownloadProgress { bytes: got, total, rate, verifying: false });
            last = Instant::now();
        }
    }
    out.flush().map_err(|e| Error::io("Cannot write the download", e))?;
    drop(out);
    if let Some(t) = total {
        if got != t {
            return Err(Error::System(format!("The download stopped at {got} of {t} bytes. Start it again to resume.")));
        }
    }
    on_progress(&DownloadProgress { bytes: got, total, rate: got as f64 / t0.elapsed().as_secs_f64().max(1e-3), verifying: true });
    let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    match &r.sha256 {
        Some(want) if *want != digest => {
            let _ = std::fs::remove_file(&part);
            return Err(Error::System(format!("The download is damaged: SHA-256 {digest} does not match the published {want}. It was deleted.")));
        }
        Some(_) => crate::log!("SHA-256 {digest} matches the published checksum"),
        None => crate::log!("SHA-256 {digest} (the source publishes no checksum through its download API)"),
    }
    std::fs::rename(&part, &target).map_err(|e| Error::io("Cannot finish the download", e))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn products_and_windows_table() {
        assert!(products().iter().any(|p| p.id == "windows11"));
        let o = options(&Choice { product: "windows11".into(), ..Default::default() }).unwrap();
        assert_eq!(o.archs, vec!["x64", "ARM64"]);
        assert!(o.languages.is_empty());
        assert_eq!(version_key("24.04.3"), vec![24, 4, 3]);
        assert_eq!(find_between("a rticks=\"+123\" b", "rticks=\"", '"'), Some("+123"));
        assert_eq!(uuid4().len(), 36);
    }
}
