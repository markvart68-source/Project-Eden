//! Přestavba dex souboru při náhradě řetězců.
//!
//! Prosté přepsání adresy v string datech nestačí: `string_ids`
//! musí být seřazené podle obsahu, jinak ART dex odmítne a klient
//! padá při startu. Nová adresa proto může změnit pořadí řetězců,
//! a tím i indexy, na které odkazuje zbytek dexu. Stejně tak se
//! podle nových indexů přeřadí `type_ids`, `proto_ids`,
//! `field_ids` a `method_ids`, jejichž pořadí dex formát také
//! předepisuje.
//!
//! Tenhle modul dex rozebere na sekce podle `map_list`, spočítá
//! permutace indexů, přepíše všechny odkazy (hlavičkové tabulky,
//! instrukce v code items, debug info, anotace, encoded values,
//! class data, handlery výjimek) a soubor znovu složí ve stejném
//! pořadí sekcí. Význam ostatního obsahu se nemění. Nepodporovaná
//! nebo poškozená struktura patch odmítne místo výroby vadného
//! dexu.

use std::collections::HashMap;

const NO_INDEX: u32 = 0xffff_ffff;

// Typy položek v map_list.
const TYPE_HEADER: u16 = 0x0000;
const TYPE_STRING_ID: u16 = 0x0001;
const TYPE_TYPE_ID: u16 = 0x0002;
const TYPE_PROTO_ID: u16 = 0x0003;
const TYPE_FIELD_ID: u16 = 0x0004;
const TYPE_METHOD_ID: u16 = 0x0005;
const TYPE_CLASS_DEF: u16 = 0x0006;
const TYPE_CALL_SITE_ID: u16 = 0x0007;
const TYPE_METHOD_HANDLE: u16 = 0x0008;
const TYPE_MAP_LIST: u16 = 0x1000;
const TYPE_TYPE_LIST: u16 = 0x1001;
const TYPE_ANNOTATION_SET_REF_LIST: u16 = 0x1002;
const TYPE_ANNOTATION_SET_ITEM: u16 = 0x1003;
const TYPE_CLASS_DATA_ITEM: u16 = 0x2000;
const TYPE_CODE_ITEM: u16 = 0x2001;
const TYPE_STRING_DATA_ITEM: u16 = 0x2002;
const TYPE_DEBUG_INFO_ITEM: u16 = 0x2003;
const TYPE_ANNOTATION_ITEM: u16 = 0x2004;
const TYPE_ENCODED_ARRAY_ITEM: u16 = 0x2005;
const TYPE_ANNOTATIONS_DIRECTORY_ITEM: u16 = 0x2006;

fn alignment(item_type: u16) -> usize {
    match item_type {
        TYPE_TYPE_LIST
        | TYPE_ANNOTATION_SET_REF_LIST
        | TYPE_ANNOTATION_SET_ITEM
        | TYPE_CODE_ITEM
        | TYPE_ANNOTATIONS_DIRECTORY_ITEM => 4,
        _ => 1,
    }
}

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    fn byte(&mut self) -> Result<u8, String> {
        let byte = *self
            .data
            .get(self.pos)
            .ok_or_else(|| "dex soubor je useknutý".to_owned())?;
        self.pos += 1;
        Ok(byte)
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| "dex soubor je useknutý".to_owned())?;
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }

    fn uleb(&mut self) -> Result<u32, String> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return Err("neplatný uleb128 v dex souboru".to_owned());
            }
        }
        u32::try_from(value).map_err(|_| "uleb128 v dex souboru je moc velký".to_owned())
    }

    fn sleb(&mut self) -> Result<i32, String> {
        let mut value = 0i64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            value |= i64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1i64 << shift;
                }
                break;
            }
            if shift > 28 {
                return Err("neplatný sleb128 v dex souboru".to_owned());
            }
        }
        i32::try_from(value).map_err(|_| "sleb128 v dex souboru je moc velký".to_owned())
    }

    /// uleb128p1: uložená hodnota je index + 1, nula znamená
    /// NO_INDEX.
    fn ulebp1(&mut self) -> Result<Option<u32>, String> {
        Ok(match self.uleb()? {
            0 => None,
            value => Some(value - 1),
        })
    }
}

fn write_uleb(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn write_sleb(out: &mut Vec<u8>, mut value: i32) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        let sign = byte & 0x40 != 0;
        if (value == 0 && !sign) || (value == -1 && sign) {
            out.push(byte);
            break;
        }
        byte |= 0x80;
        out.push(byte);
    }
}

fn write_ulebp1(out: &mut Vec<u8>, index: Option<u32>) {
    write_uleb(out, index.map_or(0, |index| index + 1));
}

fn read_u32_at(data: &[u8], offset: usize) -> Result<u32, String> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .ok_or_else(|| "dex soubor je useknutý".to_owned())
}

/// Dekóduje MUTF-8 na UTF-16 jednotky pro porovnání pořadí
/// string_ids. Neplatné sekvence odmítne.
fn mutf8_units(data: &[u8]) -> Result<Vec<u16>, String> {
    let mut units = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let byte = data[i];
        if byte < 0x80 {
            if byte == 0 {
                return Err("řetězec v dexu obsahuje nulový bajt".to_owned());
            }
            units.push(u16::from(byte));
            i += 1;
        } else if byte & 0xe0 == 0xc0 {
            let second = *data
                .get(i + 1)
                .ok_or_else(|| "neplatný MUTF-8 řetězec v dexu".to_owned())?;
            if second & 0xc0 != 0x80 {
                return Err("neplatný MUTF-8 řetězec v dexu".to_owned());
            }
            units.push((u16::from(byte & 0x1f) << 6) | u16::from(second & 0x3f));
            i += 2;
        } else if byte & 0xf0 == 0xe0 {
            let second = *data
                .get(i + 1)
                .ok_or_else(|| "neplatný MUTF-8 řetězec v dexu".to_owned())?;
            let third = *data
                .get(i + 2)
                .ok_or_else(|| "neplatný MUTF-8 řetězec v dexu".to_owned())?;
            if second & 0xc0 != 0x80 || third & 0xc0 != 0x80 {
                return Err("neplatný MUTF-8 řetězec v dexu".to_owned());
            }
            units.push(
                (u16::from(byte & 0x0f) << 12)
                    | (u16::from(second & 0x3f) << 6)
                    | u16::from(third & 0x3f),
            );
            i += 3;
        } else {
            return Err("neplatný MUTF-8 řetězec v dexu".to_owned());
        }
    }
    Ok(units)
}

/// Permutace indexů staré -> nové pro všechny tabulky, jejichž
/// pořadí dex formát předepisuje.
struct Permutations {
    strings: Vec<u32>,
    types: Vec<u32>,
    protos: Vec<u32>,
    fields: Vec<u32>,
    methods: Vec<u32>,
}

impl Permutations {
    fn string(&self, index: u32) -> Result<u32, String> {
        self.strings
            .get(index as usize)
            .copied()
            .ok_or_else(|| format!("odkaz na neexistující řetězec {index} v dexu"))
    }

    fn string_opt(&self, index: Option<u32>) -> Result<Option<u32>, String> {
        index.map(|index| self.string(index)).transpose()
    }

    fn type_idx(&self, index: u32) -> Result<u32, String> {
        self.types
            .get(index as usize)
            .copied()
            .ok_or_else(|| format!("odkaz na neexistující typ {index} v dexu"))
    }

    fn proto(&self, index: u32) -> Result<u32, String> {
        self.protos
            .get(index as usize)
            .copied()
            .ok_or_else(|| format!("odkaz na neexistující proto {index} v dexu"))
    }

    fn field(&self, index: u32) -> Result<u32, String> {
        self.fields
            .get(index as usize)
            .copied()
            .ok_or_else(|| format!("odkaz na neexistující pole {index} v dexu"))
    }

    fn method(&self, index: u32) -> Result<u32, String> {
        self.methods
            .get(index as usize)
            .copied()
            .ok_or_else(|| format!("odkaz na neexistující metodu {index} v dexu"))
    }
}

/// Položka datové sekce po přepsání odkazů. Offsetové ukazatele
/// uvnitř jsou zatím původní offsety; `fixups` říká, kde v bajtech
/// je u32 ukazatel na položku daného typu, který se po rozložení
/// nového souboru přepíše na nový offset.
struct Item {
    old_offset: usize,
    bytes: Vec<u8>,
    fixups: Vec<(usize, u16)>,
}

struct Section {
    item_type: u16,
    count: usize,
    offset: usize,
}

struct Dex {
    magic: [u8; 8],
    /// Řetězce po náhradě, v původním pořadí indexů:
    /// (UTF-16 jednotky, MUTF-8 bajty).
    strings: Vec<(Vec<u16>, Vec<u8>)>,
    types: Vec<u32>,
    protos: Vec<(u32, u32, u32)>,  // shorty, return type, parameters_off
    fields: Vec<(u16, u16, u32)>,  // class, type, name
    methods: Vec<(u16, u16, u32)>, // class, proto, name
    class_defs: Vec<[u32; 8]>,
    call_sites: Vec<u32>,
    method_handles: Vec<[u16; 4]>,
    /// Datové sekce v pořadí map_list (bez hlavičky, id tabulek,
    /// class_defs a map_list).
    sections: Vec<Section>,
    /// Parametry prototypů podle offsetu type_listu, pro řazení.
    type_lists: HashMap<usize, Vec<u16>>,
}

fn parse_header_table(
    data: &[u8],
    size: usize,
    offset: usize,
    item_size: usize,
    name: &str,
) -> Result<usize, String> {
    if size == 0 {
        return Ok(0);
    }
    let end = offset
        .checked_add(
            size.checked_mul(item_size)
                .ok_or("dex tabulka je moc velká")?,
        )
        .filter(|end| *end <= data.len())
        .ok_or_else(|| format!("tabulka {name} v dexu přesahuje soubor"))?;
    Ok(end)
}

