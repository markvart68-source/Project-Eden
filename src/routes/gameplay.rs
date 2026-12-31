//! Modul 13 · Gameplay config (+ ClientConfig z game.index.js).
//!
//! Náhrada za `mhRoutes/gameplayconfig/gameplayconfig.controller.js`
//! a routu `protoClientConfig` z `games/game.index.js`. JSON soubory
//! se čtou z `configs_directory` (originál: `configs/` vůči cwd).

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;

use super::common::{PROTOBUF, blocking, internal_error, now_secs};
use crate::app::AppState;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(gameplay_config))
        // Klient 4.69.5 zná i /custom variantu configu
        // (native řetězec /gameplayconfig/custom); server
        // žádný vlastní custom config nemá, takže alias
        // vrací stejný GameplayConfig jako základní cesta.
        .route("/custom", get(gameplay_config))
        .route("/custom/", get(gameplay_config))
}

/// Prázdné nabídky obchodu: klient zná cestu offers/
/// a zprávu OffersResponseMessage, server žádné nabídky
/// neprodává (donuty řeší editor měn), takže prázdná
/// odpověď místo 404. Nákupy se nehádají.
pub async fn empty_offers() -> Response {
    super::common::protobuf_response(&data::OffersResponseMessage::default())
}

#[derive(Deserialize)]
struct GameplayConfigJson {
    #[serde(default)]
    item: Vec<NameValueJson>,
}

#[derive(Deserialize)]
struct NameValueJson {
    name: Option<String>,
    value: Option<String>,
}

#[derive(Deserialize)]
struct ClientConfigJson {
    #[serde(default)]
    items: Vec<ClientConfigItemJson>,
}

#[derive(Deserialize)]
struct ClientConfigItemJson {
    #[serde(rename = "clientConfigId")]
    client_config_id: Option<i32>,
    name: Option<String>,
    value: Option<String>,
}

fn protobuf_cached<M: prost::Message>(message: &M) -> Response {
    protobuf_with_cache(message, "public, max-age=3600")
}

fn protobuf_with_cache<M: prost::Message>(message: &M, cache_control: &'static str) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, PROTOBUF),
            (header::CACHE_CONTROL, cache_control),
        ],
        message.encode_to_vec(),
    )
        .into_response()
}

/// GET /mh/gameplayconfig – GameplayConfigResponse z JSON souboru.
pub async fn gameplay_config(State(state): State<AppState>) -> Response {
    blocking(move || {
        let path = state.config.configs_directory.join("GameplayConfig.json");
        let parsed: GameplayConfigJson = match state.file_cache.get_json(&path).and_then(|value| {
            serde_json::from_value((*value).clone()).map_err(|err| err.to_string())
        }) {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::error!(%err, path = %path.display(), "GameplayConfig nelze načíst");
                return internal_error();
            }
        };
        let mut items: Vec<data::NameValue> = parsed
            .item
            .into_iter()
            .map(|item| data::NameValue {
                name: item.name,
                value: item.value,
            })
            .collect();
        // Aktivní obnovený event: výslovně zadané
        // name/value položky z deskriptoru přepíšou
        // stejnojmenné položky souboru (nebo se přidají).
        // Server žádné gamescript klíče nehádá; bez
        // zadaných položek se odpověď nemění. Při zapnutém
        // restore se odpověď necachuje, aby klient po
        // začátku/konci okna nedostával hodinu starý config.
        let restore = &state.event_restore;
        if restore.is_active(now_secs()) {
            for item in &restore.gameplay_overrides {
                if let Some(existing) = items
                    .iter_mut()
                    .find(|existing| existing.name.as_deref() == Some(item.name.as_str()))
                {
                    existing.value = Some(item.value.clone());
                } else {
                    items.push(data::NameValue {
                        name: Some(item.name.clone()),
                        value: Some(item.value.clone()),
                    });
                }
            }
        }
        let message = data::GameplayConfigResponse {
            item: items,
            error: None,
        };
        if restore.enabled {
            protobuf_with_cache(&message, "no-cache")
        } else {
            protobuf_cached(&message)
        }
    })
    .await
}

/// GET /mh/games/bg_gameserver_plugin/protoClientConfig/ –
/// ClientConfigResponse z JSON souboru.
pub async fn client_config(State(state): State<AppState>) -> Response {
    blocking(move || {
        let path = state.config.configs_directory.join("ClientConfig.json");
        let parsed: ClientConfigJson = match state.file_cache.get_json(&path).and_then(|value| {
            serde_json::from_value((*value).clone()).map_err(|err| err.to_string())
        }) {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::error!(%err, path = %path.display(), "ClientConfig nelze načíst");
                return internal_error();
            }
        };
        // OriginAvatarsUrl: při zapnutých avatarech přepiš
        // EA Origin adresu na kořen tohoto serveru
        // (klient si sám přidá /avatar/user/…), jinak
        // nech původní hodnotu ze souboru.
        let avatar_url = super::avatar::avatar_base_url(&state);
        let message = data::ClientConfigResponse {
            items: parsed
                .items
                .into_iter()
                .map(|item| {
                    let value = if item.name.as_deref() == Some("OriginAvatarsUrl") {
                        avatar_url.clone().or(item.value)
                    } else {
                        item.value
                    };
                    data::client_config_response::ClientConfigItem {
                        client_config_id: item.client_config_id,
                        name: item.name,
                        value,
                    }
                })
                .collect(),
        };
        protobuf_cached(&message)
    })
    .await
}
