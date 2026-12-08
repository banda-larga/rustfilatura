"""Conversions between Python objects and the native network layer."""

import urllib.robotparser as robotparser
from configparser import ConfigParser
from typing import Any


def config_dict(config: ConfigParser | None) -> dict[str, dict[str, str]] | None:
    "Raw ConfigParser values, by section, for the native layer."
    if config is None:
        return None
    out = {"DEFAULT": {k: v for k, v in config.defaults().items() if isinstance(v, str)}}
    for section in config.sections():
        out[section] = {k: v for k, v in config._sections[section].items() if isinstance(v, str)}  # type: ignore[attr-defined]
    return out


def _entry_spec(e: Any) -> tuple:
    rate = e.req_rate
    return (
        [str(a) for a in e.useragents],
        [(str(r.path), bool(r.allowance)) for r in e.rulelines],
        None if e.delay is None else int(e.delay),
        None if rate is None else (int(rate.requests), int(rate.seconds)),
    )


def rules_spec(rules: robotparser.RobotFileParser | None) -> tuple | None:
    "Plain tuple describing a RobotFileParser."
    if rules is None:
        return None
    default = getattr(rules, "default_entry", None)
    return (
        [_entry_spec(e) for e in rules.entries],
        None if default is None else _entry_spec(default),
        bool(rules.disallow_all),
        bool(rules.allow_all),
        str(rules.url),
        str(rules.host),
        str(rules.path),
        float(rules.last_checked),
        list(rules.sitemaps) if getattr(rules, "sitemaps", None) else None,
    )


def _entry_from(spec: tuple) -> robotparser.Entry:  # type: ignore[name-defined]
    entry = robotparser.Entry()  # type: ignore[attr-defined]
    entry.useragents = list(spec[0])
    for path, allowance in spec[1]:
        line = robotparser.RuleLine.__new__(robotparser.RuleLine)  # type: ignore[attr-defined]
        line.path, line.allowance = path, allowance
        entry.rulelines.append(line)
    entry.delay = spec[2]
    entry.req_rate = None if spec[3] is None else robotparser.RequestRate(*spec[3])
    return entry


def rules_from_spec(spec: tuple | None) -> robotparser.RobotFileParser | None:
    "Rebuild a RobotFileParser from its tuple description."
    if spec is None:
        return None
    entries, default, disallow_all, allow_all, url, host, path, last_checked, sitemaps = spec
    rules = robotparser.RobotFileParser()
    rules.entries = [_entry_from(e) for e in entries]
    rules.default_entry = None if default is None else _entry_from(default)
    rules.disallow_all, rules.allow_all = disallow_all, allow_all
    rules.url, rules.host, rules.path = url, host, path
    rules.last_checked = last_checked
    rules.sitemaps = list(sitemaps or [])
    return rules
