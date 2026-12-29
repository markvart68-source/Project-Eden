//! Editor měn hráče pro admin i user dashboard.
//!
//! Donuty žijí zvlášť v [`crate::currency_store`]
//! (`donuts.txt` + `.currency`), herní peníze a speciální
//! měny přímo v městě: `LandMessage.userData.money` a
//! `LandMessage.spendablesData.spendable[]`.
//!
//! Úprava peněz/spendables mění soubor města cíleným
//! patchem raw protobuf bajtů (jen pole `userData` č. 3
//! a `spendablesData` č. 26), ne decode+encode celého
//! města přes prost – neznámá pole novějšího klienta
//! (top-level i uvnitř upravovaných zpráv) tak zůstanou
//! zachovaná. Zápis pak dělá volající přes bezpečné
//! ukládání města (validace, záloha `.bak-<čas>`,
//! atomický zápis, town cache), viz
//! `routes::dashboard_api::write_town_file`.
//!
//! Pravidla donutů sjednocená s dosavadním setDonuts
//! a bulk akcemi: `set` nastaví `balance` i
//! `total_awarded` na novou hodnotu, `add` zvýší obojí,
//! `subtract` sníží jen `balance` (min. 0);
//! `total_purchased` se nikdy nemění.

use prost::Message;
use serde::Serialize;

use crate::proto::data;

/// Operace editoru měn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Set,
    Add,
    Subtract,
    /// Jen spendables: odstranit celý typ.
    Remove,
}

impl Operation {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "set" => Some(Self::Set),
            "add" => Some(Self::Add),
            "subtract" => Some(Self::Subtract),
            "remove" => Some(Self::Remove),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Add => "add",
            Self::Subtract => "subtract",
            Self::Remove => "remove",
        }
    }
}

/// Nový zůstatek donutů (i32, nikdy pod 0, saturace nahoře).
/// `amount` je už validované volajícím (set 0..=i32::MAX,
/// add/subtract 1..=i32::MAX).
pub fn compute_donuts(current: i32, operation: Operation, amount: i64) -> i32 {
    let current = i64::from(current);
    let next = match operation {
        Operation::Set => amount,
        Operation::Add => current.saturating_add(amount),
        Operation::Subtract => current.saturating_sub(amount),
        Operation::Remove => current,
    };
    next.clamp(0, i64::from(i32::MAX)) as i32
}

/// Nový zůstatek u32 měny (peníze/spendable), nikdy pod 0,
/// saturace na `u32::MAX`.
pub fn compute_u32(current: u32, operation: Operation, amount: u64) -> u32 {
    let current = u64::from(current);
    let next = match operation {
        Operation::Set => amount,
        Operation::Add => current.saturating_add(amount),
        Operation::Subtract => current.saturating_sub(amount),
        Operation::Remove => 0,
    };
    next.min(u64::from(u32::MAX)) as u32
}

/// Jedna speciální/eventová měna hráče.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SpendableBalance {
    #[serde(rename = "type")]
    pub spendable_type: u32,
    pub amount: u32,
    #[serde(rename = "nextTime")]
    pub next_time: i64,
}

/// Měny uložené v městě.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TownCurrencies {
    pub money: u32,
    pub spendables: Vec<SpendableBalance>,
}

