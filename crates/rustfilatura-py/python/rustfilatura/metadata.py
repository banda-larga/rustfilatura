"""Module bundling all functions needed to scrape metadata from webpages."""

from typing import Any

from . import _rustfilatura as _native
from ._convert import native_input, to_document
from .settings import Document


def extract_metadata(
    filecontent: Any,
    default_url: str | None = None,
    date_config: dict[str, Any] | None = None,
    extensive: bool = True,
    author_blacklist: set[str] | None = None,
) -> Document:
    """Main process for metadata extraction (see trafilatura.metadata.extract_metadata)."""
    if date_config is not None:
        date_config = {k: (v.isoformat() if hasattr(v, "isoformat") and not isinstance(v, str) else v) for k, v in date_config.items()}
    data = _native.extract_metadata(native_input(filecontent), default_url, date_config, extensive, list(author_blacklist or ()))
    return to_document(data)
