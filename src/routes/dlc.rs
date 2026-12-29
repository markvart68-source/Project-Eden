//! Modul 25 (část) · DLC soubory.
//!
//! Originál při `serveDlcsLocally` servíroval staticky adresář
//! `localDlcFolder` (`/dlc`) z pracovního adresáře. Tady totéž
//! plus volitelná cache: chybějící soubor se stáhne jen
//! z konfigurované `dlc_upstream_url`, uloží do lokálního
//! adresáře a příště servíruje z disku. Cesty se validují
//! proti path traversal.
//!
//! Odpovědi nesou cache validátory (`ETag`, `Last-Modified`,
//! `Cache-Control`) a podmíněné požadavky
//! (`If-None-Match` / `If-Modified-Since`) vrací `304`, aby
//! klient ani proxy nemuseli balíčky stahovat znovu. ETag je
//! záměrně slabý (`W/"velikost-mtime"`): vzniká z metadat bez
//! čtení celého balíčku a stejný soubor může odejít i gzipovaný
//! (XML/JSON/TXT), takže silný validátor by nebyl pravdivý.
//!
//! Když klient žádá index pro svou verzi
//! (`DLCIndex-v4-69-5-….zip`), který na serveru chybí, ale
//! hlavní index (`DLCIndex-Main.xml` / `.zip`) existuje,
//! obslouží se hlavní index ve formátu, který klient žádá
//! (ZIP se z XML vygeneruje v paměti), místo `404`. Klient tak
//! DLC dál stáhne podle hlavního indexu. Přesný soubor má vždy
//! přednost a při nastaveném upstreamu se nejdřív zkusí ten;
//! fallback nastupuje až po jeho selhání.

use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::app::AppState;

/// Maximální velikost staženého DLC souboru.
const MAX_DLC_BYTES: u64 = 512 * 1024 * 1024;
/// Maximální velikost hlavního indexu pro fallback v paměti
/// (generování ZIPu z XML a naopak). Indexy jsou řádově MB;
/// větší soubor se jako fallback nepoužije.
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
/// Balíčky se mění zřídka, ale provozovatel je může nahradit
/// pod stejným názvem, proto den a pak povinná revalidace
/// (podmíněný požadavek vrátí levné `304`).
const PACKAGE_CACHE_CONTROL: &str = "public, max-age=86400, must-revalidate";
/// Index určuje, co klient stáhne, proto jen krátká cache.
const INDEX_CACHE_CONTROL: &str = "public, max-age=300, must-revalidate";
/// Diagnostická hlavička odpovědi obsloužené z hlavního indexu.
const FALLBACK_HEADER: &str = "x-project-eden-dlc-index-fallback";

/// Router pro `local_dlc_folder` z konfigurace; neplatná cesta
/// (bez úvodního `/`, s `..` apod.) DLC vypne.
pub fn router(config: &crate::config::Config) -> Router<AppState> {
    let folder = config.local_dlc_folder.trim_end_matches('/');
    if !config.serve_dlcs_locally || !valid_folder(folder) {
        if config.serve_dlcs_locally {
            tracing::warn!(folder, "neplatný local_dlc_folder, DLC se neservíruje");
        }
        return Router::new();
    }
    Router::new().route(&format!("{folder}/{{*path}}"), get(serve_dlc))
}

fn valid_folder(folder: &str) -> bool {
    folder.starts_with('/')
        && folder.len() > 1
        && folder
            .split('/')
            .skip(1)
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Lokální adresář DLC (originál: `"." + localDlcFolder`).
fn dlc_dir(state: &AppState) -> PathBuf {
    state.config.dlc_directory.clone()
}

/// Bezpečná relativní cesta uvnitř DLC adresáře.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            _ => return None,
        }
    }
    if relative.as_os_str().is_empty() {
        None
    } else {
        Some(relative)
    }
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("txt") => "text/plain",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

