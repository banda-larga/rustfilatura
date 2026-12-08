"""
Meta-functions to be applied module-wide.
"""

import gc

from ._logging import native as _native
from .deduplication import LRU_TEST, _vector_to_add, is_similar_domain
from .downloads import _load_cookie_file
from .readability_lxml import _attribute_weight
from .utils import line_processing, return_printables_and_spaces, trim

# trafilatura also resets htmldate's and courlan's caches: their ports are native here (cleared by
# _native.reset_caches), the Python packages are only reset when installed
try:
    from courlan.meta import clear_caches as reset_caches_courlan
except ImportError:  # pragma: no cover
    def reset_caches_courlan() -> None:
        "courlan is not installed: nothing to reset."

try:
    from htmldate.meta import reset_caches as reset_caches_htmldate
except ImportError:  # pragma: no cover
    def reset_caches_htmldate() -> None:
        "htmldate is not installed: nothing to reset."


def reset_caches() -> None:
    """Reset all known LRU caches used to speed up processing.
    This may release some memory."""
    # handles htmldate and charset_normalizer (Python packages, if installed)
    reset_caches_htmldate()
    # courlan
    reset_caches_courlan()
    # own (Python helpers shipped as in trafilatura)
    is_similar_domain.cache_clear()
    line_processing.cache_clear()
    return_printables_and_spaces.cache_clear()
    trim.cache_clear()
    LRU_TEST.clear()
    _vector_to_add.cache_clear()
    _attribute_weight.cache_clear()
    _load_cookie_file.cache_clear()
    # native caches (dates, URLs, charset detection, cookie files...)
    _native.reset_caches()
    # garbage collection
    gc.collect()
