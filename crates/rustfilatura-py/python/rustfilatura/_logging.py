"""The native extension, with its log records emitted through `logging`.

Calls of the native functions record the `LOGGER.<level>(msg, *args)` calls of trafilatura (and of
htmldate and courlan) they reproduce; the records are emitted here, through the logger of the same
module, once the call returns. The native code only records levels some logger would accept: the
threshold is the lowest effective level of the package's loggers (WARNING by default, as Python's
last-resort handler prints warnings), recomputed when the logging configuration changes.
"""

import functools
import logging
import threading
from typing import Any

from . import _rustfilatura as _raw

# loggers the native code writes to: rustfilatura.<module>, and the dependencies' own ones
_MODULES = (
    "baseline", "core", "deduplication", "downloads", "external", "feeds", "htmlprocessing",
    "json_metadata", "main_extractor", "metadata", "readability_lxml", "sitemaps", "spider", "utils", "xml",
)  # fmt: skip
_OTHER = ("htmldate.core", "htmldate.extractors", "htmldate.utils", "htmldate.validators", "courlan.core",
          "courlan.filters", "courlan.urlstore", "courlan.urlutils", "charset_normalizer")  # fmt: skip
_LOGGERS = [logging.getLogger(f"rustfilatura.{m}") for m in _MODULES] + [logging.getLogger(n) for n in _OTHER]
# Logger._cache is emptied on every level change (setLevel, dictConfig, logging.disable): while
# this probe's cache is filled, the threshold computed with it is current
_PROBE = logging.getLogger("rustfilatura._native")
_threshold_cache: int | None = None
_state = threading.local()


def _threshold() -> int | None:
    "Lowest level any of the loggers accepts, None when all are disabled."
    global _threshold_cache
    cache = getattr(_PROBE, "_cache", None)
    if _threshold_cache is None or not cache:
        disabled = logging.root.manager.disable
        level = min(max(lg.getEffectiveLevel(), disabled + 1) for lg in _LOGGERS)
        _threshold_cache = level
        _PROBE.isEnabledFor(logging.CRITICAL)  # fills the probe's cache
    return _threshold_cache if _threshold_cache <= logging.CRITICAL else None


def _logger_name(module: str) -> str:
    return module if "." in module or module == "charset_normalizer" else f"rustfilatura.{module}"


def emit(records: list) -> None:
    "Emit native records through their loggers."
    for module, level, msg, args in records:
        logger = logging.getLogger(_logger_name(module))
        if logger.isEnabledFor(level):
            logger.log(level, msg, *args)


def _wrap(fn: Any) -> Any:
    @functools.wraps(fn)
    def call(*args: Any, **kwargs: Any) -> Any:
        threshold = _threshold()
        # nested calls (callbacks from the native code) record into the outer capture
        if threshold is None or getattr(_state, "active", False):
            return fn(*args, **kwargs)
        _state.active = True
        _raw.log_start(threshold)
        try:
            return fn(*args, **kwargs)
        finally:
            _state.active = False
            emit(_raw.log_take())

    return call


class _Native:
    "The native module, its functions wrapped to emit log records."

    def __getattr__(self, name: str) -> Any:
        value = getattr(_raw, name)
        if callable(value) and not isinstance(value, type) and not name.startswith("log_"):
            value = _wrap(value)
        setattr(self, name, value)
        return value


native = _Native()