fn extension_lower(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

/// Je název souboru DLC index? (`DLCIndex-Main.xml`,
/// `DLCIndex-v4-69-5-….zip`, `DLCIndex.zip`, bez přípony…)
fn is_index_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = match lower.rsplit_once('.') {
        Some((stem, "zip" | "xml")) => stem,
        Some(_) => return false,
        None => lower.as_str(),
    };
    stem == "dlcindex" || stem.starts_with("dlcindex-") || stem.starts_with("dlcindex_")
}

fn cache_control_for_name(name: &str) -> &'static str {
    if is_index_name(name) {
        INDEX_CACHE_CONTROL
    } else {
        PACKAGE_CACHE_CONTROL
    }
}

/// Cache validátory jedné reprezentace souboru.
#[derive(Debug, Clone)]
struct Validators {
    etag: String,
    last_modified: Option<String>,
    modified_secs: Option<i64>,
    cache_control: &'static str,
}

impl Validators {
    /// Validátory z metadat souboru. `suffix` odlišuje
    /// reprezentaci odvozenou z téhož souboru (ZIP vygenerovaný
    /// z XML indexu a naopak), aby se ETagy neshodovaly.
    fn from_metadata(
        metadata: &std::fs::Metadata,
        cache_control: &'static str,
        suffix: &str,
    ) -> Self {
        let suffix = if suffix.is_empty() {
            String::new()
        } else {
            format!("-{suffix}")
        };
        match metadata.modified().ok().and_then(modified_parts) {
            Some((secs, nanos)) => Self {
                etag: format!("W/\"{}-{secs}-{nanos}{suffix}\"", metadata.len()),
                last_modified: Some(format_http_date(secs)),
                modified_secs: Some(secs),
                cache_control,
            },
            None => Self {
                etag: format!("W/\"{}{suffix}\"", metadata.len()),
                last_modified: None,
                modified_secs: None,
                cache_control,
            },
        }
    }

    /// Validátory pro právě stažené bajty, které se nepodařilo
    /// uložit do cache (ETag z otisku obsahu).
    fn from_bytes(bytes: &[u8], cache_control: &'static str) -> Self {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        let mut hash = String::with_capacity(32);
        for byte in &digest[..16] {
            hash.push_str(&format!("{byte:02x}"));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .ok();
        Self {
            etag: format!("W/\"{hash}\""),
            last_modified: now.map(format_http_date),
            modified_secs: now,
            cache_control,
        }
    }

    fn apply(&self, response: &mut Response) {
        let headers = response.headers_mut();
        if let Ok(value) = HeaderValue::from_str(&self.etag) {
            headers.insert(header::ETAG, value);
        }
        if let Some(last_modified) = &self.last_modified
            && let Ok(value) = HeaderValue::from_str(last_modified)
        {
            headers.insert(header::LAST_MODIFIED, value);
        }
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(self.cache_control),
        );
    }

    fn not_modified_response(&self) -> Response {
        metrics::counter!("dlc_requests_total", "result" => "not_modified").increment(1);
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        self.apply(&mut response);
        response
    }
}

/// (sekundy od epochy, nanosekundy v rámci sekundy) času změny.
fn modified_parts(time: std::time::SystemTime) -> Option<(i64, u32)> {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => Some((duration.as_secs() as i64, duration.subsec_nanos())),
        Err(err) => {
            // Čas před epochou: zaokrouhlit dolů na celé sekundy,
            // aby Last-Modified nikdy nebyl v budoucnu vůči mtime.
            let duration = err.duration();
            let secs = duration.as_secs() as i64;
            if duration.subsec_nanos() == 0 {
                Some((-secs, 0))
            } else {
                Some((-secs - 1, 1_000_000_000 - duration.subsec_nanos()))
            }
        }
    }
}

/// Slabé porovnání ETagů podle RFC 9110: `*`, seznam hodnot
/// i prefix `W/` na kterékoli straně.
fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let etag = etag.strip_prefix("W/").unwrap_or(etag);
    if_none_match.split(',').any(|candidate| {
        let candidate = candidate.trim();
        candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
    })
}