fn parse_dex(data: &[u8], replacements: &[(&str, &str)]) -> Result<(Dex, usize), String> {
    if data.len() < 112 || !data.starts_with(b"dex\n") {
        return Err("soubor není platný dex".to_owned());
    }
    let version = &data[4..7];
    if !(b"035".as_slice()..=b"039".as_slice()).contains(&version) || data[7] != 0 {
        return Err(format!(
            "verze dex {} není podporovaná, podporované jsou 035–039",
            String::from_utf8_lossy(version)
        ));
    }
    let file_size = read_u32_at(data, 32)? as usize;
    if file_size != data.len() {
        return Err("velikost v hlavičce dexu nesedí se souborem".to_owned());
    }
    if read_u32_at(data, 36)? != 112 {
        return Err("hlavička dexu nemá očekávanou velikost 112".to_owned());
    }
    if read_u32_at(data, 40)? != 0x1234_5678 {
        return Err("dex nemá little-endian značku".to_owned());
    }
    if read_u32_at(data, 44)? != 0 {
        return Err("dex s link daty není podporovaný".to_owned());
    }
    let map_off = read_u32_at(data, 52)? as usize;
    let string_ids_size = read_u32_at(data, 56)? as usize;
    let string_ids_off = read_u32_at(data, 60)? as usize;
    let type_ids_size = read_u32_at(data, 64)? as usize;
    let type_ids_off = read_u32_at(data, 68)? as usize;
    let proto_ids_size = read_u32_at(data, 72)? as usize;
    let proto_ids_off = read_u32_at(data, 76)? as usize;
    let field_ids_size = read_u32_at(data, 80)? as usize;
    let field_ids_off = read_u32_at(data, 84)? as usize;
    let method_ids_size = read_u32_at(data, 88)? as usize;
    let method_ids_off = read_u32_at(data, 92)? as usize;
    let class_defs_size = read_u32_at(data, 96)? as usize;
    let class_defs_off = read_u32_at(data, 100)? as usize;

    parse_header_table(data, string_ids_size, string_ids_off, 4, "string_ids")?;
    parse_header_table(data, type_ids_size, type_ids_off, 4, "type_ids")?;
    parse_header_table(data, proto_ids_size, proto_ids_off, 12, "proto_ids")?;
    parse_header_table(data, field_ids_size, field_ids_off, 8, "field_ids")?;
    parse_header_table(data, method_ids_size, method_ids_off, 8, "method_ids")?;
    parse_header_table(data, class_defs_size, class_defs_off, 32, "class_defs")?;

    // map_list
    let map_count = read_u32_at(data, map_off)? as usize;
    if map_count > 64 || map_off + 4 + map_count * 12 > data.len() {
        return Err("map_list v dexu je poškozený".to_owned());
    }
    let mut sections = Vec::new();
    let mut seen_types = Vec::new();
    let mut call_sites = Vec::new();
    let mut method_handles = Vec::new();
    for i in 0..map_count {
        let at = map_off + 4 + i * 12;
        let mut reader = Reader::new(data, at);
        let item_type = reader.u16()?;
        let _unused = reader.u16()?;
        let count = reader.u32()? as usize;
        let offset = reader.u32()? as usize;
        if seen_types.contains(&item_type) {
            return Err("map_list v dexu má duplicitní typ sekce".to_owned());
        }
        seen_types.push(item_type);
        match item_type {
            TYPE_HEADER | TYPE_MAP_LIST => {}
            TYPE_STRING_ID | TYPE_TYPE_ID | TYPE_PROTO_ID | TYPE_FIELD_ID | TYPE_METHOD_ID
            | TYPE_CLASS_DEF => {
                let expected = match item_type {
                    TYPE_STRING_ID => string_ids_size,
                    TYPE_TYPE_ID => type_ids_size,
                    TYPE_PROTO_ID => proto_ids_size,
                    TYPE_FIELD_ID => field_ids_size,
                    TYPE_METHOD_ID => method_ids_size,
                    _ => class_defs_size,
                };
                if count != expected {
                    return Err("map_list v dexu nesedí s hlavičkou".to_owned());
                }
            }
            TYPE_CALL_SITE_ID => {
                parse_header_table(data, count, offset, 4, "call_site_ids")?;
                for index in 0..count {
                    call_sites.push(read_u32_at(data, offset + index * 4)?);
                }
            }
            TYPE_METHOD_HANDLE => {
                parse_header_table(data, count, offset, 8, "method_handles")?;
                for index in 0..count {
                    let mut reader = Reader::new(data, offset + index * 8);
                    method_handles.push([
                        reader.u16()?,
                        reader.u16()?,
                        reader.u16()?,
                        reader.u16()?,
                    ]);
                }
            }
            TYPE_TYPE_LIST
            | TYPE_ANNOTATION_SET_REF_LIST
            | TYPE_ANNOTATION_SET_ITEM
            | TYPE_CLASS_DATA_ITEM
            | TYPE_CODE_ITEM
            | TYPE_STRING_DATA_ITEM
            | TYPE_DEBUG_INFO_ITEM
            | TYPE_ANNOTATION_ITEM
            | TYPE_ENCODED_ARRAY_ITEM
            | TYPE_ANNOTATIONS_DIRECTORY_ITEM => {
                if offset > data.len() {
                    return Err("sekce v dexu přesahuje soubor".to_owned());
                }
                sections.push(Section {
                    item_type,
                    count,
                    offset,
                });
            }
            other => {
                return Err(format!(
                    "nepodporovaný typ sekce {other:#06x} v map_list dexu"
                ));
            }
        }
    }
    // Pořadí sekcí podle offsetu, jak leží v souboru.
    sections.sort_by_key(|section| section.offset);

    // Řetězce a náhrada adres.
    let mut strings = Vec::with_capacity(string_ids_size);
    let mut replaced = 0usize;
    for index in 0..string_ids_size {
        let offset = read_u32_at(data, string_ids_off + index * 4)? as usize;
        let mut reader = Reader::new(data, offset);
        let utf16_len = reader.uleb()? as usize;
        let start = reader.pos;
        let end = data[start..]
            .iter()
            .position(|byte| *byte == 0)
            .map(|pos| start + pos)
            .ok_or_else(|| "řetězec v dexu není ukončený".to_owned())?;
        let raw = &data[start..end];
        let units = mutf8_units(raw)?;
        if units.len() != utf16_len {
            return Err("délka řetězce v dexu nesedí s prefixem".to_owned());
        }
        let text = String::from_utf16(&units).ok();
        let replacement = text.as_deref().and_then(|text| {
            replacements
                .iter()
                .find(|(original, _)| *original == text)
                .map(|(_, new_url)| *new_url)
        });
        if let Some(new_url) = replacement {
            replaced += 1;
            strings.push((
                new_url.encode_utf16().collect(),
                new_url.as_bytes().to_vec(),
            ));
        } else {
            strings.push((units, raw.to_vec()));
        }
    }

    let mut types = Vec::with_capacity(type_ids_size);
    for index in 0..type_ids_size {
        types.push(read_u32_at(data, type_ids_off + index * 4)?);
    }
    let mut protos = Vec::with_capacity(proto_ids_size);
    for index in 0..proto_ids_size {
        let at = proto_ids_off + index * 12;
        protos.push((
            read_u32_at(data, at)?,
            read_u32_at(data, at + 4)?,
            read_u32_at(data, at + 8)?,
        ));
    }
    let mut fields = Vec::with_capacity(field_ids_size);
    for index in 0..field_ids_size {
        let mut reader = Reader::new(data, field_ids_off + index * 8);
        fields.push((reader.u16()?, reader.u16()?, reader.u32()?));
    }
    let mut methods = Vec::with_capacity(method_ids_size);
    for index in 0..method_ids_size {
        let mut reader = Reader::new(data, method_ids_off + index * 8);
        methods.push((reader.u16()?, reader.u16()?, reader.u32()?));
    }
    let mut class_defs = Vec::with_capacity(class_defs_size);
    for index in 0..class_defs_size {
        let mut def = [0u32; 8];
        for (slot, value) in def.iter_mut().enumerate() {
            *value = read_u32_at(data, class_defs_off + index * 32 + slot * 4)?;
        }
        class_defs.push(def);
    }

    // Type listy předem, kvůli řazení prototypů podle parametrů.
    let mut type_lists = HashMap::new();
    if let Some(section) = sections
        .iter()
        .find(|section| section.item_type == TYPE_TYPE_LIST)
    {
        let mut pos = section.offset;
        for _ in 0..section.count {
            pos = align_up(pos, 4);
            let size = read_u32_at(data, pos)? as usize;
            if pos + 4 + size * 2 > data.len() {
                return Err("type_list v dexu přesahuje soubor".to_owned());
            }
            let mut reader = Reader::new(data, pos + 4);
            let mut entries = Vec::with_capacity(size);
            for _ in 0..size {
                entries.push(reader.u16()?);
            }
            type_lists.insert(pos, entries);
            pos += 4 + size * 2;
        }
    }

    Ok((
        Dex {
            magic: data[..8].try_into().unwrap(),
            strings,
            types,
            protos,
            fields,
            methods,
            class_defs,
            call_sites,
            method_handles,
            sections,
            type_lists,
        },
        replaced,
    ))
}

