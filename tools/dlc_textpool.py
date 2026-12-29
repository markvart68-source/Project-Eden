"""Shared helpers for reading DLC textpool XML as plain text.

The English textpool (``Main/textpools-en/*.xml``) stores UI
strings as ``<group prefix="bld_"><item suffix="simpsonhome_name">
Simpson House</item></group>``; the full key is prefix + suffix.
Keys are matched case-insensitively. Only the display names we
look up are copied into generated dictionaries; the textpool
itself is never copied into this repository.
"""

import html
import re
from pathlib import Path

GROUP_RE = re.compile(r'<group\s+prefix="([^"]*)"\s*>(.*?)</group>', re.DOTALL)
ITEM_RE = re.compile(r'<item\s+suffix="([^"]*)"\s*>(.*?)</item>', re.DOTALL)
TAG_RE = re.compile(r"<[^>]+>")


def load_textpool(textpool_dir):
    """Return {lowercase full key: display text} from a textpool dir.

    ``textpool_dir`` may be ``None`` or missing -> empty dict.
    First occurrence of a key wins (files sorted by name).
    """
    texts = {}
    if not textpool_dir:
        return texts
    directory = Path(textpool_dir)
    if not directory.is_dir():
        return texts
    for path in sorted(directory.glob("*.xml")):
        raw = path.read_text(encoding="utf-8-sig", errors="replace")
        for prefix, body in GROUP_RE.findall(raw):
            for suffix, value in ITEM_RE.findall(body):
                key = (prefix + suffix).lower()
                if key in texts:
                    continue
                text = html.unescape(TAG_RE.sub("", value)).strip()
                # Textpool values sometimes carry format placeholders
                # or markup; a display name must be plain and short.
                if text and "%" not in text and len(text) <= 120:
                    texts[key] = text
    return texts


def normalize_internal(internal: str) -> str:
    """SimpsonHome -> simpsonhome, Kwik-E-Mart -> kwikemart."""
    return re.sub(r"[^a-z0-9]", "", internal.lower())


# Category -> textpool key prefixes tried for `<prefix><internal>_name`.
CATEGORY_PREFIXES = {
    "buildings": ("bld_", ""),
    "characters": ("cha_", ""),
    "jobs": ("job_", ""),
    "quests": ("qst_", ""),
}


def display_name(texts, category: str, internal: str):
    """Look up the in-game display name for an internal name.

    Tries `<cat-prefix><normalized>_name` (and `_name_full` for
    characters as a fallback). Quests additionally try the
    `qst_<normalized>_<n>_name` / `qst_<base>_<n>_name` shapes
    used by quest text groups. Returns None when not found.
    """
    if not texts or not internal:
        return None
    normalized = normalize_internal(internal)
    if not normalized:
        return None
    variants = [normalized]
    lowered = internal.strip().lower()
    if lowered != normalized:
        # Kwik-E-Mart -> bld_kwik-e-mart_name
        variants.append(lowered)
    candidates = []
    for prefix in CATEGORY_PREFIXES.get(category, ("",)):
        for variant in variants:
            candidates.append(f"{prefix}{variant}_name")
    if category == "characters":
        candidates.append(f"cha_{normalized}_name_full")
    if category == "quests":
        # WorkingHard01 -> qst_workinghard_1_name,
        # PutUpAParkingLot -> qst_putupaparkinglot_1_name.
        match = re.match(r"^(.*?)(\d+)$", normalized)
        if match:
            base, number = match.group(1), str(int(match.group(2)))
            candidates.append(f"qst_{base}_{number}_name")
            candidates.append(f"qst_{normalized}_1_name")
        else:
            candidates.append(f"qst_{normalized}_1_name")
        # Trigger/pointer/end helper quests share the parent
        # quest's display name: WhoNeedsTheKwikEMart_Trigger1 ->
        # qst_whoneedsthekwikemart_1_name.
        stripped = re.sub(
            r"(starttrigger|trigger|pointer|custompointer|startpointer|"
            r"end|buylock|lock)\d*$",
            "",
            normalized,
        )
        if stripped and stripped != normalized:
            candidates.append(f"qst_{stripped}_1_name")
            candidates.append(f"qst_{stripped}_name")
            match = re.match(r"^(.*?)(\d+)$", stripped)
            if match:
                candidates.append(
                    f"qst_{match.group(1)}_{int(match.group(2))}_name"
                )
    for key in candidates:
        if key in texts:
            return texts[key]
    return None


def textpool_id_name(texts, text_pool_id: str):
    """Display name for an explicit TextPoolID (case-insensitive)."""
    if not texts or not text_pool_id:
        return None
    return texts.get(text_pool_id.strip().lower())
