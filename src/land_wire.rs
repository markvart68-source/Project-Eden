//! Práce s městem na úrovni protobuf drátů (dávka 5).
//!
//! GET protoland vlastního města dosud celé město
//! dekódoval do `LandMessage`, přepsal `id`
//! a `allFriendActionsCount` a znovu enkódoval. U velkého
//! města je to zbytečná práce a re-enkódování navíc
//! zahodí neznámá pole novějšího klienta, která naše
//! `.proto` nezná. [`patch_own_land`] místo toho projde
//! uložené bajty jen na úrovni drátů: všechna pole kromě
//! `id` (1) a `allFriendActionsCount` (41) zkopíruje
//! beze změny (včetně neznámých) a na konec připojí nové
//! hodnoty obou polí. Drátový formát se přitom přísně
//! validuje (délky, varinty, skupiny); cokoli podezřelého
//! vrátí `None` a volající spadne zpět na dekódovací
//! cestu, která poškozené město odmítne jako dosud.
//! Zapíná se volbou `protoland_raw_enabled` (výchozí
//! vypnuté), návštěva města přítele jde dál přes
//! dekódování, protože se do něj doplňuje seznam
//! návštěvníků.
//!
//! [`minimal_town_bytes`] je vlastní minimální šablona
//! města pro nové hráče (`new_player_town_template`):
//! jen `id`, `friendData` a `userData` na úrovni 1,
//! žádný obsah cizího města.

use prost::Message;

use crate::proto::data;

/// Pole `LandMessage.id`.
const FIELD_ID: u64 = 1;
/// Pole `LandMessage.allFriendActionsCount`.
const FIELD_ALL_FRIEND_ACTIONS_COUNT: u64 = 41;
/// Největší hloubka vnoření skupin (wire type 3/4), kterou
/// ještě přijmeme; reálný klient skupiny v landu nepoužívá.
const MAX_GROUP_DEPTH: usize = 16;