fn compute_permutations(dex: &Dex) -> Result<(Permutations, Vec<u32>), String> {
    // Řetězce seřazené podle obsahu, duplicity sloučené.
    let mut string_order: Vec<usize> = (0..dex.strings.len()).collect();
    string_order.sort_by(|a, b| dex.strings[*a].0.cmp(&dex.strings[*b].0));
    let mut string_map = vec![0u32; dex.strings.len()];
    let mut unique_strings: Vec<u32> = Vec::new(); // staré indexy v novém pořadí
    for old in string_order {
        if let Some(last) = unique_strings.last()
            && dex.strings[*last as usize].0 == dex.strings[old].0
        {
            string_map[old] = (unique_strings.len() - 1) as u32;
        } else {
            string_map[old] = unique_strings.len() as u32;
            unique_strings.push(old as u32);
        }
    }

    let map_string = |index: u32| -> Result<u32, String> {
        string_map
            .get(index as usize)
            .copied()
            .ok_or_else(|| format!("odkaz na neexistující řetězec {index} v dexu"))
    };

    let mut type_order: Vec<usize> = (0..dex.types.len()).collect();
    let mut descriptor_new = Vec::with_capacity(dex.types.len());
    for descriptor in &dex.types {
        descriptor_new.push(map_string(*descriptor)?);
    }
    type_order.sort_by_key(|old| descriptor_new[*old]);
    let mut type_map = vec![0u32; dex.types.len()];
    for (new, old) in type_order.iter().enumerate() {
        type_map[*old] = new as u32;
    }
    let map_type = |index: u32| -> Result<u32, String> {
        type_map
            .get(index as usize)
            .copied()
            .ok_or_else(|| format!("odkaz na neexistující typ {index} v dexu"))
    };

    let mut proto_keys = Vec::with_capacity(dex.protos.len());
    for (_, return_type, parameters_off) in &dex.protos {
        let parameters = if *parameters_off == 0 {
            Vec::new()
        } else {
            let list = dex
                .type_lists
                .get(&(*parameters_off as usize))
                .ok_or_else(|| "proto odkazuje na neznámý type_list".to_owned())?;
            list.iter()
                .map(|entry| map_type(u32::from(*entry)))
                .collect::<Result<Vec<_>, _>>()?
        };
        proto_keys.push((map_type(*return_type)?, parameters));
    }
    let mut proto_order: Vec<usize> = (0..dex.protos.len()).collect();
    proto_order.sort_by(|a, b| proto_keys[*a].cmp(&proto_keys[*b]));
    let mut proto_map = vec![0u32; dex.protos.len()];
    for (new, old) in proto_order.iter().enumerate() {
        proto_map[*old] = new as u32;
    }

    let mut field_keys = Vec::with_capacity(dex.fields.len());
    for (class, type_idx, name) in &dex.fields {
        field_keys.push((
            map_type(u32::from(*class))?,
            map_string(*name)?,
            map_type(u32::from(*type_idx))?,
        ));
    }
    let mut field_order: Vec<usize> = (0..dex.fields.len()).collect();
    field_order.sort_by(|a, b| field_keys[*a].cmp(&field_keys[*b]));
    let mut field_map = vec![0u32; dex.fields.len()];
    for (new, old) in field_order.iter().enumerate() {
        field_map[*old] = new as u32;
    }

    let mut method_keys = Vec::with_capacity(dex.methods.len());
    for (class, proto, name) in &dex.methods {
        let proto_new = *proto_map
            .get(*proto as usize)
            .ok_or_else(|| format!("odkaz na neexistující proto {proto} v dexu"))?;
        method_keys.push((map_type(u32::from(*class))?, map_string(*name)?, proto_new));
    }
    let mut method_order: Vec<usize> = (0..dex.methods.len()).collect();
    method_order.sort_by(|a, b| method_keys[*a].cmp(&method_keys[*b]));
    let mut method_map = vec![0u32; dex.methods.len()];
    for (new, old) in method_order.iter().enumerate() {
        method_map[*old] = new as u32;
    }

    Ok((
        Permutations {
            strings: string_map,
            types: type_map,
            protos: proto_map,
            fields: field_map,
            methods: method_map,
        },
        unique_strings,
    ))
}

// ---------------------------------------------------------------------------
// Přepis odkazů v datových položkách
// ---------------------------------------------------------------------------

fn transform_encoded_value(
    reader: &mut Reader,
    out: &mut Vec<u8>,
    perm: &Permutations,
    depth: usize,
) -> Result<(), String> {
    if depth > 64 {
        return Err("encoded value v dexu je moc hluboce vnořené".to_owned());
    }
    let header = reader.byte()?;
    let value_type = header & 0x1f;
    let arg = header >> 5;
    match value_type {
        // byte, short, char, int, long, float, double: arg+1 bajtů
        0x00 | 0x02 | 0x03 | 0x04 | 0x06 | 0x10 | 0x11 => {
            out.push(header);
            out.extend_from_slice(reader.bytes(arg as usize + 1)?);
        }
        // Indexové hodnoty: index je little-endian integer
        // o arg+1 bajtech, ne uleb128.
        0x15..=0x1b => {
            let bytes = reader.bytes(arg as usize + 1)?;
            let mut index = 0u32;
            for (shift, byte) in bytes.iter().enumerate() {
                index |= u32::from(*byte) << (shift * 8);
            }
            let mapped = match value_type {
                0x15 => perm.proto(index)?,
                0x16 => index, // method handle, tabulka se nepřeřazuje
                0x17 => perm.string(index)?,
                0x18 => perm.type_idx(index)?,
                0x19 | 0x1b => perm.field(index)?,
                _ => perm.method(index)?,
            };
            let size = (4 - mapped.leading_zeros() / 8).max(1) as usize;
            out.push(((size as u8 - 1) << 5) | value_type);
            out.extend_from_slice(&mapped.to_le_bytes()[..size]);
        }
        0x1c => {
            out.push(header);
            let size = reader.uleb()?;
            write_uleb(out, size);
            for _ in 0..size {
                transform_encoded_value(reader, out, perm, depth + 1)?;
            }
        }
        0x1d => {
            out.push(header);
            transform_encoded_annotation(reader, out, perm, depth + 1)?;
        }
        0x1e | 0x1f => out.push(header), // null, boolean: hodnota je v arg
        other => return Err(format!("nepodporovaný encoded value typ {other:#x} v dexu")),
    }
    Ok(())
}

fn transform_encoded_annotation(
    reader: &mut Reader,
    out: &mut Vec<u8>,
    perm: &Permutations,
    depth: usize,
) -> Result<(), String> {
    write_uleb(out, perm.type_idx(reader.uleb()?)?);
    let size = reader.uleb()?;
    write_uleb(out, size);
    for _ in 0..size {
        write_uleb(out, perm.string(reader.uleb()?)?);
        transform_encoded_value(reader, out, perm, depth)?;
    }
    Ok(())
}

/// Délka instrukce v code units podle opcode. Nepoužívané
/// opcode v dexu odmítne.
fn instruction_len(opcode: u8) -> Result<usize, String> {
    // Délky podle formátů dex instrukcí: unární operace
    // 0x7b–0x8f a binop/2addr 0xb0–0xcf jsou jednounitové,
    // binop 0x90–0xaf, binop/lit16 0xd0–0xd7 a binop/lit8
    // 0xd8–0xe2 dvouunitové.
    let len = match opcode {
        0x00..=0x01
        | 0x04
        | 0x07
        | 0x0a..=0x12
        | 0x1d..=0x1e
        | 0x21
        | 0x27..=0x28
        | 0x7b..=0x8f
        | 0xb0..=0xcf => 1,
        0x02
        | 0x05
        | 0x08
        | 0x13
        | 0x15..=0x16
        | 0x19
        | 0x1a
        | 0x1c
        | 0x1f..=0x20
        | 0x22..=0x23
        | 0x29
        | 0x2d..=0x3d
        | 0x44..=0x6d
        | 0x90..=0xaf
        | 0xd0..=0xe2
        | 0xfe..=0xff => 2,
        0x03
        | 0x06
        | 0x09
        | 0x14
        | 0x17
        | 0x1b
        | 0x24..=0x26
        | 0x2a..=0x2c
        | 0x6e..=0x72
        | 0x74..=0x78
        | 0xfc..=0xfd => 3,
        0x18 => 5,
        0xfa..=0xfb => 4,
        _ => return Err(format!("nepodporovaný opcode {opcode:#04x} v dex kódu")),
    };
    Ok(len)
}

#[derive(Clone, Copy, PartialEq)]
enum IndexKind {
    String,
    Type,
    Field,
    Method,
    Proto,
    /// Druhý index invoke-polymorphic je proto.
    MethodAndProto,
    None,
}

fn instruction_index_kind(opcode: u8) -> IndexKind {
    match opcode {
        0x1a | 0x1b => IndexKind::String,
        0x1c | 0x1f | 0x20 | 0x22 | 0x23 | 0x24 | 0x25 => IndexKind::Type,
        0x52..=0x6d => IndexKind::Field,
        0x6e..=0x72 | 0x74..=0x78 => IndexKind::Method,
        0xfa | 0xfb => IndexKind::MethodAndProto,
        0xff => IndexKind::Proto,
        // 0xfc/0xfd invoke-custom odkazuje call_site, 0xfe
        // const-method-handle method_handle; ani jedna tabulka
        // se nepřeřazuje.
        _ => IndexKind::None,
    }
}