/// Má podmíněný požadavek vrátit `304`? `If-None-Match` má
/// přednost před `If-Modified-Since`; neplatné datum se
/// ignoruje (pošle se plná odpověď).
fn is_not_modified(headers: &HeaderMap, validators: &Validators) -> bool {
    let mut saw_if_none_match = false;
    for value in headers.get_all(header::IF_NONE_MATCH) {
        saw_if_none_match = true;
        if value
            .to_str()
            .is_ok_and(|text| etag_matches(text, &validators.etag))
        {
            return true;
        }
    }
    if saw_if_none_match {
        return false;
    }
    let Some(modified_secs) = validators.modified_secs else {
        return false;
    };
    headers
        .get(header::IF_MODIFIED_SINCE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_http_date)
        .is_some_and(|since| since >= modified_secs)
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) ze sekund
/// od epochy, bez další závislosti.
fn format_http_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    // 1970-01-01 byl čtvrtek (index 4 při neděli = 0).
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let (year, month, day) = civil_from_days(days);
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        MONTHS[(month - 1) as usize],
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    )
}

/// Parsování HTTP data: IMF-fixdate a pro úplnost i starší
/// RFC 850 a asctime formáty, které RFC 9110 vyžaduje umět
/// přečíst. Neplatné datum (včetně 30. února) vrátí `None`.
fn parse_http_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    let (day, month_name, year, time) = match parts.as_slice() {
        // Sun, 06 Nov 1994 08:49:37 GMT
        [_, day, month, year, time, "GMT"] => {
            (day.parse().ok()?, *month, year.parse().ok()?, *time)
        }
        // Sunday, 06-Nov-94 08:49:37 GMT
        [_, date, time, "GMT"] => {
            let mut fields = date.split('-');
            let day = fields.next()?.parse().ok()?;
            let month = fields.next()?;
            let short_year: i64 = fields.next()?.parse().ok()?;
            if fields.next().is_some() {
                return None;
            }
            let year = if short_year >= 70 {
                1900 + short_year
            } else {
                2000 + short_year
            };
            (day, month, year, *time)
        }
        // Sun Nov  6 08:49:37 1994
        [_, month, day, time, year] => (day.parse().ok()?, *month, year.parse().ok()?, *time),
        _ => return None,
    };
    let month = MONTHS.iter().position(|name| *name == month_name)? as i64 + 1;
    let mut time_fields = time.split(':');
    let hour: i64 = time_fields.next()?.parse().ok()?;
    let minute: i64 = time_fields.next()?.parse().ok()?;
    let second: i64 = time_fields.next()?.parse().ok()?;
    if time_fields.next().is_some()
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    // Odmítnout neexistující datum (např. 30. února), které by
    // převod tiše přenesl do dalšího měsíce.
    if civil_from_days(days) != (year, month, day) {
        return None;
    }
    Some(days * 86_400 + hour * 3600 + minute * 60 + second.min(59))
}

/// Dny od epochy -> (rok, měsíc, den); algoritmus Howarda
/// Hinnanta pro gregoriánský kalendář.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// (rok, měsíc, den) -> dny od epochy.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Obslouží lokální soubor streamovaně s cache hlavičkami,
/// případně `304`. `None`, když soubor neexistuje / není soubor.
async fn serve_local_file(
    path: &Path,
    headers: &HeaderMap,
    cache_control: &'static str,
    index_fallback: bool,
) -> Option<Response> {
    let file = tokio::fs::File::open(path).await.ok()?;
    let metadata = file.metadata().await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let validators = Validators::from_metadata(&metadata, cache_control, "");
    if is_not_modified(headers, &validators) {
        return Some(validators.not_modified_response());
    }
    metrics::counter!(
        "dlc_requests_total",
        "result" => if index_fallback { "index_fallback" } else { "cache_hit" }
    )
    .increment(1);
    // Streamovat po blocích, nečíst celý balíček do paměti;
    // Content-Length umožní klientovi průběh stahování.
    let stream = FileStream {
        file,
        buf: vec![0u8; 64 * 1024],
    };
    let mut response = Body::from_stream(stream).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(path)),
    );
    if let Ok(value) = HeaderValue::from_str(&metadata.len().to_string()) {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
    if index_fallback {
        response.headers_mut().insert(
            axum::http::HeaderName::from_static(FALLBACK_HEADER),
            HeaderValue::from_static("main-index"),
        );
    }
    validators.apply(&mut response);
    Some(response)
}