/// Minimální město nového hráče: vlastní šablona serveru
/// místo kopie města jiného hráče. Jen id a úroveň 1
/// ve `friendData`/`userData`; zbytek (budovy, tutoriál,
/// měna) si klient vytvoří a uloží jako u prázdného landu.
/// Jméno se doplní, když je při registraci známé; jinak ho
/// friendData odpověď doplní z účtu jako dosud.
pub fn minimal_town_bytes(mayhem_id: &str, user_name: Option<&str>) -> Vec<u8> {
    data::LandMessage {
        id: Some(mayhem_id.to_owned()),
        friend_data: Some(data::land_message::FriendData {
            name: user_name
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            level: Some(1),
            ..Default::default()
        }),
        user_data: Some(data::land_message::UserData {
            level: Some(1),
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec()
}

/// Připraví uložené město vlastníkovi bez dekódování:
/// zkopíruje všechna pole kromě `id`
/// a `allFriendActionsCount` a připojí nové hodnoty.
/// `None` = drátový formát není v pořádku, použij
/// dekódovací cestu.
pub fn patch_own_land(
    bytes: &[u8],
    land_id: &str,
    friend_actions: &data::land_message::FriendActionCount,
) -> Option<Vec<u8>> {
    if bytes.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() + land_id.len() + 32);
    let mut pos = 0;
    while pos < bytes.len() {
        let start = pos;
        let (tag, next) = read_varint(bytes, pos)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        if field == 0 {
            return None;
        }
        pos = field_end(bytes, next, field, wire, 0)?;
        if field != FIELD_ID && field != FIELD_ALL_FRIEND_ACTIONS_COUNT {
            out.extend_from_slice(&bytes[start..pos]);
        }
    }
    push_len_field(&mut out, FIELD_ID, land_id.as_bytes());
    push_len_field(
        &mut out,
        FIELD_ALL_FRIEND_ACTIONS_COUNT,
        &friend_actions.encode_to_vec(),
    );
    Some(out)
}

/// Konec jednoho pole (za jeho hodnotou), nebo `None` při
/// poškozeném drátu. Skupiny (wire 3) se procházejí
/// rekurzivně do odpovídajícího konce skupiny (wire 4).
fn field_end(bytes: &[u8], mut pos: usize, field: u64, wire: u64, depth: usize) -> Option<usize> {
    match wire {
        // Varint.
        0 => read_varint(bytes, pos).map(|(_, next)| next),
        // 64bit.
        1 => pos.checked_add(8).filter(|end| *end <= bytes.len()),
        // Délkově prefixované.
        2 => {
            let (len, next) = read_varint(bytes, pos)?;
            let len = usize::try_from(len).ok()?;
            next.checked_add(len).filter(|end| *end <= bytes.len())
        }
        // Začátek skupiny: pole až po konec skupiny
        // se stejným číslem pole.
        3 => {
            if depth >= MAX_GROUP_DEPTH {
                return None;
            }
            loop {
                let (tag, next) = read_varint(bytes, pos)?;
                let inner_field = tag >> 3;
                let inner_wire = tag & 0x7;
                if inner_field == 0 {
                    return None;
                }
                if inner_wire == 4 {
                    return (inner_field == field).then_some(next);
                }
                pos = field_end(bytes, next, inner_field, inner_wire, depth + 1)?;
            }
        }
        // 32bit.
        5 => pos.checked_add(4).filter(|end| *end <= bytes.len()),
        // Konec skupiny mimo skupinu a neplatné wire typy.
        _ => None,
    }
}

/// Přečte varint (max 10 bajtů); `None` při useknutí
/// nebo přetečení.
fn read_varint(bytes: &[u8], pos: usize) -> Option<(u64, usize)> {
    let mut value: u64 = 0;
    for i in 0..10 {
        let byte = *bytes.get(pos + i)?;
        if i == 9 && byte > 1 {
            // Desátý bajt smí nést jen poslední bit.
            return None;
        }
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value, pos + i + 1));
        }
    }
    None
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn push_len_field(out: &mut Vec<u8>, field: u64, payload: &[u8]) {
    push_varint(out, (field << 3) | 2);
    push_varint(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn town_bytes() -> Vec<u8> {
        data::LandMessage {
            id: Some("111".to_owned()),
            friend_data: Some(data::land_message::FriendData {
                name: Some("Homer".to_owned()),
                level: Some(5),
                ..Default::default()
            }),
            all_friend_actions_count: Some(data::land_message::FriendActionCount {
                time: Some(999),
                count: Some(3),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec()
    }

    fn count(time: i64, count: i32) -> data::land_message::FriendActionCount {
        data::land_message::FriendActionCount {
            time: Some(time),
            count: Some(count),
            ..Default::default()
        }
    }

    #[test]
    fn patch_replaces_id_and_count_and_keeps_rest() {
        let patched = patch_own_land(&town_bytes(), "222", &count(1234, 7)).unwrap();
        let land = data::LandMessage::decode(&patched[..]).unwrap();
        assert_eq!(land.id.as_deref(), Some("222"));
        let friend_data = land.friend_data.unwrap();
        assert_eq!(friend_data.name.as_deref(), Some("Homer"));
        assert_eq!(friend_data.level, Some(5));
        let actions = land.all_friend_actions_count.unwrap();
        assert_eq!(actions.time, Some(1234));
        assert_eq!(actions.count, Some(7));
    }

    #[test]
    fn patch_preserves_unknown_fields() {
        // Neznámé pole 99 (varint) a 100 (délkové), jaké by
        // mohl poslat novější klient; dekódování+re-enkódování
        // by je zahodilo, raw patch je zachová.
        let mut bytes = town_bytes();
        push_varint(&mut bytes, 99 << 3);
        push_varint(&mut bytes, 4242);
        push_len_field(&mut bytes, 100, b"budoucnost");
        let patched = patch_own_land(&bytes, "111", &count(1, 1)).unwrap();
        assert!(patched.windows(10).any(|w| w == b"budoucnost"));
        // A výsledek jde pořád dekódovat jako LandMessage.
        assert!(data::LandMessage::decode(&patched[..]).is_ok());
    }

    #[test]
    fn patch_preserves_groups() {
        // Skupina pole 60 s vnořeným varint polem 1.
        let mut bytes = town_bytes();
        push_varint(&mut bytes, (60 << 3) | 3);
        push_varint(&mut bytes, 1 << 3);
        push_varint(&mut bytes, 7);
        push_varint(&mut bytes, (60 << 3) | 4);
        let patched = patch_own_land(&bytes, "111", &count(1, 1)).unwrap();
        // Skupina (začátek, vnořené pole, konec) zůstala celá.
        let mut group = Vec::new();
        push_varint(&mut group, (60 << 3) | 3);
        push_varint(&mut group, 1 << 3);
        push_varint(&mut group, 7);
        push_varint(&mut group, (60 << 3) | 4);
        assert!(
            patched
                .windows(group.len())
                .any(|window| window == group.as_slice())
        );
    }

    #[test]
    fn patch_rejects_malformed_wire() {
        // Prázdné, useknutá délka, neplatný wire typ,
        // pole 0, useknutý varint, konec skupiny bez začátku,
        // neuzavřená skupina.
        assert!(patch_own_land(&[], "111", &count(0, 0)).is_none());
        assert!(patch_own_land(&[0x12, 0xff, 0xff, 0x03, 0x01], "1", &count(0, 0)).is_none());
        assert!(patch_own_land(&[0x0e, 0x00], "1", &count(0, 0)).is_none());
        assert!(patch_own_land(&[0x00], "1", &count(0, 0)).is_none());
        assert!(patch_own_land(&[0x08, 0x80], "1", &count(0, 0)).is_none());
        assert!(patch_own_land(&[0x0c], "1", &count(0, 0)).is_none());
        let mut group = Vec::new();
        push_varint(&mut group, (60 << 3) | 3);
        push_varint(&mut group, 1 << 3);
        push_varint(&mut group, 7);
        assert!(patch_own_land(&group, "1", &count(0, 0)).is_none());
    }

    #[test]
    fn minimal_town_is_own_and_level_one() {
        let bytes = minimal_town_bytes("3042000000000001", Some("Nový hráč"));
        let land = data::LandMessage::decode(&bytes[..]).unwrap();
        assert_eq!(land.id.as_deref(), Some("3042000000000001"));
        assert_eq!(land.friend_data.as_ref().unwrap().level, Some(1));
        assert_eq!(
            land.friend_data.as_ref().unwrap().name.as_deref(),
            Some("Nový hráč")
        );
        assert_eq!(land.user_data.unwrap().level, Some(1));
        // Žádné budovy/postavy/cizí obsah.
        assert!(land.building_data.is_empty());
        assert!(land.character_data.is_empty());
        // Bez jména se jméno nevymýšlí.
        let land = data::LandMessage::decode(&minimal_town_bytes("1", None)[..]).unwrap();
        assert_eq!(land.friend_data.unwrap().name, None);
    }
}