fn transform_insns(insns: &[u8], perm: &Permutations) -> Result<Vec<u8>, String> {
    if !insns.len().is_multiple_of(2) {
        return Err("code item v dexu má lichou délku instrukcí".to_owned());
    }
    let mut out = insns.to_vec();
    let units = insns.len() / 2;
    let unit = |index: usize| -> u16 {
        u16::from_le_bytes(insns[index * 2..index * 2 + 2].try_into().unwrap())
    };
    let mut pc = 0usize;
    while pc < units {
        let first = unit(pc);
        let opcode = (first & 0xff) as u8;
        // Payload pseudo-instrukce: nop s identifikátorem v horním bajtu.
        if opcode == 0 && first != 0 {
            let payload_len = match first {
                0x0100 => {
                    // packed-switch: ident, size, first_key, targets
                    if pc + 4 > units {
                        return Err("useknutý switch payload v dexu".to_owned());
                    }
                    4 + unit(pc + 1) as usize * 2
                }
                0x0200 => {
                    // sparse-switch: ident, size, keys, targets
                    if pc + 2 > units {
                        return Err("useknutý switch payload v dexu".to_owned());
                    }
                    2 + unit(pc + 1) as usize * 4
                }
                0x0300 => {
                    // fill-array-data: ident, element_width, size, data
                    if pc + 4 > units {
                        return Err("useknutý fill-array payload v dexu".to_owned());
                    }
                    let width = unit(pc + 1) as usize;
                    let size = u32::from(unit(pc + 2)) | (u32::from(unit(pc + 3)) << 16);
                    4 + (size as usize * width).div_ceil(2)
                }
                other => {
                    return Err(format!("nepodporovaný payload {other:#06x} v dex kódu"));
                }
            };
            if pc + payload_len > units {
                return Err("payload v dex kódu přesahuje code item".to_owned());
            }
            pc += payload_len;
            continue;
        }
        let len = instruction_len(opcode)?;
        if pc + len > units {
            return Err("instrukce v dex kódu přesahuje code item".to_owned());
        }
        let kind = instruction_index_kind(opcode);
        if kind != IndexKind::None {
            if opcode == 0x1b {
                // const-string/jumbo: u32 index
                let index = u32::from(unit(pc + 1)) | (u32::from(unit(pc + 2)) << 16);
                let mapped = perm.string(index)?;
                out[(pc + 1) * 2..(pc + 1) * 2 + 2].copy_from_slice(&(mapped as u16).to_le_bytes());
                out[(pc + 2) * 2..(pc + 2) * 2 + 2]
                    .copy_from_slice(&((mapped >> 16) as u16).to_le_bytes());
            } else {
                let index = u32::from(unit(pc + 1));
                let mapped = match kind {
                    IndexKind::String => perm.string(index)?,
                    IndexKind::Type => perm.type_idx(index)?,
                    IndexKind::Field => perm.field(index)?,
                    IndexKind::Method | IndexKind::MethodAndProto => perm.method(index)?,
                    IndexKind::Proto => perm.proto(index)?,
                    IndexKind::None => unreachable!(),
                };
                let mapped = u16::try_from(mapped)
                    .map_err(|_| "index v dex instrukci přesahuje u16".to_owned())?;
                out[(pc + 1) * 2..(pc + 1) * 2 + 2].copy_from_slice(&mapped.to_le_bytes());
                if kind == IndexKind::MethodAndProto {
                    let proto = perm.proto(u32::from(unit(pc + 3)))?;
                    let proto = u16::try_from(proto)
                        .map_err(|_| "proto index v dex instrukci přesahuje u16".to_owned())?;
                    out[(pc + 3) * 2..(pc + 3) * 2 + 2].copy_from_slice(&proto.to_le_bytes());
                }
            }
        }
        pc += len;
    }
    Ok(out)
}

fn transform_code_item(
    data: &[u8],
    offset: usize,
    perm: &Permutations,
) -> Result<(Item, usize), String> {
    let mut reader = Reader::new(data, offset);
    let registers = reader.u16()?;
    let ins = reader.u16()?;
    let outs = reader.u16()?;
    let tries = reader.u16()?;
    let debug_off = reader.u32()?;
    let insns_size = reader.u32()? as usize;
    let insns = reader.bytes(insns_size * 2)?.to_vec();
    let mut out = Vec::new();
    for value in [registers, ins, outs, tries] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let mut fixups = Vec::new();
    if debug_off != 0 {
        fixups.push((out.len(), TYPE_DEBUG_INFO_ITEM));
    }
    out.extend_from_slice(&debug_off.to_le_bytes());
    out.extend_from_slice(&(insns_size as u32).to_le_bytes());
    out.extend_from_slice(&transform_insns(&insns, perm)?);
    if tries > 0 {
        if insns_size % 2 == 1 {
            reader.bytes(2)?; // zarovnání před try_items
            out.extend_from_slice(&[0, 0]);
        }
        // try_item: start_addr u32, insn_count u16, handler_off u16
        out.extend_from_slice(reader.bytes(tries as usize * 8)?);
        // encoded_catch_handler_list
        let handler_count = reader.uleb()?;
        write_uleb(&mut out, handler_count);
        for _ in 0..handler_count {
            let size = reader.sleb()?;
            write_sleb(&mut out, size);
            for _ in 0..size.unsigned_abs() {
                write_uleb(&mut out, perm.type_idx(reader.uleb()?)?);
                write_uleb(&mut out, reader.uleb()?);
            }
            if size <= 0 {
                write_uleb(&mut out, reader.uleb()?);
            }
        }
    }
    Ok((
        Item {
            old_offset: offset,
            bytes: out,
            fixups,
        },
        reader.pos,
    ))
}

fn transform_debug_info(
    data: &[u8],
    offset: usize,
    perm: &Permutations,
) -> Result<(Item, usize), String> {
    let mut reader = Reader::new(data, offset);
    let mut out = Vec::new();
    write_uleb(&mut out, reader.uleb()?); // line_start
    let parameters = reader.uleb()?;
    write_uleb(&mut out, parameters);
    for _ in 0..parameters {
        write_ulebp1(&mut out, perm.string_opt(reader.ulebp1()?)?);
    }
    loop {
        let opcode = reader.byte()?;
        out.push(opcode);
        match opcode {
            0x00 => break,
            0x01 => write_uleb(&mut out, reader.uleb()?), // advance_pc
            0x02 => write_sleb(&mut out, reader.sleb()?), // advance_line
            0x03 => {
                // start_local: register, name, type
                write_uleb(&mut out, reader.uleb()?);
                write_ulebp1(&mut out, perm.string_opt(reader.ulebp1()?)?);
                let type_idx = reader.ulebp1()?;
                write_ulebp1(
                    &mut out,
                    type_idx.map(|index| perm.type_idx(index)).transpose()?,
                );
            }
            0x04 => {
                // start_local_extended: register, name, type, sig
                write_uleb(&mut out, reader.uleb()?);
                write_ulebp1(&mut out, perm.string_opt(reader.ulebp1()?)?);
                let type_idx = reader.ulebp1()?;
                write_ulebp1(
                    &mut out,
                    type_idx.map(|index| perm.type_idx(index)).transpose()?,
                );
                write_ulebp1(&mut out, perm.string_opt(reader.ulebp1()?)?);
            }
            0x05 | 0x06 => write_uleb(&mut out, reader.uleb()?), // end/restart local
            0x07 | 0x08 => {}                                    // prologue/epilogue
            0x09 => write_ulebp1(&mut out, perm.string_opt(reader.ulebp1()?)?), // set_file
            _ => {}                                              // special opcode bez operandů
        }
    }
    Ok((
        Item {
            old_offset: offset,
            bytes: out,
            fixups: Vec::new(),
        },
        reader.pos,
    ))
}

fn transform_class_data(
    data: &[u8],
    offset: usize,
    perm: &Permutations,
) -> Result<(Item, usize), String> {
    let mut reader = Reader::new(data, offset);
    let static_fields = reader.uleb()?;
    let instance_fields = reader.uleb()?;
    let direct_methods = reader.uleb()?;
    let virtual_methods = reader.uleb()?;

    let read_fields = |reader: &mut Reader, count: u32| -> Result<Vec<(u32, u32)>, String> {
        let mut fields = Vec::with_capacity(count as usize);
        let mut index = 0u32;
        for _ in 0..count {
            index = index
                .checked_add(reader.uleb()?)
                .ok_or_else(|| "field index v class_data přeteče".to_owned())?;
            let access = reader.uleb()?;
            fields.push((perm.field(index)?, access));
        }
        fields.sort_by_key(|(index, _)| *index);
        Ok(fields)
    };
    let read_methods = |reader: &mut Reader, count: u32| -> Result<Vec<(u32, u32, u32)>, String> {
        let mut methods = Vec::with_capacity(count as usize);
        let mut index = 0u32;
        for _ in 0..count {
            index = index
                .checked_add(reader.uleb()?)
                .ok_or_else(|| "method index v class_data přeteče".to_owned())?;
            let access = reader.uleb()?;
            let code_off = reader.uleb()?;
            methods.push((perm.method(index)?, access, code_off));
        }
        methods.sort_by_key(|(index, _, _)| *index);
        Ok(methods)
    };

    let static_list = read_fields(&mut reader, static_fields)?;
    let instance_list = read_fields(&mut reader, instance_fields)?;
    let direct_list = read_methods(&mut reader, direct_methods)?;
    let virtual_list = read_methods(&mut reader, virtual_methods)?;

    let mut out = Vec::new();
    let mut fixups = Vec::new();
    for count in [
        static_fields,
        instance_fields,
        direct_methods,
        virtual_methods,
    ] {
        write_uleb(&mut out, count);
    }
    for list in [&static_list, &instance_list] {
        let mut previous = 0u32;
        for (index, access) in list {
            write_uleb(&mut out, index - previous);
            write_uleb(&mut out, *access);
            previous = *index;
        }
    }
    for list in [&direct_list, &virtual_list] {
        let mut previous = 0u32;
        for (index, access, code_off) in list {
            write_uleb(&mut out, index - previous);
            write_uleb(&mut out, *access);
            if *code_off != 0 {
                // code_off je uleb, ne u32; fixup ho přepíše celé
                // znovu, délka se může změnit, proto značka pozice
                // a přepis při skládání řeší zvláštní cesta níže.
                fixups.push((out.len(), TYPE_CODE_ITEM));
            }
            write_uleb(&mut out, *code_off);
            previous = *index;
        }
    }
    Ok((
        Item {
            old_offset: offset,
            bytes: out,
            fixups,
        },
        reader.pos,
    ))
}