/// Najde hlavní index použitelný místo chybějícího indexu
/// klienta: nejdřív ve stejném adresáři, pak v kořeni DLC
/// a nakonec v bezprostředních podadresářích kořene (layout
/// `dlc/4.69/…`). Přednost má formát, který klient žádá,
/// pak libovolný jiný `DLCIndex-*` soubor (jiná verze).
fn find_main_index(root: &Path, relative: &Path, requested: &Path) -> Option<PathBuf> {
    let requested_ext = extension_lower(relative);
    let candidate_names: [&str; 4] = if requested_ext == "zip" {
        [
            "DLCIndex-Main.zip",
            "DLCIndex.zip",
            "DLCIndex-Main.xml",
            "DLCIndex.xml",
        ]
    } else {
        [
            "DLCIndex-Main.xml",
            "DLCIndex.xml",
            "DLCIndex-Main.zip",
            "DLCIndex.zip",
        ]
    };
    let preferred_ext = if requested_ext == "zip" { "zip" } else { "xml" };
    let other_ext = if preferred_ext == "zip" { "xml" } else { "zip" };

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(parent) = relative.parent()
        && !parent.as_os_str().is_empty()
    {
        dirs.push(root.join(parent));
    }
    dirs.push(root.to_path_buf());

    for dir in &dirs {
        if let Some(found) = find_index_in_dir(dir, &candidate_names, preferred_ext, requested) {
            return Some(found);
        }
        if let Some(found) = find_any_index_in_dir(dir, other_ext, requested) {
            return Some(found);
        }
    }

    // Layout s verzí v podadresáři: hlavní index může ležet
    // v `dlc/<verze>/`, i když klient žádá kořen (a naopak
    // už pokryly adresáře výše). Sken je omezený a jen o úroveň.
    let mut subdirs: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten().take(1024) {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                subdirs.push(entry.path());
            }
        }
    }
    subdirs.sort();
    for dir in &subdirs {
        if dirs.contains(dir) {
            continue;
        }
        if let Some(found) = find_index_in_dir(dir, &candidate_names, preferred_ext, requested) {
            return Some(found);
        }
        if let Some(found) = find_any_index_in_dir(dir, other_ext, requested) {
            return Some(found);
        }
    }
    None
}

fn find_index_in_dir(
    dir: &Path,
    candidate_names: &[&str; 4],
    preferred_ext: &str,
    requested: &Path,
) -> Option<PathBuf> {
    for name in candidate_names {
        let candidate = dir.join(name);
        if candidate != requested && candidate.is_file() {
            return Some(candidate);
        }
    }
    find_any_index_in_dir(dir, preferred_ext, requested)
}

/// Libovolný `DLCIndex-*.<ext>` v adresáři (např. index jiné
/// verze klienta); nejnovější podle mtime, při shodě podle názvu.
fn find_any_index_in_dir(dir: &Path, ext: &str, requested: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten().take(8192) {
        let path = entry.path();
        if path == requested || extension_lower(&path) != ext || !is_index_name(file_name(&path)) {
            continue;
        }
        if let Ok(metadata) = entry.metadata()
            && metadata.is_file()
        {
            let modified = metadata
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            candidates.push((modified, path));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates.into_iter().next().map(|(_, path)| path)
}

/// ZIP s hlavním indexem pro klienta, který žádá `.zip`, ale
/// na serveru je jen XML. Obsahuje `DLCIndex-Main.xml` a alias
/// podle názvu, který klient žádal (`<stem>.xml`), aby index
/// našel pod kterýmkoli z obou názvů.
fn build_index_zip(xml: &[u8], requested_stem: &str) -> Option<Vec<u8>> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer.start_file("DLCIndex-Main.xml", options).ok()?;
    writer.write_all(xml).ok()?;
    let alias = format!("{requested_stem}.xml");
    if alias != "DLCIndex-Main.xml"
        && requested_stem
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        writer.start_file(alias, options).ok()?;
        writer.write_all(xml).ok()?;
    }
    writer.finish().ok().map(Cursor::into_inner)
}

