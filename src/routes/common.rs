//! Společné pomocné funkce herních rout (Fáze 2).
//!
//! Formáty odpovědí kopírují originál včetně překlepu „AcessToken“
//! v některých routách – herní klient na textu chyby může záviset,
//! proto se nemění.

use std::io::Read;

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use prost::Message;

use crate::app::AppState;

pub const XML: &str = "application/xml";
pub const PROTOBUF: &str = "application/x-protobuf";

/// `LAND_UPDATE_RESPONSE` originálu (včetně `\n` za deklarací).
pub const LAND_UPDATE_RESPONSE: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<WholeLandUpdateResponse/>";

pub const OK_RESOURCES_XML: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Resources><URI>OK</URI></Resources>";

/// Chybové XML ve formátu originálu:
/// `<?xml ...?><error code=".." type=".." field=".."/>`
pub fn xml_error(status: StatusCode, code: u16, kind: &str, field: &str) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><error code=\"{code}\" type=\"{kind}\" field=\"{field}\"/>"
    );
    (status, [(header::CONTENT_TYPE, XML)], body).into_response()
}

pub fn missing_token() -> Response {
    xml_error(
        StatusCode::BAD_REQUEST,
        400,
        "MISSING_VALUE",
        "nucleus_token",
    )
}

pub fn not_found_mayhem() -> Response {
    xml_error(StatusCode::NOT_FOUND, 404, "NOT_FOUND", "mayhemId")
}

/// `ERROR_BAD_TOKEN` z land.controller.js (správně „AccessToken“).
pub fn bad_token() -> Response {
    xml_error(
        StatusCode::BAD_REQUEST,
        400,
        "BAD_REQUEST",
        "Invalid AccessToken for specified MayhemId",
    )
}

/// Varianta s překlepem „AcessToken“ z currency.controller.js
/// a GET protoland – zachována kvůli kompatibilitě.
pub fn bad_token_typo() -> Response {
    xml_error(
        StatusCode::BAD_REQUEST,
        400,
        "BAD_REQUEST",
        "Invalid AcessToken for specified MayhemId",
    )
}

/// Zobrazované jméno hráče pro herní odpovědi: prázdné
/// jméno ani e-mail se jako displayName nikdy nevrací
/// (e-mail je přihlašovací údaj, ne veřejné jméno).
pub fn safe_display_name(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|name| !name.is_empty() && !name.contains('@'))
        .map(str::to_owned)
}

pub fn xml_response(body: impl Into<String>) -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, XML)], body.into()).into_response()
}

pub fn protobuf_response<M: Message>(message: &M) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, PROTOBUF)],
        message.encode_to_vec(),
    )
        .into_response()
}

pub fn protobuf_bytes(bytes: Vec<u8>) -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, PROTOBUF)], bytes).into_response()
}

/// Globální chybový handler originálu: 500 `Do'h! Error 500`.
pub fn internal_error() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Do'h! Error 500").into_response()
}

/// Token hráče z hlaviček, stejně jako originál:
/// `nucleus_token`, jinak `mh_auth_params`. Prázdná hodnota = chybí.
pub fn request_token(headers: &HeaderMap) -> Option<String> {
    for name in ["nucleus_token", "mh_auth_params"] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok())
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

/// Rozbalí tělo požadavku herního klienta.
///
/// Klient 4.69.5 posílá protobuf těla gzipovaná
/// (`Content-Encoding: gzip`); původní Express `raw()` je
/// automaticky rozbaloval (body-parser `inflate`), Axum `Bytes`
/// ne, takže gzip bajty končily v protobuf dekodéru
/// (`invalid wire type value: 7` z prvního bajtu 0x1f).
/// Podporuje gzip/x-gzip a deflate (zlib i raw), více kódování
/// v opačném pořadí a pro jistotu i gzip/zlib bez hlavičky
/// podle magic bajtů. `max_bytes` omezuje rozbalenou velikost
/// (ochrana proti zip bombě); při překročení nebo poškozeném
/// těle vrací chybu a volající nic neukládá.
pub fn decode_request_body(
    headers: &HeaderMap,
    body: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let encodings: Vec<String> = headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty() && value != "identity")
        .collect();
    let mut current = body.to_vec();
    if encodings.is_empty() {
        // Bez hlavičky rozhodnou magic bajty: gzip 1f 8b,
        // zlib 0x78 s platným kontrolním součtem hlavičky.
        if current.starts_with(&[0x1f, 0x8b]) {
            return gunzip(&current, max_bytes);
        }
        if current.len() >= 2
            && current[0] == 0x78
            && (u16::from(current[0]) * 256 + u16::from(current[1])) % 31 == 0
        {
            return inflate_zlib(&current, max_bytes);
        }
        if current.len() > max_bytes {
            return Err(format!(
                "tělo je příliš velké ({} B, limit {max_bytes} B)",
                current.len()
            ));
        }
        return Ok(current);
    }
    for encoding in encodings.iter().rev() {
        current = match encoding.as_str() {
            "gzip" | "x-gzip" => gunzip(&current, max_bytes)?,
            "deflate" => {
                inflate_zlib(&current, max_bytes).or_else(|_| inflate_raw(&current, max_bytes))?
            }
            other => return Err(format!("nepodporované Content-Encoding: {other}")),
        };
    }
    Ok(current)
}

