"""htmldate.find_date, backed by the native port of htmldate
(rustfilatura does not depend on the htmldate package)."""

from datetime import datetime
from typing import Any

from ._logging import native as _native
from ._convert import native_input


def _iso(value: Any) -> str | None:
    return value.isoformat() if isinstance(value, datetime) else value


def find_date(
    htmlobject: Any,
    extensive_search: bool = True,
    original_date: bool = False,
    outputformat: str = "%Y-%m-%d",
    url: str | None = None,
    verbose: bool = False,
    min_date: datetime | str | None = None,
    max_date: datetime | str | None = None,
    deferred_url_extractor: bool = False,
) -> str | None:
    "Extract dates from HTML documents using markup analysis and text patterns."
    return _native.htmldate_find_date(
        native_input(htmlobject),
        extensive_search,
        original_date,
        outputformat,
        url,
        _iso(min_date),
        _iso(max_date),
        deferred_url_extractor,
    )