/// XML z hlavního indexu v ZIPu pro klienta, který žádá `.xml`.
/// Přednost má záznam `DLCIndex-Main.xml`, pak libovolné XML.
fn extract_index_xml(zip_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).ok()?;
    let mut chosen: Option<usize> = None;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).ok()?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().ok()?.replace('\\', "/");
        let base = name.rsplit('/').next().unwrap_or_default();
        if base.eq_ignore_ascii_case("DLCIndex-Main.xml") {
            chosen = Some(index);
            break;
        }
        if chosen.is_none() && base.to_ascii_lowercase().ends_with(".xml") {
            chosen = Some(index);
        }
    }
    let mut entry = archive.by_index(chosen?).ok()?;
    if entry.size() > MAX_INDEX_BYTES {
        return None;
    }
    let mut xml = Vec::new();
    entry
        .by_ref()
        .take(MAX_INDEX_BYTES + 1)
        .read_to_end(&mut xml)
        .ok()?;
    if xml.len() as u64 > MAX_INDEX_BYTES {
        return None;
    }
    Some(xml)
}

/// Fallback pro chybějící index klienta: hlavní index ve
/// formátu, který klient žádá. `None`, když požadavek není
/// index nebo žádný hlavní index neexistuje.
async fn serve_index_fallback(
    root: &Path,
    relative: &Path,
    requested: &Path,
    headers: &HeaderMap,
) -> Option<Response> {
    if !is_index_name(file_name(relative)) {
        return None;
    }
    let main = find_main_index(root, relative, requested)?;
    let requested_ext = extension_lower(relative);
    let main_ext = extension_lower(&main);

    if requested_ext.is_empty() || requested_ext == main_ext {
        return serve_local_file(&main, headers, INDEX_CACHE_CONTROL, true).await;
    }

    let metadata = tokio::fs::metadata(&main).await.ok()?;
    if !metadata.is_file() || metadata.len() > MAX_INDEX_BYTES {
        return None;
    }

    // Odvozená reprezentace (ZIP z XML / XML ze ZIPu) má
    // vlastní ETag, podmíněný požadavek se vyřídí bez práce.
    let (suffix, content_type_value) = match (requested_ext.as_str(), main_ext.as_str()) {
        ("zip", "xml") => ("zip", "application/zip"),
        ("xml", "zip") => ("xml", "application/xml"),
        _ => return None,
    };
    let validators = Validators::from_metadata(&metadata, INDEX_CACHE_CONTROL, suffix);
    if is_not_modified(headers, &validators) {
        return Some(validators.not_modified_response());
    }
    let main_bytes = tokio::fs::read(&main).await.ok()?;
    if main_bytes.len() as u64 > MAX_INDEX_BYTES {
        return None;
    }
    let body = if suffix == "zip" {
        let stem = relative
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        build_index_zip(&main_bytes, stem)?
    } else {
        extract_index_xml(&main_bytes)?
    };
    metrics::counter!("dlc_requests_total", "result" => "index_fallback").increment(1);
    tracing::info!(
        requested = %relative.display(),
        main_index = %main.display(),
        "chybějící DLC index obsloužen z hlavního indexu"
    );
    let length = body.len();
    let mut response = Body::from(body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type_value),
    );
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
        response.headers_mut().insert(header::CONTENT_LENGTH, value);
    }
    response.headers_mut().insert(
        axum::http::HeaderName::from_static(FALLBACK_HEADER),
        HeaderValue::from_static("main-index"),
    );
    validators.apply(&mut response);
    Some(response)
}

