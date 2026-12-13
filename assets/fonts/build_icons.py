"""Builds assets/fonts/icons.ttf: the icon font Chigosapp draws with on Linux and macOS.

Windows draws every icon with Segoe Fluent Icons, which comes with Windows and may not be shipped
with an app. Elsewhere the app bundles this font instead: the matching icons of Microsoft's Fluent
UI System Icons (MIT, see LICENSE-fluentui-system-icons.txt), each put at the Segoe Fluent Icons
code point the app's code already uses (`crate::theme::glyph` and the few icons kept beside their
pages), so the code draws the same strings on every system.

Run it again after adding an icon to the code: add its Segoe code point and a Fluent icon to
ICONS below. `cargo test` fails while an icon the code uses is missing from the font.

    pip install fonttools
    python assets/fonts/build_icons.py
"""

import copy
import io
import pathlib
import sys
import urllib.request

from fontTools import subset
from fontTools.ttLib import TTFont

# The Fluent UI System Icons commit the glyphs come from.
COMMIT = "e4d15eae757a9b04c9b22186c0b1806f7a7134cc"
SOURCE = f"https://raw.githubusercontent.com/microsoft/fluentui-system-icons/{COMMIT}/fonts/"

# Segoe Fluent Icons code point -> Fluent UI System Icons name (24 px design, regular or filled).
ICONS = {
    0xE705: "shield_keyhole_24_regular",
    0xE70D: "chevron_down_24_regular",
    0xE70F: "edit_24_regular",
    0xE710: "add_24_regular",
    0xE711: "dismiss_24_regular",
    0xE713: "settings_24_regular",
    0xE714: "video_24_regular",
    0xE715: "mail_24_regular",
    0xE716: "people_24_regular",
    0xE717: "call_24_regular",
    0xE718: "pin_24_regular",
    0xE719: "shopping_bag_24_regular",
    0xE71B: "link_24_regular",
    0xE71F: "zoom_out_24_regular",
    0xE720: "mic_24_regular",
    0xE721: "search_24_regular",
    0xE722: "camera_24_regular",
    0xE723: "attach_24_regular",
    0xE724: "send_24_regular",
    0xE72B: "arrow_left_24_regular",
    0xE72C: "arrow_clockwise_24_regular",
    0xE72D: "share_24_regular",
    0xE72E: "lock_closed_24_regular",
    0xE734: "star_24_regular",
    0xE735: "star_24_filled",
    0xE73E: "checkmark_24_regular",
    0xE74D: "delete_24_regular",
    0xE74E: "save_24_regular",
    0xE74F: "speaker_mute_24_regular",
    0xE750: "backspace_24_regular",
    0xE75F: "dialpad_24_regular",
    0xE762: "multiselect_ltr_24_regular",
    0xE765: "keyboard_24_regular",
    0xE767: "speaker_2_24_regular",
    0xE768: "play_24_regular",
    0xE769: "pause_24_regular",
    0xE76B: "chevron_left_24_regular",
    0xE76C: "chevron_right_24_regular",
    0xE76E: "emoji_24_regular",
    0xE774: "globe_24_regular",
    0xE778: "call_end_24_regular",
    0xE77A: "pin_off_24_regular",
    0xE77B: "person_24_regular",
    0xE783: "error_circle_24_regular",
    0xE787: "calendar_ltr_24_regular",
    0xE789: "megaphone_24_regular",
    0xE7B8: "archive_24_regular",
    0xE7C1: "flag_24_regular",
    0xE7F4: "desktop_24_regular",
    0xE7F8: "laptop_24_regular",
    0xE7FC: "games_24_regular",
    0xE81D: "my_location_24_regular",
    0xE821: "briefcase_24_regular",
    0xE823: "clock_24_regular",
    0xE895: "arrow_sync_24_regular",
    0xE896: "arrow_download_24_regular",
    0xE8A3: "zoom_in_24_regular",
    0xE8A5: "document_24_regular",
    0xE8A7: "open_24_regular",
    0xE8B7: "folder_24_regular",
    0xE8B9: "image_24_regular",
    0xE8BD: "chat_24_regular",
    0xE8C3: "mail_read_24_regular",
    0xE8C8: "copy_24_regular",
    0xE8CB: "arrow_sort_24_regular",
    0xE8D4: "contact_card_24_regular",
    0xE8D7: "key_24_regular",
    0xE8EC: "tag_24_regular",
    0xE8FA: "person_add_24_regular",
    0xE8FD: "text_bullet_list_ltr_24_regular",
    0xE902: "people_community_24_regular",
    0xE91B: "image_multiple_24_regular",
    0xE932: "compose_24_regular",
    0xE945: "flash_24_regular",
    0xE946: "info_24_regular",
    0xE95A: "live_24_regular",
    0xE97A: "arrow_reply_24_regular",
    0xE9A6: "auto_fit_width_24_regular",
    0xE9CE: "question_circle_24_regular",
    0xEA80: "lightbulb_24_regular",
    0xEA8F: "alert_24_regular",
    0xEADF: "clipboard_task_list_ltr_24_regular",
    0xEB51: "heart_24_regular",
    0xEB52: "heart_24_filled",
    0xEC0A: "leaf_two_24_regular",
    0xECAF: "location_24_regular",
    0xED56: "food_pizza_24_regular",
    0xED57: "vehicle_car_24_regular",
    0xED58: "symbols_24_regular",
    0xEE35: "arrow_forward_24_regular",
    0xF3B1: "sign_out_24_regular",
}