/// Přepíše jednu datovou položku. Vrací položku a offset za ní
/// v původním souboru.
fn transform_item(
    data: &[u8],
    item_type: u16,
    offset: usize,
    perm: &Permutations,
    annotation_types: &HashMap<usize, u32>,
) -> Result<(Item, usize), String> {
    match item_type {
        TYPE_CODE_ITEM => transform_code_item(data, offset, perm),
        TYPE_DEBUG_INFO_ITEM => transform_debug_info(data, offset, perm),
        TYPE_CLASS_DATA_ITEM => transform_class_data(data, offset, perm),
        TYPE_TYPE_LIST => {
            let size = read_u32_at(data, offset)? as usize;
            let mut reader = Reader::new(data, offset + 4);
            let mut out = Vec::new();
            out.extend_from_slice(&(size as u32).to_le_bytes());
            for _ in 0..size {
                let mapped = perm.type_idx(u32::from(reader.u16()?))?;
                let mapped = u16::try_from(mapped)
                    .map_err(|_| "type index v type_list přesahuje u16".to_owned())?;
                out.extend_from_slice(&mapped.to_le_bytes());
            }
            Ok((
                Item {
                    old_offset: offset,
                    bytes: out,
                    fixups: Vec::new(),
                },
                reader.pos,
            ))
        }
        TYPE_ANNOTATION_ITEM => {
            let mut reader = Reader::new(data, offset);
            let mut out = vec![reader.byte()?]; // visibility
            transform_encoded_annotation(&mut reader, &mut out, perm, 0)?;
            Ok((
                Item {
                    old_offset: offset,
                    bytes: out,
                    fixups: Vec::new(),
                },
                reader.pos,
            ))
        }
        TYPE_ENCODED_ARRAY_ITEM => {
            let mut reader = Reader::new(data, offset);
            let mut out = Vec::new();
            let size = reader.uleb()?;
            write_uleb(&mut out, size);
            for _ in 0..size {
                transform_encoded_value(&mut reader, &mut out, perm, 0)?;
            }
            Ok((
                Item {
                    old_offset: offset,
                    bytes: out,
                    fixups: Vec::new(),
                },
                reader.pos,
            ))
        }
        TYPE_ANNOTATION_SET_ITEM => {
            let size = read_u32_at(data, offset)? as usize;
            let mut entries = Vec::with_capacity(size);
            for index in 0..size {
                entries.push(read_u32_at(data, offset + 4 + index * 4)?);
            }
            // Annotation set je seřazený podle type_idx anotací.
            entries.sort_by_key(|entry| {
                annotation_types
                    .get(&(*entry as usize))
                    .copied()
                    .unwrap_or(u32::MAX)
            });
            let mut out = Vec::new();
            let mut fixups = Vec::new();
            out.extend_from_slice(&(size as u32).to_le_bytes());
            for entry in entries {
                if entry != 0 {
                    fixups.push((out.len(), TYPE_ANNOTATION_ITEM));
                }
                out.extend_from_slice(&entry.to_le_bytes());
            }
            Ok((
                Item {
                    old_offset: offset,
                    bytes: out,
                    fixups,
                },
                offset + 4 + size * 4,
            ))
        }
        TYPE_ANNOTATION_SET_REF_LIST => {
            let size = read_u32_at(data, offset)? as usize;
            let mut out = Vec::new();
            let mut fixups = Vec::new();
            out.extend_from_slice(&(size as u32).to_le_bytes());
            for index in 0..size {
                let entry = read_u32_at(data, offset + 4 + index * 4)?;
                if entry != 0 {
                    fixups.push((out.len(), TYPE_ANNOTATION_SET_ITEM));
                }
                out.extend_from_slice(&entry.to_le_bytes());
            }
            Ok((
                Item {
                    old_offset: offset,
                    bytes: out,
                    fixups,
                },
                offset + 4 + size * 4,
            ))
        }
        TYPE_ANNOTATIONS_DIRECTORY_ITEM => {
            let mut reader = Reader::new(data, offset);
            let class_annotations_off = reader.u32()?;
            let fields_size = reader.u32()?;
            let methods_size = reader.u32()?;
            let parameters_size = reader.u32()?;
            let mut field_entries = Vec::new();
            for _ in 0..fields_size {
                let index = reader.u32()?;
                let annotations_off = reader.u32()?;
                field_entries.push((perm.field(index)?, annotations_off));
            }
            let mut method_entries = Vec::new();
            for _ in 0..methods_size {
                let index = reader.u32()?;
                let annotations_off = reader.u32()?;
                method_entries.push((perm.method(index)?, annotations_off));
            }
            let mut parameter_entries = Vec::new();
            for _ in 0..parameters_size {
                let index = reader.u32()?;
                let annotations_off = reader.u32()?;
                parameter_entries.push((perm.method(index)?, annotations_off));
            }
            field_entries.sort_by_key(|(index, _)| *index);
            method_entries.sort_by_key(|(index, _)| *index);
            parameter_entries.sort_by_key(|(index, _)| *index);
            let mut out = Vec::new();
            let mut fixups = Vec::new();
            if class_annotations_off != 0 {
                fixups.push((out.len(), TYPE_ANNOTATION_SET_ITEM));
            }
            out.extend_from_slice(&class_annotations_off.to_le_bytes());
            for size in [fields_size, methods_size, parameters_size] {
                out.extend_from_slice(&size.to_le_bytes());
            }
            for (entries, target) in [
                (&field_entries, TYPE_ANNOTATION_SET_ITEM),
                (&method_entries, TYPE_ANNOTATION_SET_ITEM),
                (&parameter_entries, TYPE_ANNOTATION_SET_REF_LIST),
            ] {
                for (index, annotations_off) in entries {
                    out.extend_from_slice(&index.to_le_bytes());
                    if *annotations_off != 0 {
                        fixups.push((out.len(), target));
                    }
                    out.extend_from_slice(&annotations_off.to_le_bytes());
                }
            }
            Ok((
                Item {
                    old_offset: offset,
                    bytes: out,
                    fixups,
                },
                reader.pos,
            ))
        }
        other => Err(format!("nepodporovaný typ položky {other:#06x} v dexu")),
    }
}