fn read_limited(reader: impl Read, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    reader
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|err| format!("dekomprese těla selhala: {err}"))?;
    if out.len() > max_bytes {
        return Err(format!(
            "rozbalené tělo je příliš velké (limit {max_bytes} B)"
        ));
    }
    Ok(out)
}

fn gunzip(body: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    read_limited(flate2::read::MultiGzDecoder::new(body), max_bytes)
}

fn inflate_zlib(body: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    read_limited(flate2::read::ZlibDecoder::new(body), max_bytes)
}

fn inflate_raw(body: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    read_limited(flate2::read::DeflateDecoder::new(body), max_bytes)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_secs() -> i64 {
    now_ms() / 1000
}

/// ISO 8601 UTC jako `Date.toISOString()` v JS (`...T...:... .000Z`),
/// bez další závislosti. Vstup je unix čas v sekundách.
pub fn iso8601_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (hour, minute, second) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );
    // Algoritmus civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

/// Spustí synchronní logiku handleru (rusqlite + souborové IO) mimo
/// async runtime. Panika/chyba tasku → 500 jako globální handler originálu.
pub async fn blocking<F>(f: F) -> Response
where
    F: FnOnce() -> Response + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(response) => response,
        Err(err) => {
            tracing::error!(%err, "handler task selhal");
            internal_error()
        }
    }
}

/// Ověří token proti `UserAccessToken` hráče. Vrací uživatele, nebo
/// chybovou odpověď ve formátu příslušné routy originálu.
/// `typo` volí variantu „AcessToken“ (currency, GET protoland).
///
/// Tokeny vydává connect (Fáze 3); ověření proti DB je 1:1
/// podle originálu, který JWT na herních routách nekontroluje.
pub fn authenticate(
    state: &AppState,
    mayhem_id: &str,
    headers: &HeaderMap,
    typo: bool,
) -> Result<crate::db::UserRecord, Response> {
    let Some(token) = request_token(headers) else {
        return Err(missing_token());
    };
    let user = match state.db.user_by_mayhem_id(mayhem_id) {
        Ok(Some(user)) => user,
        Ok(None) => return Err(not_found_mayhem()),
        Err(err) => {
            tracing::error!(%err, mayhem_id, "dotaz na uživatele selhal");
            return Err(internal_error());
        }
    };
    if user.user_access_token.as_deref() != Some(token.as_str()) {
        return Err(if typo { bad_token_typo() } else { bad_token() });
    }
    // Tvrdý ban: ani s dříve vydaným tokenem nesmí banovaný
    // hráč volat herní API (connect login odmítá zvlášť).
    if let Ok(access) = state.db.player_access(mayhem_id)
        && access.banned
    {
        return Err(xml_error(
            StatusCode::FORBIDDEN,
            403,
            "FORBIDDEN",
            "Account banned",
        ));
    }
    Ok(user)
}

/// Token hráče z libovolné herní hlavičky: `nucleus_token`,
/// `mh_auth_params`, `Authorization: Bearer …` nebo
/// `x-auth-token` (různé endpointy klienta používají různé).
pub fn any_request_token(headers: &HeaderMap) -> Option<String> {
    if let Some(token) = request_token(headers) {
        return Some(token);
    }
    for name in ["authorization", "x-auth-token"] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let token = value.strip_prefix("Bearer ").unwrap_or(value).trim();
            if !token.is_empty() {
                return Some(token.to_owned());
            }
        }
    }
    None
}