async fn serve_dlc(
    State(state): State<AppState>,
    UrlPath(path): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    let Some(relative) = safe_relative(&path) else {
        return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
    };
    let root = dlc_dir(&state);
    let local_path = root.join(&relative);
    let cache_control = cache_control_for_name(file_name(&relative));

    if let Some(response) = serve_local_file(&local_path, &headers, cache_control, false).await {
        return response;
    }

    // Chybí lokálně: stáhnout jen z konfigurovaného upstreamu.
    // Přesný soubor z upstreamu má přednost před index
    // fallbackem; ten nastupuje, když upstream není nastavený
    // nebo stažení selže, aby klient nedostal 404.
    let upstream = state.config.dlc_upstream_url.trim_end_matches('/');
    if upstream.is_empty() || !(upstream.starts_with("https://") || upstream.starts_with("http://"))
    {
        if let Some(response) = serve_index_fallback(&root, &relative, &local_path, &headers).await
        {
            return response;
        }
        return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
    }

    match fetch_upstream(&state, &relative, &local_path).await {
        Ok(bytes) => {
            // Validátory podle uloženého souboru, aby další
            // podmíněný požadavek trefil stejný ETag lokálně.
            let validators = match tokio::fs::metadata(&local_path).await {
                Ok(metadata) if metadata.is_file() => {
                    Validators::from_metadata(&metadata, cache_control, "")
                }
                _ => Validators::from_bytes(&bytes, cache_control),
            };
            if is_not_modified(&headers, &validators) {
                return validators.not_modified_response();
            }
            let length = bytes.len();
            let mut response = (
                StatusCode::OK,
                [(header::CONTENT_TYPE, content_type(&local_path))],
                bytes,
            )
                .into_response();
            if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
                response.headers_mut().insert(header::CONTENT_LENGTH, value);
            }
            validators.apply(&mut response);
            response
        }
        Err(error_response) => {
            if let Some(response) =
                serve_index_fallback(&root, &relative, &local_path, &headers).await
            {
                return response;
            }
            error_response
        }
    }
}

/// Stáhne chybějící soubor z konfigurovaného upstreamu a uloží
/// ho atomicky do lokální cache. Chyba vrací hotovou odpověď
/// (404 při chybě upstreamu, 502 při síťové chybě / velikosti).
async fn fetch_upstream(
    state: &AppState,
    relative: &Path,
    local_path: &Path,
) -> Result<Bytes, Response> {
    let upstream = state.config.dlc_upstream_url.trim_end_matches('/');
    let url_path = relative.to_string_lossy().replace('\\', "/");
    let url = format!("{upstream}/{url_path}");
    let response = reqwest::Client::new()
        .get(&url)
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await;
    let response = match response {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            tracing::warn!(%url, status = %response.status(), "DLC upstream vrátil chybu");
            return Err((StatusCode::NOT_FOUND, "Do'h! Error 404").into_response());
        }
        Err(err) => {
            tracing::error!(%err, %url, "stažení DLC selhalo");
            return Err((StatusCode::BAD_GATEWAY, "DLC download failed").into_response());
        }
    };
    if response
        .content_length()
        .is_some_and(|len| len > MAX_DLC_BYTES)
    {
        tracing::warn!(%url, "DLC soubor je příliš velký");
        return Err((StatusCode::BAD_GATEWAY, "DLC file too large").into_response());
    }
    let bytes = match response.bytes().await {
        Ok(bytes) if (bytes.len() as u64) <= MAX_DLC_BYTES => bytes,
        Ok(_) => return Err((StatusCode::BAD_GATEWAY, "DLC file too large").into_response()),
        Err(err) => {
            tracing::error!(%err, %url, "čtení DLC odpovědi selhalo");
            return Err((StatusCode::BAD_GATEWAY, "DLC download failed").into_response());
        }
    };

    // Uložit do cache atomicky (tmp + rename).
    if let Some(parent) = local_path.parent() {
        tokio::fs::create_dir_all(parent).await.ok();
    }
    let tmp_path = local_path.with_extension("tmp-download");
    if tokio::fs::write(&tmp_path, &bytes).await.is_ok() {
        tokio::fs::rename(&tmp_path, local_path).await.ok();
    }
    metrics::counter!("dlc_requests_total", "result" => "downloaded").increment(1);
    tracing::info!(%url, size = bytes.len(), "DLC staženo do cache");
    Ok(bytes)
}