/// Přestaví dex s nahrazenými řetězci. Vrací nové bajty a počet
/// náhrad; když se žádná známá adresa nenašla, vrátí původní
/// bajty beze změny.
pub fn rebuild_dex(data: &[u8], replacements: &[(&str, &str)]) -> Result<(Vec<u8>, usize), String> {
    let (dex, replaced) = parse_dex(data, replacements)?;
    if replaced == 0 {
        return Ok((data.to_vec(), 0));
    }
    let (perm, unique_strings) = compute_permutations(&dex)?;

    // Typy anotací podle starého offsetu, kvůli řazení
    // annotation setů podle nového type_idx.
    let mut annotation_types = HashMap::new();
    if let Some(section) = dex
        .sections
        .iter()
        .find(|section| section.item_type == TYPE_ANNOTATION_ITEM)
    {
        let mut pos = section.offset;
        for _ in 0..section.count {
            let mut reader = Reader::new(data, pos + 1); // visibility
            let type_idx = reader.uleb()?;
            annotation_types.insert(pos, perm.type_idx(type_idx)?);
            let (item, next) =
                transform_item(data, TYPE_ANNOTATION_ITEM, pos, &perm, &HashMap::new())?;
            let _ = item;
            pos = next;
        }
    }

    // Přepsané datové položky po sekcích.
    let mut section_items: Vec<(u16, Vec<Item>)> = Vec::new();
    for section in &dex.sections {
        if section.item_type == TYPE_STRING_DATA_ITEM {
            // String data se skládají znovu v novém pořadí řetězců.
            let items = unique_strings
                .iter()
                .map(|old| {
                    let (units, raw) = &dex.strings[*old as usize];
                    let mut bytes = Vec::new();
                    write_uleb(&mut bytes, units.len() as u32);
                    bytes.extend_from_slice(raw);
                    bytes.push(0);
                    Item {
                        old_offset: 0,
                        bytes,
                        fixups: Vec::new(),
                    }
                })
                .collect();
            section_items.push((section.item_type, items));
            continue;
        }
        let mut items = Vec::with_capacity(section.count);
        let mut pos = section.offset;
        for _ in 0..section.count {
            pos = align_up(pos, alignment(section.item_type));
            let (item, next) =
                transform_item(data, section.item_type, pos, &perm, &annotation_types)?;
            items.push(item);
            pos = next;
        }
        section_items.push((section.item_type, items));
    }

    // Rozložení nového souboru: hlavička, id tabulky, class_defs,
    // call_site/method_handle, datové sekce v původním pořadí,
    // map_list na konci.
    let string_count = unique_strings.len();
    let mut offset = 112usize;
    let string_ids_off = if string_count > 0 { offset } else { 0 };
    offset += string_count * 4;
    let type_ids_off = if dex.types.is_empty() { 0 } else { offset };
    offset += dex.types.len() * 4;
    let proto_ids_off = if dex.protos.is_empty() { 0 } else { offset };
    offset += dex.protos.len() * 12;
    let field_ids_off = if dex.fields.is_empty() { 0 } else { offset };
    offset += dex.fields.len() * 8;
    let method_ids_off = if dex.methods.is_empty() { 0 } else { offset };
    offset += dex.methods.len() * 8;
    let class_defs_off = if dex.class_defs.is_empty() { 0 } else { offset };
    offset += dex.class_defs.len() * 32;
    let call_site_off = if dex.call_sites.is_empty() { 0 } else { offset };
    offset += dex.call_sites.len() * 4;
    let method_handle_off = if dex.method_handles.is_empty() {
        0
    } else {
        offset
    };
    offset += dex.method_handles.len() * 8;

    let data_off = align_up(offset, 4);

    // Nové offsety položek podle (typ, starý offset). Délka
    // class_data položek závisí na code_off ulebech, tedy na
    // nových offsetech code items; rozložení se proto přepočítá,
    // dokud se délky neustálí (nejvýš pár průchodů).
    let (new_offsets, section_offsets, string_data_offsets, map_off) = loop {
        let mut new_offsets: HashMap<(u16, usize), usize> = HashMap::new();
        let mut section_offsets: HashMap<u16, usize> = HashMap::new();
        let mut string_data_offsets: Vec<usize> = Vec::with_capacity(string_count);
        let mut cursor = data_off;
        for (item_type, items) in &section_items {
            cursor = align_up(cursor, alignment(*item_type));
            section_offsets.insert(*item_type, cursor);
            for item in items {
                cursor = align_up(cursor, alignment(*item_type));
                if *item_type == TYPE_STRING_DATA_ITEM {
                    string_data_offsets.push(cursor);
                } else {
                    new_offsets.insert((*item_type, item.old_offset), cursor);
                }
                cursor += item.bytes.len();
            }
        }
        let map_off = align_up(cursor, 4);
        let resolve = |item_type: u16, old_offset: u32| -> Result<u32, String> {
            if old_offset == 0 {
                return Ok(0);
            }
            new_offsets
                .get(&(item_type, old_offset as usize))
                .map(|offset| *offset as u32)
                .ok_or_else(|| {
                    format!(
                        "ukazatel na neznámou položku typu {item_type:#06x} na offsetu {old_offset} v dexu"
                    )
                })
        };
        let mut changed = false;
        for (item_type, items) in &mut section_items {
            if *item_type != TYPE_CLASS_DATA_ITEM {
                continue;
            }
            for item in items.iter_mut() {
                let bytes = rebuild_class_data_offsets(item, &resolve)?;
                if bytes.len() != item.bytes.len() {
                    item.bytes = bytes;
                    changed = true;
                }
            }
        }
        if !changed {
            break (new_offsets, section_offsets, string_data_offsets, map_off);
        }
    };

    // Map entries: hlavička, id tabulky, class_defs, případně
    // call_site/method_handle, datové sekce, map_list.
    let mut map_entries: Vec<(u16, usize, usize)> = vec![(TYPE_HEADER, 1, 0)];
    if string_count > 0 {
        map_entries.push((TYPE_STRING_ID, string_count, string_ids_off));
    }
    if !dex.types.is_empty() {
        map_entries.push((TYPE_TYPE_ID, dex.types.len(), type_ids_off));
    }
    if !dex.protos.is_empty() {
        map_entries.push((TYPE_PROTO_ID, dex.protos.len(), proto_ids_off));
    }
    if !dex.fields.is_empty() {
        map_entries.push((TYPE_FIELD_ID, dex.fields.len(), field_ids_off));
    }
    if !dex.methods.is_empty() {
        map_entries.push((TYPE_METHOD_ID, dex.methods.len(), method_ids_off));
    }
    if !dex.class_defs.is_empty() {
        map_entries.push((TYPE_CLASS_DEF, dex.class_defs.len(), class_defs_off));
    }
    if !dex.call_sites.is_empty() {
        map_entries.push((TYPE_CALL_SITE_ID, dex.call_sites.len(), call_site_off));
    }
    if !dex.method_handles.is_empty() {
        map_entries.push((
            TYPE_METHOD_HANDLE,
            dex.method_handles.len(),
            method_handle_off,
        ));
    }
    for (item_type, items) in &section_items {
        if !items.is_empty() {
            map_entries.push((*item_type, items.len(), section_offsets[item_type]));
        }
    }
    map_entries.push((TYPE_MAP_LIST, 1, map_off));
    let file_size = map_off + 4 + map_entries.len() * 12;

    let resolve = |item_type: u16, old_offset: u32| -> Result<u32, String> {
        if old_offset == 0 {
            return Ok(0);
        }
        new_offsets
            .get(&(item_type, old_offset as usize))
            .map(|offset| *offset as u32)
            .ok_or_else(|| {
                format!("ukazatel na neznámou položku typu {item_type:#06x} na offsetu {old_offset} v dexu")
            })
    };

    let mut out = vec![0u8; file_size];
    // Hlavička; checksum a podpis doplní volající.
    out[..8].copy_from_slice(&dex.magic);
    let header_fields: [(usize, u32); 20] = [
        (32, file_size as u32),
        (36, 112),
        (40, 0x1234_5678),
        (44, 0),
        (48, 0),
        (52, map_off as u32),
        (56, string_count as u32),
        (60, string_ids_off as u32),
        (64, dex.types.len() as u32),
        (68, type_ids_off as u32),
        (72, dex.protos.len() as u32),
        (76, proto_ids_off as u32),
        (80, dex.fields.len() as u32),
        (84, field_ids_off as u32),
        (88, dex.methods.len() as u32),
        (92, method_ids_off as u32),
        (96, dex.class_defs.len() as u32),
        (100, class_defs_off as u32),
        (104, (file_size - data_off) as u32),
        (108, data_off as u32),
    ];
    for (at, value) in header_fields {
        out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    for (index, string_offset) in string_data_offsets.iter().enumerate() {
        let at = string_ids_off + index * 4;
        out[at..at + 4].copy_from_slice(&(*string_offset as u32).to_le_bytes());
    }
    // Id tabulky v novém pořadí: položka s novým indexem nese
    // přepsané odkazy původní položky.
    let mut type_order: Vec<usize> = (0..dex.types.len()).collect();
    type_order.sort_by_key(|old| perm.types[*old]);
    for (new, old) in type_order.iter().enumerate() {
        let descriptor = perm.string(dex.types[*old])?;
        let at = type_ids_off + new * 4;
        out[at..at + 4].copy_from_slice(&descriptor.to_le_bytes());
    }
    let mut proto_order: Vec<usize> = (0..dex.protos.len()).collect();
    proto_order.sort_by_key(|old| perm.protos[*old]);
    for (new, old) in proto_order.iter().enumerate() {
        let (shorty, return_type, parameters_off) = dex.protos[*old];
        let at = proto_ids_off + new * 12;
        out[at..at + 4].copy_from_slice(&perm.string(shorty)?.to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&perm.type_idx(return_type)?.to_le_bytes());
        out[at + 8..at + 12]
            .copy_from_slice(&resolve(TYPE_TYPE_LIST, parameters_off)?.to_le_bytes());
    }
    let mut field_order: Vec<usize> = (0..dex.fields.len()).collect();
    field_order.sort_by_key(|old| perm.fields[*old]);
    for (new, old) in field_order.iter().enumerate() {
        let (class, type_idx, name) = dex.fields[*old];
        let at = field_ids_off + new * 8;
        let class = u16::try_from(perm.type_idx(u32::from(class))?)
            .map_err(|_| "class index v field_id přesahuje u16".to_owned())?;
        let type_idx = u16::try_from(perm.type_idx(u32::from(type_idx))?)
            .map_err(|_| "type index v field_id přesahuje u16".to_owned())?;
        out[at..at + 2].copy_from_slice(&class.to_le_bytes());
        out[at + 2..at + 4].copy_from_slice(&type_idx.to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&perm.string(name)?.to_le_bytes());
    }
    let mut method_order: Vec<usize> = (0..dex.methods.len()).collect();
    method_order.sort_by_key(|old| perm.methods[*old]);
    for (new, old) in method_order.iter().enumerate() {
        let (class, proto, name) = dex.methods[*old];
        let at = method_ids_off + new * 8;
        let class = u16::try_from(perm.type_idx(u32::from(class))?)
            .map_err(|_| "class index v method_id přesahuje u16".to_owned())?;
        let proto = u16::try_from(perm.proto(u32::from(proto))?)
            .map_err(|_| "proto index v method_id přesahuje u16".to_owned())?;
        out[at..at + 2].copy_from_slice(&class.to_le_bytes());
        out[at + 2..at + 4].copy_from_slice(&proto.to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&perm.string(name)?.to_le_bytes());
    }
    for (index, def) in dex.class_defs.iter().enumerate() {
        let at = class_defs_off + index * 32;
        let mut values = *def;
        values[0] = perm.type_idx(def[0])?;
        if def[2] != NO_INDEX {
            values[2] = perm.type_idx(def[2])?;
        }
        values[3] = resolve(TYPE_TYPE_LIST, def[3])?;
        if def[4] != NO_INDEX {
            values[4] = perm.string(def[4])?;
        }
        values[5] = resolve(TYPE_ANNOTATIONS_DIRECTORY_ITEM, def[5])?;
        values[6] = resolve(TYPE_CLASS_DATA_ITEM, def[6])?;
        values[7] = resolve(TYPE_ENCODED_ARRAY_ITEM, def[7])?;
        for (slot, value) in values.iter().enumerate() {
            out[at + slot * 4..at + slot * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    for (index, call_site) in dex.call_sites.iter().enumerate() {
        let at = call_site_off + index * 4;
        out[at..at + 4]
            .copy_from_slice(&resolve(TYPE_ENCODED_ARRAY_ITEM, *call_site)?.to_le_bytes());
    }
    for (index, handle) in dex.method_handles.iter().enumerate() {
        let at = method_handle_off + index * 8;
        let kind = handle[0];
        let target = u32::from(handle[2]);
        let mapped = match kind {
            0..=3 => perm.field(target)?,
            4..=8 => perm.method(target)?,
            other => return Err(format!("nepodporovaný method handle druh {other} v dexu")),
        };
        let mapped =
            u16::try_from(mapped).map_err(|_| "method handle index přesahuje u16".to_owned())?;
        out[at..at + 2].copy_from_slice(&kind.to_le_bytes());
        out[at + 4..at + 6].copy_from_slice(&mapped.to_le_bytes());
    }

    // Datové položky s opravenými ukazateli. Class data nese
    // code_off jako uleb; jeho délka se změnou offsetu může
    // změnit, proto se class data skládají znovu až tady, když
    // jsou nové offsety code items známé.
    for (item_type, items) in &section_items {
        for (index, item) in items.iter().enumerate() {
            let start = if *item_type == TYPE_STRING_DATA_ITEM {
                // String data položky jdou v pořadí nových indexů.
                string_data_offsets[index]
            } else {
                new_offsets[&(*item_type, item.old_offset)]
            };
            if *item_type == TYPE_CLASS_DATA_ITEM {
                // code_off uleby už přepsal přepočet rozložení.
                out[start..start + item.bytes.len()].copy_from_slice(&item.bytes);
                continue;
            }
            let mut bytes = item.bytes.clone();
            for (position, target_type) in &item.fixups {
                let old = u32::from_le_bytes(bytes[*position..*position + 4].try_into().unwrap());
                let new = resolve(*target_type, old)?;
                bytes[*position..*position + 4].copy_from_slice(&new.to_le_bytes());
            }
            out[start..start + bytes.len()].copy_from_slice(&bytes);
        }
    }

    // map_list
    out[map_off..map_off + 4].copy_from_slice(&(map_entries.len() as u32).to_le_bytes());
    for (index, (item_type, count, offset)) in map_entries.iter().enumerate() {
        let at = map_off + 4 + index * 12;
        out[at..at + 2].copy_from_slice(&item_type.to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&(*count as u32).to_le_bytes());
        out[at + 8..at + 12].copy_from_slice(&(*offset as u32).to_le_bytes());
    }

    Ok((out, replaced))
}

/// Přepíše code_off uleby v class_data na nové offsety
/// kanonickým uleb128 zápisem. Délka položky se může změnit;
/// rozložení souboru se pak přepočítá.
fn rebuild_class_data_offsets(
    item: &Item,
    resolve: &dyn Fn(u16, u32) -> Result<u32, String>,
) -> Result<Vec<u8>, String> {
    // Fixupy jsou v pořadí zápisu, tedy vzestupně podle pozice.
    // Po přepisu se pozice fixupů v nových bajtech posunou;
    // volající je po ustálení délek už znovu nečte, protože
    // položka se zapisuje tak, jak je.
    let mut out = Vec::with_capacity(item.bytes.len());
    let mut copied = 0usize;
    for (position, target_type) in &item.fixups {
        let mut reader = Reader::new(&item.bytes, *position);
        let old = reader.uleb()?;
        out.extend_from_slice(&item.bytes[copied..*position]);
        write_uleb(&mut out, resolve(*target_type, old)?);
        copied = reader.pos;
    }
    out.extend_from_slice(&item.bytes[copied..]);
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const DIRECTOR: &str = "https://syn-dir.sn.eamobile.com";
    pub(crate) const STRINGS: [&str; 9] = [
        "Lcom/example/Foo;",
        "Ljava/lang/Object;",
        "V",
        "fieldName",
        "https://plus.google.com/",
        DIRECTOR,
        "https://www.example.com",
        "methodName",
        "source.java",
    ];

    fn u32s(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// Syntetický dex se všemi druhy odkazů na řetězce/typy/pole/
    /// metody: id tabulky, class_def, code item s const-string,
    /// sget, invoke a handlerem, debug info, anotace, encoded
    /// array, class data a annotations directory.
    pub(crate) fn synthetic_dex() -> Vec<u8> {
        // Položky datových sekcí; ukazatele se doplní ve druhém
        // průchodu, až jsou známé offsety. Délky se tím nemění
        // (uleb code_off má v obou průchodech 2 bajty).
        let build = |code_off: u32,
                     debug_off: u32,
                     type_list_off: u32,
                     annotation_off: u32,
                     class_data_off: u32,
                     encoded_off: u32,
                     set_off: u32,
                     ref_list_off: u32,
                     directory_off: u32|
         -> Vec<(u16, Vec<Vec<u8>>)> {
            let mut code = Vec::new();
            for value in [2u16, 0, 1, 1] {
                code.extend_from_slice(&value.to_le_bytes());
            }
            code.extend_from_slice(&debug_off.to_le_bytes());
            code.extend_from_slice(&7u32.to_le_bytes()); // insns_size
            // const-string v0, #5 ; sget v0, field 0 ;
            // invoke-static {v0}, method 0 ; return-void
            for unit in [0x001a_u16, 5, 0x0060, 0, 0x1071, 0, 0, 0x000e] {
                code.extend_from_slice(&unit.to_le_bytes());
            }
            // insns_size je 7, ale zapsali jsme 8 unitů; opravíme.
            code[12..16].copy_from_slice(&8u32.to_le_bytes());
            // try_item: start 0, count 4, handler_off 1
            code.extend_from_slice(&0u32.to_le_bytes());
            code.extend_from_slice(&4u16.to_le_bytes());
            code.extend_from_slice(&1u16.to_le_bytes());
            // handler list: 1 handler, 1 pár (typ Object=1, addr 0)
            code.extend_from_slice(&[1, 1, 1, 0]);

            let mut debug = Vec::new();
            write_uleb(&mut debug, 1); // line_start
            write_uleb(&mut debug, 1); // parameters_size
            write_ulebp1(&mut debug, Some(7)); // parameter name methodName
            debug.push(0x03); // start_local
            write_uleb(&mut debug, 0);
            write_ulebp1(&mut debug, Some(3)); // fieldName
            write_ulebp1(&mut debug, Some(0)); // typ Foo
            debug.push(0x09); // set_file
            write_ulebp1(&mut debug, Some(8)); // source.java
            debug.push(0x00);

            let mut type_list = u32s(&[1]);
            type_list.extend_from_slice(&1u16.to_le_bytes()); // Object
            type_list.extend_from_slice(&[0, 0]);

            let string_data: Vec<Vec<u8>> = STRINGS
                .iter()
                .map(|text| {
                    let mut item = Vec::new();
                    write_uleb(&mut item, text.len() as u32);
                    item.extend_from_slice(text.as_bytes());
                    item.push(0);
                    item
                })
                .collect();

            let mut annotation = vec![0u8]; // visibility
            write_uleb(&mut annotation, 0); // typ Foo
            write_uleb(&mut annotation, 2); // prvky
            write_uleb(&mut annotation, 3); // fieldName
            annotation.push(0x17); // string value
            write_uleb(&mut annotation, 5); // director
            write_uleb(&mut annotation, 7); // methodName
            annotation.push(0x18); // type value
            write_uleb(&mut annotation, 1); // Object

            let mut class_data = Vec::new();
            for count in [1u32, 0, 1, 0] {
                write_uleb(&mut class_data, count);
            }
            write_uleb(&mut class_data, 0); // field 0 diff
            write_uleb(&mut class_data, 0x19); // access
            write_uleb(&mut class_data, 0); // method 0 diff
            write_uleb(&mut class_data, 0x19);
            write_uleb(&mut class_data, code_off);

            let mut encoded = Vec::new();
            write_uleb(&mut encoded, 3);
            encoded.push(0x17);
            write_uleb(&mut encoded, 5); // director
            encoded.push(0x19); // field value
            write_uleb(&mut encoded, 0);
            encoded.push(0x1a); // method value
            write_uleb(&mut encoded, 0);

            let annotation_set = u32s(&[1, annotation_off]);
            let ref_list = u32s(&[1, set_off]);
            let directory = u32s(&[
                set_off,
                1,
                1,
                1, // class annotations, sizes
                0,
                set_off, // field 0
                0,
                set_off, // method 0
                0,
                ref_list_off, // parametry metody 0
            ]);
            let _ = (type_list_off, class_data_off, encoded_off, directory_off);
            vec![
                (TYPE_CODE_ITEM, vec![code]),
                (TYPE_DEBUG_INFO_ITEM, vec![debug]),
                (TYPE_TYPE_LIST, vec![type_list]),
                (TYPE_STRING_DATA_ITEM, string_data),
                (TYPE_ANNOTATION_ITEM, vec![annotation]),
                (TYPE_CLASS_DATA_ITEM, vec![class_data]),
                (TYPE_ENCODED_ARRAY_ITEM, vec![encoded]),
                (TYPE_ANNOTATION_SET_ITEM, vec![annotation_set]),
                (TYPE_ANNOTATION_SET_REF_LIST, vec![ref_list]),
                (TYPE_ANNOTATIONS_DIRECTORY_ITEM, vec![directory]),
            ]
        };

        // Rozložení: hlavička, id tabulky, class_def, data, map.
        let header = 112usize;
        let string_ids_off = header;
        let type_ids_off = string_ids_off + STRINGS.len() * 4;
        let proto_ids_off = type_ids_off + 3 * 4;
        let field_ids_off = proto_ids_off + 12;
        let method_ids_off = field_ids_off + 8;
        let class_defs_off = method_ids_off + 8;
        let data_off = class_defs_off + 32;

        let first = build(300, 0, 0, 0, 0, 0, 0, 0, 0);
        let mut offsets: HashMap<u16, usize> = HashMap::new();
        let mut string_offsets = Vec::new();
        let mut cursor = data_off;
        for (item_type, items) in &first {
            cursor = align_up(cursor, alignment(*item_type));
            offsets.insert(*item_type, cursor);
            for item in items {
                cursor = align_up(cursor, alignment(*item_type));
                if *item_type == TYPE_STRING_DATA_ITEM {
                    string_offsets.push(cursor);
                }
                cursor += item.len();
            }
        }
        let map_off = align_up(cursor, 4);
        let sections = build(
            offsets[&TYPE_CODE_ITEM] as u32,
            offsets[&TYPE_DEBUG_INFO_ITEM] as u32,
            offsets[&TYPE_TYPE_LIST] as u32,
            offsets[&TYPE_ANNOTATION_ITEM] as u32,
            offsets[&TYPE_CLASS_DATA_ITEM] as u32,
            offsets[&TYPE_ENCODED_ARRAY_ITEM] as u32,
            offsets[&TYPE_ANNOTATION_SET_ITEM] as u32,
            offsets[&TYPE_ANNOTATION_SET_REF_LIST] as u32,
            offsets[&TYPE_ANNOTATIONS_DIRECTORY_ITEM] as u32,
        );
        // Délky položek se druhým průchodem nesmí změnit.
        for ((_, items), (_, first_items)) in sections.iter().zip(first.iter()) {
            for (item, first_item) in items.iter().zip(first_items.iter()) {
                assert_eq!(item.len(), first_item.len());
            }
        }

        let map_entries: Vec<(u16, usize, usize)> = {
            let mut entries = vec![
                (TYPE_HEADER, 1, 0),
                (TYPE_STRING_ID, STRINGS.len(), string_ids_off),
                (TYPE_TYPE_ID, 3, type_ids_off),
                (TYPE_PROTO_ID, 1, proto_ids_off),
                (TYPE_FIELD_ID, 1, field_ids_off),
                (TYPE_METHOD_ID, 1, method_ids_off),
                (TYPE_CLASS_DEF, 1, class_defs_off),
            ];
            for (item_type, items) in &sections {
                entries.push((*item_type, items.len(), offsets[item_type]));
            }
            entries.push((TYPE_MAP_LIST, 1, map_off));
            entries
        };
        let file_size = map_off + 4 + map_entries.len() * 12;
        let mut out = vec![0u8; file_size];
        out[..8].copy_from_slice(b"dex\n035\0");
        let fields: [(usize, u32); 20] = [
            (32, file_size as u32),
            (36, 112),
            (40, 0x1234_5678),
            (44, 0),
            (48, 0),
            (52, map_off as u32),
            (56, STRINGS.len() as u32),
            (60, string_ids_off as u32),
            (64, 3),
            (68, type_ids_off as u32),
            (72, 1),
            (76, proto_ids_off as u32),
            (80, 1),
            (84, field_ids_off as u32),
            (88, 1),
            (92, method_ids_off as u32),
            (96, 1),
            (100, class_defs_off as u32),
            (104, (file_size - data_off) as u32),
            (108, data_off as u32),
        ];
        for (at, value) in fields {
            out[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (index, offset) in string_offsets.iter().enumerate() {
            out[string_ids_off + index * 4..string_ids_off + index * 4 + 4]
                .copy_from_slice(&(*offset as u32).to_le_bytes());
        }
        for (index, descriptor) in [0u32, 1, 2].iter().enumerate() {
            out[type_ids_off + index * 4..type_ids_off + index * 4 + 4]
                .copy_from_slice(&descriptor.to_le_bytes());
        }
        // proto: shorty V(2), return V(2), bez parametrů
        out[proto_ids_off..proto_ids_off + 12].copy_from_slice(&u32s(&[2, 2, 0]));
        // field: class Foo(0), typ V(2), jméno fieldName(3)
        out[field_ids_off..field_ids_off + 2].copy_from_slice(&0u16.to_le_bytes());
        out[field_ids_off + 2..field_ids_off + 4].copy_from_slice(&2u16.to_le_bytes());
        out[field_ids_off + 4..field_ids_off + 8].copy_from_slice(&3u32.to_le_bytes());
        // method: class Foo(0), proto 0, jméno methodName(7)
        out[method_ids_off..method_ids_off + 2].copy_from_slice(&0u16.to_le_bytes());
        out[method_ids_off + 2..method_ids_off + 4].copy_from_slice(&0u16.to_le_bytes());
        out[method_ids_off + 4..method_ids_off + 8].copy_from_slice(&7u32.to_le_bytes());
        // class_def
        let def = u32s(&[
            0,
            1,
            1,
            offsets[&TYPE_TYPE_LIST] as u32,
            8,
            offsets[&TYPE_ANNOTATIONS_DIRECTORY_ITEM] as u32,
            offsets[&TYPE_CLASS_DATA_ITEM] as u32,
            offsets[&TYPE_ENCODED_ARRAY_ITEM] as u32,
        ]);
        out[class_defs_off..class_defs_off + 32].copy_from_slice(&def);
        // datové sekce
        for (item_type, items) in &sections {
            let mut at = offsets[item_type];
            for item in items {
                at = align_up(at, alignment(*item_type));
                out[at..at + item.len()].copy_from_slice(item);
                at += item.len();
            }
        }
        out[map_off..map_off + 4].copy_from_slice(&(map_entries.len() as u32).to_le_bytes());
        for (index, (item_type, count, offset)) in map_entries.iter().enumerate() {
            let at = map_off + 4 + index * 12;
            out[at..at + 2].copy_from_slice(&item_type.to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&(*count as u32).to_le_bytes());
            out[at + 8..at + 12].copy_from_slice(&(*offset as u32).to_le_bytes());
        }
        out
    }

    fn strings_of(data: &[u8]) -> Vec<String> {
        let (dex, _) = parse_dex(data, &[]).unwrap();
        dex.strings
            .iter()
            .map(|(units, _)| String::from_utf16(units).unwrap())
            .collect()
    }

    fn section_offset(data: &[u8], item_type: u16) -> usize {
        let (dex, _) = parse_dex(data, &[]).unwrap();
        dex.sections
            .iter()
            .find(|section| section.item_type == item_type)
            .unwrap()
            .offset
    }

    #[test]
    fn rebuild_resorts_strings_and_rewrites_references() {
        let original = synthetic_dex();
        let (rebuilt, replaced) =
            rebuild_dex(&original, &[(DIRECTOR, "http://103.195.100.197")]).unwrap();
        assert_eq!(replaced, 1);

        let strings = strings_of(&rebuilt);
        assert_eq!(strings.len(), STRINGS.len());
        assert!(
            strings.windows(2).all(|pair| pair[0] < pair[1]),
            "{strings:?}"
        );
        assert!(strings.iter().any(|s| s == "http://103.195.100.197"));
        assert!(!strings.iter().any(|s| s.contains("eamobile")));

        let (dex, _) = parse_dex(&rebuilt, &[]).unwrap();
        let string_at = |index: u32| strings[index as usize].clone();
        // Typy, pole a metoda dál odkazují na stejná jména.
        let descriptors: Vec<String> = dex.types.iter().map(|d| string_at(*d)).collect();
        assert_eq!(
            descriptors,
            ["Lcom/example/Foo;", "Ljava/lang/Object;", "V"]
        );
        let (class, type_idx, name) = dex.fields[0];
        assert_eq!(descriptors[class as usize], "Lcom/example/Foo;");
        assert_eq!(descriptors[type_idx as usize], "V");
        assert_eq!(string_at(name), "fieldName");
        let (class, _, name) = dex.methods[0];
        assert_eq!(descriptors[class as usize], "Lcom/example/Foo;");
        assert_eq!(string_at(name), "methodName");
        // class_def: zdrojový soubor a superclass.
        assert_eq!(string_at(dex.class_defs[0][4]), "source.java");
        assert_eq!(
            descriptors[dex.class_defs[0][2] as usize],
            "Ljava/lang/Object;"
        );

        // Code item: const-string odkazuje na novou adresu,
        // sget a invoke na stejné pole/metodu.
        let code_at = section_offset(&rebuilt, TYPE_CODE_ITEM);
        let unit = |index: usize| {
            u16::from_le_bytes(
                rebuilt[code_at + 16 + index * 2..code_at + 18 + index * 2]
                    .try_into()
                    .unwrap(),
            )
        };
        assert_eq!(unit(0) & 0xff, 0x1a);
        assert_eq!(string_at(u32::from(unit(1))), "http://103.195.100.197");
        assert_eq!(unit(2) & 0xff, 0x60);
        assert_eq!(unit(3), 0); // jediné pole
        assert_eq!(unit(4) & 0xff, 0x71);
        assert_eq!(unit(5), 0); // jediná metoda

        // Debug info: jméno parametru, lokální proměnná, soubor.
        let debug_at = section_offset(&rebuilt, TYPE_DEBUG_INFO_ITEM);
        let mut reader = Reader::new(&rebuilt, debug_at);
        reader.uleb().unwrap();
        assert_eq!(reader.uleb().unwrap(), 1);
        assert_eq!(string_at(reader.ulebp1().unwrap().unwrap()), "methodName");
        assert_eq!(reader.byte().unwrap(), 0x03);
        reader.uleb().unwrap();
        assert_eq!(string_at(reader.ulebp1().unwrap().unwrap()), "fieldName");
        let local_type = reader.ulebp1().unwrap().unwrap();
        assert_eq!(descriptors[local_type as usize], "Lcom/example/Foo;");
        assert_eq!(reader.byte().unwrap(), 0x09);
        assert_eq!(string_at(reader.ulebp1().unwrap().unwrap()), "source.java");

        // Anotace: hodnota prvku je nová adresa.
        let annotation_at = section_offset(&rebuilt, TYPE_ANNOTATION_ITEM);
        let mut reader = Reader::new(&rebuilt, annotation_at + 1);
        reader.uleb().unwrap();
        assert_eq!(reader.uleb().unwrap(), 2);
        assert_eq!(string_at(reader.uleb().unwrap()), "fieldName");
        assert_eq!(reader.byte().unwrap(), 0x17);
        assert_eq!(string_at(reader.uleb().unwrap()), "http://103.195.100.197");

        // Encoded array: první hodnota je nová adresa.
        let encoded_at = section_offset(&rebuilt, TYPE_ENCODED_ARRAY_ITEM);
        let mut reader = Reader::new(&rebuilt, encoded_at);
        assert_eq!(reader.uleb().unwrap(), 3);
        assert_eq!(reader.byte().unwrap(), 0x17);
        assert_eq!(string_at(reader.uleb().unwrap()), "http://103.195.100.197");

        // Class data: code_off ukazuje na code item.
        let class_data_at = section_offset(&rebuilt, TYPE_CLASS_DATA_ITEM);
        let mut reader = Reader::new(&rebuilt, class_data_at);
        for _ in 0..4 {
            reader.uleb().unwrap();
        }
        reader.uleb().unwrap();
        reader.uleb().unwrap();
        reader.uleb().unwrap();
        reader.uleb().unwrap();
        assert_eq!(reader.uleb().unwrap() as usize, code_at);
    }

    #[test]
    fn rebuild_without_match_keeps_bytes() {
        let original = synthetic_dex();
        let (rebuilt, replaced) =
            rebuild_dex(&original, &[("https://example.invalid", "http://h")]).unwrap();
        assert_eq!(replaced, 0);
        assert_eq!(rebuilt, original);
    }

    #[test]
    fn rebuild_rejects_garbage() {
        assert!(rebuild_dex(b"not a dex", &[(DIRECTOR, "http://h")]).is_err());
        let mut truncated = synthetic_dex();
        truncated.truncate(200);
        assert!(rebuild_dex(&truncated, &[(DIRECTOR, "http://h")]).is_err());
    }
}
