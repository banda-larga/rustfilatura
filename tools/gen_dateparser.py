"""Export the dateparser data used by htmldate's external parser to JSON.

Run with the reference venv:
    .venv/bin/python tools/gen_dateparser.py > crates/trafilatura/data/dateparser.json
"""
import importlib
import json
import sys

import regex
from dateparser.data.languages_info import language_order
from dateparser.timezones import timezone_info_list

from htmldate.extractors import month_words

out = {"language_order": list(language_order), "languages": {}}
for lang in language_order:
    info = importlib.import_module("dateparser.data.date_translation_data." + lang).info
    info = dict(info)
    info.pop("locale_specific", None)
    out["languages"][lang] = info

# htmldate month_words(): data derived from the locales above
out["month_words"] = sorted(month_words())

# timezone families exactly as dateparser.timezone_parser._build_tz_regexes builds them
families = []
names = []
for tz_info in timezone_info_list:
    for template in tz_info["regex_patterns"]:
        alternatives = []
        timezones = []
        for name, offset in tz_info["timezones"]:
            variants = [name] + [
                regex.sub(replace, replacewith, name)
                for replace, replacewith in tz_info.get("replace", [])
            ]
            for variant in variants:
                names.append(variant)
                alternatives.append(variant)
                timezones.append([name, offset])
        families.append(
            {
                "template": template,
                "reverse": template.endswith("$"),
                "alternatives": alternatives,
                "timezones": timezones,
            }
        )
out["tz_families"] = families
out["tz_names"] = names

json.dump(out, sys.stdout, ensure_ascii=False, separators=(",", ":"))
