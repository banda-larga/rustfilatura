"""
Meta-functions to be applied module-wide.
"""

import gc

from . import _rustfilatura as _native
from .deduplication import LRU_TEST


def reset_caches() -> None:
    """Reset all known LRU caches used to speed up processing.
    This may release some memory."""
    LRU_TEST.clear()
    _native.reset_caches()
    gc.collect()
