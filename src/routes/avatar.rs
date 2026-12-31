//! Avatary hráčů: `GET /avatar/<mayhemId>`.
//!
//! Servíruje se čtvercové PNG ve velikostech 32–512 px
//! (`?size=128`, případně segment cesty `128x128`; malé
//! hodnoty `size=1`–`5` jsou výčtové velikosti Origin
//! služby, ne pixely). Nahrané PNG/JPEG/WebP se dekóduje,
//! ořízne na čtverec a převzorkuje; při selhání dekódování
//! se servíruje výchozí PNG, nikdy původní soubor. Odpověď má
//! `ETag` (otisk obsahu) a `Cache-Control: public,
//! max-age=300`, `If-None-Match` vrací 304.
//!
//! Hráč bez vlastního obrázku dostane výchozí PNG s iniciálou,
//! takže hra ani dashboard nikdy neukážou rozbitý obrázek.
//! `GET /avatar/u/<username>` je varianta pro žebříček, kde se
//! MayhemId záměrně neposílá.
//!
//! Herní klient si avatary tahá z adresy, kterou mu server
//! přepíše v directions (`avatars.url`) a ClientConfig
//! (`OriginAvatarsUrl`) na kořen tohoto serveru – viz
//! [`super::platform`] a [`super::gameplay`]. Původní Origin
//! adresa je taky kořen hostitele bez cesty; klient si k ní
//! sám přidá `/avatar/user/<id>/avatars?size=…` (živě
//! ověřeno). Na této cestě klient nečeká obrázek, ale XML
//! seznam avatarů (Origin protokol, ověřeno proti jinému
//! serveru): z `<link>` v XML si vezme
//! `/avatar/user/<id>/avatar.jpg` a obrázek stáhne jako
//! druhý požadavek. Více ID oddělených středníkem vrátí
//! XML s více `<user>` záznamy (seznam přátel), `size` se
//! v XML kroku ignoruje. Starší základna `<server>/avatar` vedla na
//! dvojitou cestu `/avatar/avatar/user/…`, která se pro
//! už spuštěné klienty obsluhuje taky. Jiné neznámé tvary
//! cest catch-all pod `/avatar/` zaloguje (info, včetně
//! query) a pokusí se z nich vytáhnout ID hráče.
//!
//! Při `avatars_enabled = false` endpoint vrací 404 a adresy
//! pro klienta zůstávají původní EA Origin URL.

use axum::Router;
use std::collections::HashMap;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use super::common::blocking;
use crate::app::AppState;
use crate::avatar;
use crate::db::UserRecord;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/avatar", get(avatar_root))
        .route("/avatar/{*rest}", get(avatar_catch_all))
}

/// Základní URL avatar služby pro herního klienta: kořen
/// serveru bez cesty, jako původní Origin adresa. Klient
/// si k základu sám přidá `/avatar/user/<id>/avatars?…`;
/// základna s `/avatar` navíc vedla na dvojitou cestu.
/// `None`, když jsou avatary vypnuté a má zůstat původní
/// Origin adresa.
pub fn avatar_base_url(state: &AppState) -> Option<String> {
    state
        .config
        .avatars_enabled
        .then(|| format!("http://{}:{}", state.config.ip, state.config.listen_port))
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response()
}

/// ETag odpovědi: otisk obsahu v uvozovkách (silný ETag,
/// obsah je pro danou velikost deterministický).
fn etag(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("\"{:x}\"", Sha256::digest(bytes))
}

/// Obrázek s ETag/cache hlavičkami, případně 304 při
/// shodném `If-None-Match` (i `*` a slabý `W/` prefix).
fn image_response(request_headers: &HeaderMap, content_type: &str, bytes: Vec<u8>) -> Response {
    let tag = etag(&bytes);
    let not_modified = request_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|value| {
            value.split(',').any(|candidate| {
                let candidate = candidate
                    .trim()
                    .strip_prefix("W/")
                    .unwrap_or(candidate.trim());
                candidate == "*" || candidate == tag
            })
        });
    if not_modified {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, tag),
                // Krátká cache: po změně avataru se nový ukáže
                // nejpozději do 5 minut (dashboard si přidává
                // cache-buster, hra si cestu volí sama); ETag
                // pak revalidaci zlevní na 304.
                (header::CACHE_CONTROL, "public, max-age=300".to_owned()),
            ],
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::ETAG, tag),
            (header::CACHE_CONTROL, "public, max-age=300".to_owned()),
        ],
        bytes,
    )
        .into_response()
}