/// Přečte peníze a spendables z bajtů města. Chyba =
/// město nejde dekódovat (poškozené).
pub fn read_town_currencies(bytes: &[u8]) -> Result<TownCurrencies, String> {
    let land = data::LandMessage::decode(bytes).map_err(|err| err.to_string())?;
    let money = land.user_data.as_ref().and_then(|u| u.money).unwrap_or(0);
    let spendables = land
        .spendables_data
        .as_ref()
        .map(|data| {
            data.spendable
                .iter()
                .map(|element| SpendableBalance {
                    spendable_type: element.r#type.unwrap_or(0),
                    amount: element.amount.unwrap_or(0),
                    next_time: element.next_time.unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(TownCurrencies { money, spendables })
}

// --- Raw protobuf patch ---

/// Jedno pole protobuf zprávy jako rozsah bajtů.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawField {
    pub(crate) number: u32,
    pub(crate) wire_type: u32,
    /// Začátek celého pole (včetně tagu).
    pub(crate) start: usize,
    /// Začátek hodnoty (u length-delimited za délkou).
    pub(crate) value_start: usize,
    /// Konec celého pole.
    pub(crate) end: usize,
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut value: u64 = 0;
    let mut shift = 0;
    loop {
        let byte = *bytes
            .get(*pos)
            .ok_or_else(|| "useknutý varint".to_owned())?;
        *pos += 1;
        if shift >= 64 {
            return Err("varint je příliš dlouhý".to_owned());
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

/// Rozparsuje protobuf zprávu na pole (jen rozsahy, hodnoty
/// se nekopírují). Podporuje i skupiny (wire type 3/4),
/// aby neznámá pole šla přeskočit a zachovat.
pub(crate) fn parse_fields(bytes: &[u8]) -> Result<Vec<RawField>, String> {
    let mut fields = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        let start = pos;
        let key = read_varint(bytes, &mut pos)?;
        let number = u32::try_from(key >> 3).map_err(|_| "číslo pole mimo rozsah".to_owned())?;
        let wire_type = (key & 0x7) as u32;
        if number == 0 {
            return Err("pole s číslem 0".to_owned());
        }
        let value_start = match wire_type {
            0 => {
                let value_start = pos;
                read_varint(bytes, &mut pos)?;
                value_start
            }
            1 => {
                let value_start = pos;
                pos = pos
                    .checked_add(8)
                    .filter(|end| *end <= bytes.len())
                    .ok_or_else(|| "useknuté 64bit pole".to_owned())?;
                value_start
            }
            2 => {
                let len = read_varint(bytes, &mut pos)?;
                let len = usize::try_from(len).map_err(|_| "délka pole mimo rozsah".to_owned())?;
                let value_start = pos;
                pos = pos
                    .checked_add(len)
                    .filter(|end| *end <= bytes.len())
                    .ok_or_else(|| "useknuté length-delimited pole".to_owned())?;
                value_start
            }
            3 => {
                // Skupina: přeskoč vnořená pole po odpovídající
                // koncový tag (wire type 4 se stejným číslem).
                let value_start = pos;
                let mut depth = 1usize;
                while depth > 0 {
                    if pos >= bytes.len() {
                        return Err("neukončená skupina".to_owned());
                    }
                    let inner_start = pos;
                    let inner_key = read_varint(bytes, &mut pos)?;
                    let inner_number = inner_key >> 3;
                    match inner_key & 0x7 {
                        0 => {
                            read_varint(bytes, &mut pos)?;
                        }
                        1 => {
                            pos = pos
                                .checked_add(8)
                                .filter(|end| *end <= bytes.len())
                                .ok_or_else(|| "useknuté 64bit pole".to_owned())?;
                        }
                        2 => {
                            let len = read_varint(bytes, &mut pos)?;
                            let len = usize::try_from(len)
                                .map_err(|_| "délka pole mimo rozsah".to_owned())?;
                            pos = pos
                                .checked_add(len)
                                .filter(|end| *end <= bytes.len())
                                .ok_or_else(|| "useknuté length-delimited pole".to_owned())?;
                        }
                        3 => depth += 1,
                        4 => {
                            if inner_number != u64::from(number) && depth == 1 {
                                return Err("konec skupiny s jiným číslem".to_owned());
                            }
                            depth -= 1;
                        }
                        5 => {
                            pos = pos
                                .checked_add(4)
                                .filter(|end| *end <= bytes.len())
                                .ok_or_else(|| "useknuté 32bit pole".to_owned())?;
                        }
                        _ => return Err(format!("neznámý wire type u pole @{inner_start}")),
                    }
                }
                value_start
            }
            5 => {
                let value_start = pos;
                pos = pos
                    .checked_add(4)
                    .filter(|end| *end <= bytes.len())
                    .ok_or_else(|| "useknuté 32bit pole".to_owned())?;
                value_start
            }
            _ => return Err(format!("neznámý wire type {wire_type}")),
        };
        fields.push(RawField {
            number,
            wire_type,
            start,
            value_start,
            end: pos,
        });
    }
    Ok(fields)
}

fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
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

fn encode_tag(number: u32, wire_type: u32, out: &mut Vec<u8>) {
    encode_varint((u64::from(number) << 3) | u64::from(wire_type), out);
}

pub(crate) fn encode_varint_field(number: u32, value: u64, out: &mut Vec<u8>) {
    encode_tag(number, 0, out);
    encode_varint(value, out);
}

pub(crate) fn encode_len_field(number: u32, payload: &[u8], out: &mut Vec<u8>) {
    encode_tag(number, 2, out);
    encode_varint(payload.len() as u64, out);
    out.extend_from_slice(payload);
}

/// Hodnota varint pole (wire type 0).
pub(crate) fn varint_value(bytes: &[u8], field: &RawField) -> Result<u64, String> {
    let mut pos = field.value_start;
    read_varint(bytes, &mut pos)
}

/// Nahradí vnořené varint pole `number` uvnitř zprávy
/// `payload` hodnotou `value` (poslední výskyt, dřívější
/// duplicity odstraní), nebo ho na konec přidá. Ostatní
/// pole včetně neznámých zůstanou bajt od bajtu stejná.
pub(crate) fn patch_varint_field(
    payload: &[u8],
    number: u32,
    value: u64,
) -> Result<Vec<u8>, String> {
    let fields = parse_fields(payload)?;
    let mut out = Vec::with_capacity(payload.len() + 16);
    let mut replaced = false;
    // Poslední výskyt vyhrává (protobuf sémantika skalárů).
    let last = fields
        .iter()
        .rposition(|f| f.number == number && f.wire_type == 0);
    for (index, field) in fields.iter().enumerate() {
        if field.number == number && field.wire_type == 0 {
            if Some(index) == last {
                encode_varint_field(number, value, &mut out);
                replaced = true;
            }
            // Dřívější duplicity se zahodí, ať hodnota sedí.
            continue;
        }
        out.extend_from_slice(&payload[field.start..field.end]);
    }
    if !replaced {
        encode_varint_field(number, value, &mut out);
    }
    Ok(out)
}

/// Přepíše top-level length-delimited pole `number`
/// (poslední výskyt) novým payloadem, nebo ho přidá.
/// Ostatní top-level pole zůstanou beze změny.
fn patch_message_field(bytes: &[u8], number: u32, new_payload: &[u8]) -> Result<Vec<u8>, String> {
    let fields = parse_fields(bytes)?;
    let last = fields
        .iter()
        .rposition(|f| f.number == number && f.wire_type == 2);
    let mut out = Vec::with_capacity(bytes.len() + new_payload.len() + 16);
    let mut replaced = false;
    for (index, field) in fields.iter().enumerate() {
        if Some(index) == last {
            encode_len_field(number, new_payload, &mut out);
            replaced = true;
        } else {
            out.extend_from_slice(&bytes[field.start..field.end]);
        }
    }
    if !replaced {
        encode_len_field(number, new_payload, &mut out);
    }
    Ok(out)
}

/// Payload posledního výskytu top-level pole `number`.
fn last_message_payload(bytes: &[u8], number: u32) -> Result<Option<&[u8]>, String> {
    let fields = parse_fields(bytes)?;
    Ok(fields
        .iter()
        .rev()
        .find(|f| f.number == number && f.wire_type == 2)
        .map(|f| &bytes[f.value_start..f.end]))
}

/// Nastaví `userData.money` v raw městě, zbytek souboru
/// (včetně neznámých polí) zachová.
pub fn patch_money(bytes: &[u8], money: u32) -> Result<Vec<u8>, String> {
    // Nejdřív ověř, že je to platný LandMessage.
    read_town_currencies(bytes)?;
    let user_data = last_message_payload(bytes, 3)?.unwrap_or(&[]);
    let patched = patch_varint_field(user_data, 5, u64::from(money))?;
    patch_message_field(bytes, 3, &patched)
}

/// Upraví spendable typ v raw městě: `new_amount = None`
/// typ odstraní, jinak nastaví množství (a volitelně
/// `next_time`). Neexistující typ se přidá. Zbytek města
/// včetně neznámých polí zůstane zachovaný; u duplicit
/// téhož typu se množství nastaví prvnímu a ostatním
/// na 0 (odstranění maže všechny výskyty).
pub fn patch_spendable(
    bytes: &[u8],
    spendable_type: u32,
    new_amount: Option<u32>,
    next_time: Option<i64>,
) -> Result<Vec<u8>, String> {
    read_town_currencies(bytes)?;
    let top = parse_fields(bytes)?;
    // Všechny výskyty spendablesData (pole 26) – protobuf
    // je při dekódování sloučí, patch proto musí projít
    // všechny, jinak by se úprava mohla ztratit.
    let mut out = Vec::with_capacity(bytes.len() + 64);
    let mut seen_type = false;
    let mut seen_spendables = false;
    for field in &top {
        if field.number != 26 || field.wire_type != 2 {
            out.extend_from_slice(&bytes[field.start..field.end]);
            continue;
        }
        seen_spendables = true;
        let payload = &bytes[field.value_start..field.end];
        let inner = parse_fields(payload)?;
        let mut new_payload = Vec::with_capacity(payload.len() + 32);
        for element in &inner {
            if element.number != 2 || element.wire_type != 2 {
                // header i neznámá pole zachovat.
                new_payload.extend_from_slice(&payload[element.start..element.end]);
                continue;
            }
            let element_payload = &payload[element.value_start..element.end];
            let element_fields = parse_fields(element_payload)?;
            let element_type = element_fields
                .iter()
                .rev()
                .find(|f| f.number == 1 && f.wire_type == 0)
                .map(|f| varint_value(element_payload, f))
                .transpose()?
                .unwrap_or(0);
            if element_type != u64::from(spendable_type) {
                new_payload.extend_from_slice(&payload[element.start..element.end]);
                continue;
            }
            match new_amount {
                None => {
                    // Odstranění typu: výskyt se vynechá.
                    seen_type = true;
                }
                Some(amount) => {
                    let amount = if seen_type { 0 } else { amount };
                    seen_type = true;
                    let mut patched = patch_varint_field(element_payload, 2, u64::from(amount))?;
                    if let Some(next_time) = next_time
                        && amount != 0
                    {
                        patched = patch_varint_field(&patched, 3, next_time as u64)?;
                    }
                    encode_len_field(2, &patched, &mut new_payload);
                }
            }
        }
        encode_len_field(26, &new_payload, &mut out);
    }
    if !seen_type && let Some(amount) = new_amount {
        // Nový typ: přidej element do spendablesData,
        // případně celou zprávu vytvoř (s prázdnou
        // hlavičkou jako u ostatních dat města).
        let mut element = Vec::new();
        encode_varint_field(1, u64::from(spendable_type), &mut element);
        encode_varint_field(2, u64::from(amount), &mut element);
        if let Some(next_time) = next_time {
            encode_varint_field(3, next_time as u64, &mut element);
        }
        if seen_spendables {
            // Připoj element do posledního spendablesData:
            // přestav výstup tak, že poslední pole 26
            // nahradíme rozšířeným payloadem.
            let out_fields = parse_fields(&out)?;
            let last = out_fields
                .iter()
                .rposition(|f| f.number == 26 && f.wire_type == 2)
                .expect("spendablesData právě zapsáno");
            let last_field = out_fields[last];
            let mut payload = out[last_field.value_start..last_field.end].to_vec();
            encode_len_field(2, &element, &mut payload);
            let mut rebuilt = Vec::with_capacity(out.len() + element.len() + 16);
            for (index, f) in out_fields.iter().enumerate() {
                if index == last {
                    encode_len_field(26, &payload, &mut rebuilt);
                } else {
                    rebuilt.extend_from_slice(&out[f.start..f.end]);
                }
            }
            out = rebuilt;
        } else {
            let mut payload = Vec::new();
            // EntityHeader s id 0, jako mají ostatní
            // datové zprávy města.
            let mut header = Vec::new();
            encode_varint_field(1, 0, &mut header);
            encode_len_field(1, &header, &mut payload);
            encode_len_field(2, &element, &mut payload);
            encode_len_field(26, &payload, &mut out);
        }
    }
    // Výsledek musí jít dekódovat, jinak je to chyba patche.
    read_town_currencies(&out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn town_bytes() -> Vec<u8> {
        data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(data::land_message::UserData {
                level: Some(9),
                money: Some(1234),
                ..Default::default()
            }),
            spendables_data: Some(data::land_message::SpendablesData {
                header: Some(data::land_message::EntityHeader { id: Some(7) }),
                spendable: vec![
                    data::SpendableElement {
                        r#type: Some(10),
                        amount: Some(50),
                        next_time: Some(1_700_000_000),
                    },
                    data::SpendableElement {
                        r#type: Some(11),
                        amount: Some(3),
                        next_time: None,
                    },
                ],
            }),
            ..Default::default()
        }
        .encode_to_vec()
    }

    /// Přidá neznámé top-level pole (č. 999, varint i bytes)
    /// a neznámé pole dovnitř userData.
    fn with_unknown_fields(bytes: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        encode_varint_field(999, 42, &mut out);
        encode_len_field(1000, b"future-field", &mut out);
        out
    }

    #[test]
    fn compute_operations_saturate_and_floor_at_zero() {
        assert_eq!(compute_donuts(10, Operation::Set, 5), 5);
        assert_eq!(compute_donuts(10, Operation::Add, 5), 15);
        assert_eq!(compute_donuts(10, Operation::Subtract, 25), 0);
        assert_eq!(compute_donuts(i32::MAX - 1, Operation::Add, 100), i32::MAX);
        assert_eq!(compute_donuts(-50, Operation::Add, 10), 0);
        assert_eq!(compute_u32(10, Operation::Set, 5), 5);
        assert_eq!(compute_u32(10, Operation::Subtract, 25), 0);
        assert_eq!(compute_u32(u32::MAX - 1, Operation::Add, 100), u32::MAX);
    }

    #[test]
    fn read_town_currencies_parses_money_and_spendables() {
        let currencies = read_town_currencies(&town_bytes()).unwrap();
        assert_eq!(currencies.money, 1234);
        assert_eq!(currencies.spendables.len(), 2);
        assert_eq!(currencies.spendables[0].spendable_type, 10);
        assert_eq!(currencies.spendables[0].amount, 50);
        assert_eq!(currencies.spendables[0].next_time, 1_700_000_000);
        assert!(read_town_currencies(&[0xff, 0xff]).is_err());
    }

    #[test]
    fn patch_money_preserves_unknown_fields() {
        let bytes = with_unknown_fields(&town_bytes());
        let patched = patch_money(&bytes, 999_999).unwrap();
        assert_eq!(read_town_currencies(&patched).unwrap().money, 999_999);
        // Neznámá pole zůstala bajt od bajtu.
        let mut tail = Vec::new();
        encode_varint_field(999, 42, &mut tail);
        encode_len_field(1000, b"future-field", &mut tail);
        assert!(patched.ends_with(&tail));
        // Úroveň v userData se nezměnila.
        let land = data::LandMessage::decode(patched.as_slice()).unwrap();
        assert_eq!(land.user_data.unwrap().level, Some(9));
        // Spendables nedotčené.
        assert_eq!(read_town_currencies(&patched).unwrap().spendables.len(), 2);
    }

    #[test]
    fn patch_money_creates_user_data_when_missing() {
        let bytes = data::LandMessage {
            id: Some("111".to_owned()),
            ..Default::default()
        }
        .encode_to_vec();
        let patched = patch_money(&bytes, 77).unwrap();
        assert_eq!(read_town_currencies(&patched).unwrap().money, 77);
    }

    #[test]
    fn patch_spendable_update_add_remove() {
        let bytes = with_unknown_fields(&town_bytes());
        // Úprava existujícího typu včetně nextTime.
        let patched = patch_spendable(&bytes, 10, Some(500), Some(1_800_000_000)).unwrap();
        let currencies = read_town_currencies(&patched).unwrap();
        assert_eq!(currencies.spendables[0].amount, 500);
        assert_eq!(currencies.spendables[0].next_time, 1_800_000_000);
        assert_eq!(currencies.spendables[1].amount, 3);
        assert_eq!(currencies.money, 1234);
        // Přidání nového typu.
        let patched = patch_spendable(&patched, 42, Some(9), None).unwrap();
        let currencies = read_town_currencies(&patched).unwrap();
        assert_eq!(currencies.spendables.len(), 3);
        assert_eq!(currencies.spendables[2].spendable_type, 42);
        assert_eq!(currencies.spendables[2].amount, 9);
        // Odstranění typu.
        let patched = patch_spendable(&patched, 11, None, None).unwrap();
        let currencies = read_town_currencies(&patched).unwrap();
        assert_eq!(currencies.spendables.len(), 2);
        assert!(currencies.spendables.iter().all(|s| s.spendable_type != 11));
        // Neznámá pole přežila všechny patche.
        let mut tail = Vec::new();
        encode_varint_field(999, 42, &mut tail);
        encode_len_field(1000, b"future-field", &mut tail);
        assert!(patched.ends_with(&tail));
    }

    #[test]
    fn patch_spendable_creates_spendables_data_when_missing() {
        let bytes = data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(data::land_message::UserData {
                money: Some(5),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec();
        let patched = patch_spendable(&bytes, 3, Some(12), Some(123)).unwrap();
        let currencies = read_town_currencies(&patched).unwrap();
        assert_eq!(currencies.money, 5);
        assert_eq!(currencies.spendables.len(), 1);
        assert_eq!(currencies.spendables[0].amount, 12);
        assert_eq!(currencies.spendables[0].next_time, 123);
    }
}