FAMILY = "Chigosapp Icons"
NOTICE = (
    "Icons from Fluent UI System Icons, Copyright (c) 2020 Microsoft Corporation, "
    "under the MIT License; subset and remapped for Chigosapp."
)


def load(style):
    """The Fluent font of one style, and its icon names to code points."""
    import json

    font_bytes = urllib.request.urlopen(SOURCE + f"FluentSystemIcons-{style}.ttf").read()
    names = json.loads(urllib.request.urlopen(SOURCE + f"FluentSystemIcons-{style}.json").read())
    return TTFont(io.BytesIO(font_bytes)), names


def main():
    out = pathlib.Path(__file__).with_name("icons.ttf")
    regular, regular_names = load("Regular")
    filled, filled_names = load("Filled")
    # Both styles share one design grid (500 units for 24 px, ascent 500, descent 0), so filled
    # glyphs move into the regular font as they are.
    assert regular["head"].unitsPerEm == filled["head"].unitsPerEm
    regular_cmap = regular.getBestCmap()
    filled_cmap = filled.getBestCmap()
    mapping = {}
    missing = []
    for code, name in ICONS.items():
        key = "ic_fluent_" + name
        if name.endswith("_filled"):
            if key not in filled_names:
                missing.append(name)
                continue
            source = filled_cmap[filled_names[key]]
            glyph = "filled_" + name
            # Setting a glyph adds its name to the glyph order as well.
            regular["glyf"][glyph] = copy.deepcopy(filled["glyf"][source])
            regular["hmtx"][glyph] = filled["hmtx"][source]
        else:
            if key not in regular_names:
                missing.append(name)
                continue
            glyph = regular_cmap[regular_names[key]]
        mapping[code] = glyph
    if missing:
        sys.exit("not in Fluent UI System Icons: " + ", ".join(missing))
    regular.setGlyphOrder(regular["glyf"].glyphOrder)
    for table in regular["cmap"].tables:
        if table.isUnicode():
            table.cmap = dict(mapping)

    options = subset.Options()
    options.layout_features = []
    options.name_IDs = []
    options.glyph_names = False
    options.notdef_outline = True
    options.recalc_bounds = True
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=list(mapping))
    subsetter.subset(regular)

    name = regular["name"]
    name.names = []
    for name_id, text in [
        (0, NOTICE),
        (1, FAMILY),
        (2, "Regular"),
        (3, FAMILY + " Regular"),
        (4, FAMILY),
        (5, "Version 1.0; Fluent UI System Icons " + COMMIT[:7]),
        (6, FAMILY.replace(" ", "")),
        (13, "MIT License"),
        (14, "https://github.com/microsoft/fluentui-system-icons/blob/main/LICENSE"),
    ]:
        name.setName(text, name_id, 3, 1, 0x409)
    regular.save(out)
    print(f"wrote {out} ({out.stat().st_size} bytes, {len(mapping)} icons)")


if __name__ == "__main__":
    main()