/// Požadovaná velikost z query (`?size=128` i `?s=`).
fn query_size(query: &HashMap<String, String>) -> Option<u32> {
    query
        .get("size")
        .or_else(|| query.get("s"))
        .and_then(|v| v.parse().ok())
}

/// Velikost ze segmentu cesty (`128x128` nebo holé `128`
/// z podporovaných velikostí), jak ji může skládat klient.
fn path_size(rest: &str) -> Option<u32> {
    rest.split('/').find_map(|segment| {
        let segment = strip_image_extension(segment);
        if let Some((width, height)) = segment.split_once('x')
            && width == height
            && let Ok(size) = width.parse::<u32>()
            && avatar::AVATAR_SIZES.contains(&size)
        {
            return Some(size);
        }
        segment
            .parse::<u32>()
            .ok()
            .filter(|size| avatar::AVATAR_SIZES.contains(size))
    })
}

/// Obrázek hráče: nahraný soubor dekódovaný jako čtvercové
/// PNG o dané straně, jinak výchozí PNG s iniciálou.
/// Nedekódovatelný nahraný soubor se nikdy neservíruje
/// v původní podobě – klient ho ve hře nezobrazil.
fn serve_avatar(
    state: &AppState,
    user: Option<&UserRecord>,
    size: u32,
    request_headers: &HeaderMap,
) -> Response {
    if let Some(mayhem_id) = user.and_then(|u| u.mayhem_id.as_deref())
        && let Some((path, kind)) = avatar::existing_avatar(&state.config.data_directory, mayhem_id)
        && let Ok(bytes) = std::fs::read(&path)
    {
        if let Some(square) = avatar::square_avatar_png(&bytes, kind, size) {
            return image_response(request_headers, "image/png", square);
        }
        tracing::warn!(
            ?kind,
            "avatar: nahraný obrázek nejde dekódovat, servíruju výchozí PNG"
        );
    }
    let username = user.and_then(|u| u.user_name.as_deref());
    image_response(
        request_headers,
        "image/png",
        avatar::default_avatar_png(username, size),
    )
}

/// XML escape pro hodnoty vkládané do seznamu avatarů
/// (ID z cesty i základna odkazu).
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Základna pro absolutní odkaz na obrázek v XML: hostitel
/// z požadavku (klient se na něj prokazatelně dostal, funguje
/// i při `ip = "0.0.0.0"`), jinak nakonfigurovaná adresa
/// serveru. Hostitel se validuje na bezpečné znaky, aby se
/// do XML nedostal cizí obsah.
fn request_base_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(host) = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|host| {
            !host.is_empty()
                && host.len() <= 255
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
        })
    {
        return format!("http://{host}");
    }
    avatar_base_url(state)
        .unwrap_or_else(|| format!("http://{}:{}", state.config.ip, state.config.listen_port))
}

/// XML seznam avatarů ve tvaru Origin služby: klient si
/// z `<link>` stáhne samotný obrázek jako druhý požadavek
/// (`/avatar/user/<id>/avatar.jpg`). Jedno `<user>` na
/// každé ID (více ID oddělených středníkem = seznam
/// přátel), prázdné ID před přihlášením dostane záznam
/// s odkazem na výchozí obrázek. `size` se v tomto kroku
/// ignoruje, rozměr řeší až obrázek.
fn origin_avatars_xml(state: &AppState, headers: &HeaderMap, ids: &[String]) -> Response {
    let base = request_base_url(state, headers);
    let mut body = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<users>");
    for id in ids {
        let link = format!("{base}/avatar/user/{id}/avatar.jpg");
        body.push_str(&format!(
            "<user><userId>{}</userId><avatar>             <avatarId>1</avatarId><orderNumber>1</orderNumber>             <isRecent>true</isRecent>             <typeId>1</typeId><typeName>premium</typeName>             <statusId>1</statusId><statusName>approved</statusName>             <galleryId>1</galleryId><galleryName>default</galleryName>             <link>{}</link></avatar></user>",
            xml_escape(id),
            xml_escape(&link),
        ));
    }
    body.push_str("</users>");
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/xml; charset=UTF-8".to_owned()),
            (
                header::CACHE_CONTROL,
                "no-cache, no-store, must-revalidate".to_owned(),
            ),
        ],
        body,
    )
        .into_response()
}

