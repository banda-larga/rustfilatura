"""
rustfilatura: a Rust port of trafilatura with the same Python API.
"""

__title__ = "rustfilatura"
__author__ = "Adrien Barbaresi and contributors (original); Rust port"
__license__ = "Apache-2.0"

import logging

from ._rustfilatura import __trafilatura_version__, __version__, get_memory_mode, set_memory_mode
from .baseline import baseline, html2txt
from .core import bare_extraction, extract, extract_many, extract_with_metadata
from .downloads import fetch_response, fetch_url
from .metadata import extract_metadata
from .utils import load_html

logging.getLogger(__name__).addHandler(logging.NullHandler())

__all__ = [
    "bare_extraction",
    "baseline",
    "extract",
    "extract_many",
    "extract_metadata",
    "extract_with_metadata",
    "fetch_response",
    "fetch_url",
    "html2txt",
    "load_html",
    "set_memory_mode",
    "get_memory_mode",
]