/// Rotace/odvolání tokenu hráče (dávka 4): vygeneruje nový
/// access token i access code a atomicky je uloží (viz
/// `Database::rotate_user_credentials`), ukončí herní
/// session. Vrací nový access token, nebo `None` při chybě
/// (hráč neexistuje / DB selhala). Nový token se nikdy
/// neloguje; volající ho buď zahodí (odvolání/odhlásit
/// všude), nebo ho hráči nastaví do cookie (rotace).
pub fn rotate_player_credentials(state: &AppState, user: &crate::db::UserRecord) -> Option<String> {
    let mayhem_id = user.mayhem_id.as_deref()?;
    let user_id = user.user_id.unwrap_or_default();
    let new_token = super::connect::generate_token("AT", user_id);
    let new_code = super::connect::generate_token("AC", user_id);
    match state
        .db
        .rotate_user_credentials(mayhem_id, &new_token, &new_code)
    {
        Ok(true) => {
            if let Some(user_id) = user.user_id {
                state.sessions.end_session(&user_id.to_string());
            }
            Some(new_token)
        }
        Ok(false) => None,
        Err(err) => {
            tracing::error!(%err, mayhem_id, "rotace tokenu hráče selhala");
            None
        }
    }
}

/// Autentizace čtení přátel/pozvánek podle
/// `friend_read_auth_mode` (dávka 4): token musí patřit
/// vlastníkovi seznamu (`owner_mayhem_id`). Výchozí režim
/// `log` chybějící/cizí token jen zaloguje (bez hodnoty
/// tokenu) a požadavek povolí jako dosud; `enforce` vrací
/// 401 JSON; `off` nekontroluje. Čtení friend eventů se
/// tím neřídí – tam token vynucuje dávka 3 vždy.
pub fn check_friend_read_auth(
    state: &AppState,
    headers: &HeaderMap,
    owner_mayhem_id: &str,
    endpoint: &'static str,
) -> Result<(), Response> {
    use crate::config::FriendReadAuthMode;
    let mode = state.config.friend_read_auth_mode;
    if mode == FriendReadAuthMode::Off {
        return Ok(());
    }
    let reason = match any_request_token(headers) {
        None => Some("missing_token"),
        Some(token) => match state.db.user_by_access_token(&token) {
            Ok(Some(user)) if user.mayhem_id.as_deref() == Some(owner_mayhem_id) => None,
            Ok(Some(_)) => Some("token_of_another_player"),
            Ok(None) => Some("invalid_token"),
            Err(err) => {
                tracing::error!(%err, endpoint, "ověření tokenu čtení přátel selhalo");
                Some("lookup_failed")
            }
        },
    };
    let Some(reason) = reason else {
        return Ok(());
    };
    match mode {
        FriendReadAuthMode::Log => {
            tracing::warn!(
                endpoint,
                reason,
                owner = owner_mayhem_id,
                "čtení přátel/pozvánek bez platného tokenu vlastníka (režim log, povoluji)"
            );
            Ok(())
        }
        FriendReadAuthMode::Enforce => Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "Invalid token" })),
        )
            .into_response()),
        FriendReadAuthMode::Off => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_request_body_gzip_deflate_and_limits() {
        use std::io::Write;
        let plain = b"hello town".repeat(100);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&plain).unwrap();
        let gzipped = encoder.finish().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
        assert_eq!(
            decode_request_body(&headers, &gzipped, 1024 * 1024).unwrap(),
            plain
        );
        // I bez hlavičky podle magic bajtů.
        assert_eq!(
            decode_request_body(&HeaderMap::new(), &gzipped, 1024 * 1024).unwrap(),
            plain
        );
        // Limit rozbalené velikosti (zip bomba).
        assert!(decode_request_body(&headers, &gzipped, 16).is_err());
        // Poškozený gzip je chyba, ne panika.
        assert!(decode_request_body(&headers, &[0x1f, 0x8b, 1, 2, 3], 1024).is_err());
        // Prosté tělo beze změny, nad limitem chyba.
        assert_eq!(
            decode_request_body(&HeaderMap::new(), b"raw", 16).unwrap(),
            b"raw"
        );
        assert!(decode_request_body(&HeaderMap::new(), b"raw", 2).is_err());
    }

    #[test]
    fn iso8601_matches_js_to_iso_string() {
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601_utc(1_700_000_000), "2023-11-14T22:13:20.000Z");
        assert_eq!(iso8601_utc(1_735_689_600), "2025-01-01T00:00:00.000Z");
        // Přestupný den.
        assert_eq!(iso8601_utc(1_709_164_800), "2024-02-29T00:00:00.000Z");
    }
}