async fn avatar_root(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !state.config.avatars_enabled {
        return not_found();
    }
    let size = avatar::normalize_avatar_size(query_size(&query));
    serve_avatar(&state, None, size, &headers)
}

/// Odstraní příponu obrázku z posledního segmentu
/// (`3042....png` → `3042...`), klient ji může přidávat.
fn strip_image_extension(segment: &str) -> &str {
    for ext in [".png", ".jpg", ".jpeg", ".webp", ".svg"] {
        if let Some(stripped) = segment.strip_suffix(ext) {
            return stripped;
        }
    }
    segment
}

async fn avatar_catch_all(
    State(state): State<AppState>,
    AxumPath(rest): AxumPath<String>,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !state.config.avatars_enabled {
        return not_found();
    }
    let rest = rest.trim_matches('/').to_owned();
    let size = avatar::normalize_avatar_size(query_size(&query).or_else(|| path_size(&rest)));
    // Známé tvary: <mayhemId>[.ext] a u/<username>.
    if let Some(username) = rest.strip_prefix("u/") {
        let username =
            strip_image_extension(username.split('/').next().unwrap_or(username)).to_owned();
        return blocking(move || {
            let user = state.db.user_by_username(&username).ok().flatten();
            serve_avatar(&state, user.as_ref(), size, &headers)
        })
        .await;
    }
    if !rest.contains('/') {
        let id = strip_image_extension(&rest).to_owned();
        return blocking(move || {
            let user = state.db.user_by_mayhem_or_user_id(&id).ok().flatten();
            // I neznámé ID dostane výchozí obrázek, ne 404 –
            // hra pak neukazuje rozbitý obrázek.
            serve_avatar(&state, user.as_ref(), size, &headers)
        })
        .await;
    }
    // Origin tvar herního klienta:
    // /avatar/user/<id>/avatars?size=… (rest je bez
    // úvodního /avatar), legacy dvojitá cesta ze starší
    // základny /avatar/avatar/user/<id>/avatars a prázdné
    // ID před přihlášením (/avatar/user//avatars) – to
    // dostane XML s odkazem na výchozí obrázek, ne 404 ani
    // log o neznámém formátu.
    let origin_rest = rest.strip_prefix("avatar/").unwrap_or(&rest);
    if let Some(after_user) = origin_rest.strip_prefix("user/") {
        let mut segments = after_user.split('/');
        let id_segment = segments.next().unwrap_or("");
        match segments.next() {
            // První krok Origin protokolu: XML seznam
            // avatarů s odkazem na obrázek, ne obrázek
            // samotný. Více ID oddělených středníkem =
            // seznam přátel, prázdné ID před přihlášením
            // dostane záznam s výchozím obrázkem.
            Some("avatars") => {
                let mut ids: Vec<String> = id_segment
                    .split(';')
                    .take(100)
                    .map(|id| strip_image_extension(id.trim()).to_owned())
                    .collect();
                if ids.is_empty() {
                    ids.push(String::new());
                }
                return origin_avatars_xml(&state, &headers, &ids);
            }
            // Druhý krok: samotný obrázek z odkazu v XML.
            // Čtvercové PNG 256x256 (i pro účet bez avataru
            // výchozí obrázek, ne 404), obsah image/png i
            // pod názvem avatar.jpg.
            Some("avatar.jpg") => {
                let id = strip_image_extension(id_segment).to_owned();
                return blocking(move || {
                    let user = if id.is_empty() {
                        None
                    } else {
                        state.db.user_by_mayhem_or_user_id(&id).ok().flatten()
                    };
                    serve_avatar(&state, user.as_ref(), avatar::DEFAULT_AVATAR_SIZE, &headers)
                })
                .await;
            }
            _ => {}
        }
    }
    // Neznámý tvar cesty = nejspíš herní klient ve formátu
    // Origin avatar služby. Zaloguj přesnou cestu i query,
    // ať formát při reálném testu vidíme v konzoli/logu,
    // a zkus z ní vytáhnout ID hráče.
    let full = uri
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| uri.path().to_owned());
    tracing::info!(
        path = %full,
        "avatar: neznámý formát cesty (herní klient?), zkouším vytáhnout ID hráče"
    );
    blocking(move || {
        for candidate in avatar::id_candidates(&full) {
            if let Ok(Some(user)) = state.db.user_by_mayhem_or_user_id(&candidate) {
                return serve_avatar(&state, Some(&user), size, &headers);
            }
        }
        serve_avatar(&state, None, size, &headers)
    })
    .await
}