/// Stream souboru po blocích pro DLC balíčky.
struct FileStream {
    file: tokio::fs::File,
    buf: Vec<u8>,
}

impl futures_core::Stream for FileStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        use tokio::io::AsyncRead;
        let this = &mut *self;
        let mut read_buf = tokio::io::ReadBuf::new(&mut this.buf);
        match Pin::new(&mut this.file).poll_read(cx, &mut read_buf) {
            Poll::Ready(Ok(())) => {
                let filled = read_buf.filled();
                if filled.is_empty() {
                    Poll::Ready(None)
                } else {
                    Poll::Ready(Some(Ok(Bytes::copy_from_slice(filled))))
                }
            }
            Poll::Ready(Err(err)) => Poll::Ready(Some(Err(err))),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_validated() {
        assert!(valid_folder("/dlc"));
        assert!(!valid_folder("dlc"));
        assert!(!valid_folder("/../etc"));
        assert!(!valid_folder("/"));
        assert_eq!(
            safe_relative("a/b/file.zip"),
            Some(PathBuf::from("a/b/file.zip"))
        );
        assert_eq!(safe_relative("../secret"), None);
        assert_eq!(safe_relative("/etc/passwd"), None);
        assert_eq!(safe_relative(""), None);
    }

    #[test]
    fn http_date_format_and_parse() {
        // Příklad z RFC 9110.
        assert_eq!(
            format_http_date(784_111_777),
            "Sun, 06 Nov 1994 08:49:37 GMT"
        );
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(
            parse_http_date("Sun Nov  6 08:49:37 1994"),
            Some(784_111_777)
        );
        assert_eq!(format_http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        // Přestupný rok a neplatná data.
        assert_eq!(
            parse_http_date(&format_http_date(1_709_164_800)),
            Some(1_709_164_800)
        );
        assert_eq!(parse_http_date("Sat, 30 Feb 2024 00:00:00 GMT"), None);
        assert_eq!(parse_http_date("nonsense"), None);
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 25:49:37 GMT"), None);
    }

    #[test]
    fn etag_weak_comparison() {
        let etag = "W/\"123-456-7\"";
        assert!(etag_matches(etag, etag));
        assert!(etag_matches("\"123-456-7\"", etag));
        assert!(etag_matches("\"other\", W/\"123-456-7\"", etag));
        assert!(etag_matches("*", etag));
        assert!(!etag_matches("\"other\"", etag));
        assert!(!etag_matches("", etag));
    }

    #[test]
    fn index_names_and_cache_control() {
        assert!(is_index_name("DLCIndex-Main.xml"));
        assert!(is_index_name("DLCIndex-v4-69-5-abc123.zip"));
        assert!(is_index_name("DLCIndex.zip"));
        assert!(is_index_name("dlcindex-main.xml"));
        assert!(!is_index_name("Gamescripts-r497432.zip"));
        assert!(!is_index_name("DLCIndex-Main.txt"));
        assert!(!is_index_name("MyDLCIndex-Main.xml"));
        assert_eq!(
            cache_control_for_name("DLCIndex-Main.xml"),
            INDEX_CACHE_CONTROL
        );
        assert_eq!(
            cache_control_for_name("Package-1.zip"),
            PACKAGE_CACHE_CONTROL
        );
    }

    #[test]
    fn generated_index_zip_roundtrip() {
        let xml = b"<DlcIndex><Package /></DlcIndex>";
        let zip_bytes = build_index_zip(xml, "DLCIndex-v4-69-5-abc123").unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip_bytes)).unwrap();
        let mut names: Vec<String> = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            names.push(entry.name().unwrap().into_owned());
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            assert_eq!(content, xml);
        }
        assert_eq!(
            names,
            vec![
                "DLCIndex-Main.xml".to_owned(),
                "DLCIndex-v4-69-5-abc123.xml".to_owned()
            ]
        );
        assert_eq!(extract_index_xml(&zip_bytes).unwrap(), xml);
    }
}
