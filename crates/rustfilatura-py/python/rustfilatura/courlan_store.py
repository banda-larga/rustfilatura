"""courlan.UrlStore backed by the native store."""

import pickle
from collections import deque
from datetime import datetime, timedelta
from enum import Enum
from typing import Any
from urllib.robotparser import RobotFileParser

from ._logging import native as _native
from ._net import rules_from_spec, rules_spec


class State(Enum):
    "Record state information about a domain or host."

    OPEN = 1
    ALL_VISITED = 2
    BUSTED = 3


class UrlPathTuple:
    "Class storing information for URL paths relative to a domain/host."

    __slots__ = ("urlpath", "visited")

    def __init__(self, urlpath: str, visited: bool) -> None:
        self.urlpath: bytes = urlpath.encode("utf-8")
        self.visited: bool = visited

    def path(self) -> str:
        "Get the URL path as string."
        return self.urlpath.decode("utf-8")


class DomainEntry:
    "Class to record host-related information and URL paths."

    __slots__ = ("count", "cursor", "rules", "state", "timestamp", "total", "tuples")

    def __init__(self, state: State = State.OPEN) -> None:
        self.count: int = 0
        # all URLs before the cursor are visited
        self.cursor: int = 0
        self.rules: RobotFileParser | None = None
        self.state: State = state
        self.timestamp: datetime | None = None
        self.total: int = 0
        self.tuples: deque[UrlPathTuple] = deque()


class UrlStore:
    """Defines a class to store domain-classified URLs and perform checks against it
    (same API as courlan.UrlStore, native implementation)."""

    __slots__ = ("_store", "verbose")

    def __init__(
        self,
        compressed: bool = False,
        language: str | None = None,
        strict: bool = False,
        trailing_slash: bool = True,
        verbose: bool = False,
    ) -> None:
        self._store = _native.UrlStore(bool(compressed), language, bool(strict), bool(trailing_slash), bool(verbose))
        self.verbose = verbose

    @classmethod
    def _wrap(cls, native: Any) -> "UrlStore":
        obj = cls.__new__(cls)
        obj._store, obj.verbose = native, False
        return obj

    # attributes
    @property
    def done(self) -> bool:
        return self._store.done

    @done.setter
    def done(self, value: bool) -> None:
        self._store.done = value

    @property
    def compressed(self) -> bool:
        return self._store.compressed

    @property
    def language(self) -> str | None:
        return self._store.language

    @property
    def strict(self) -> bool:
        return self._store.strict

    @property
    def trailing_slash(self) -> bool:
        return self._store.trailing_slash

    # storage
    def add_urls(self, urls: list[str] | None = None, appendleft: list[str] | None = None, visited: bool = False) -> None:
        self._store.add_urls(None if urls is None else list(urls), None if appendleft is None else list(appendleft), visited)

    def add_from_html(self, htmlstring: str, url: str, external: bool = False, lang: str | None = None, with_nav: bool = True) -> None:
        self._store.add_from_html(htmlstring, url, external, lang, with_nav)

    def discard(self, domains: list[str]) -> None:
        self._store.discard(list(domains))

    def reset(self) -> None:
        self._store.reset()

    # domains and URLs
    @property
    def urldict(self) -> dict[str, DomainEntry]:
        """The domain entries, as courlan's UrlStore.urldict (a snapshot: changing it does not
        change the store)."""
        out: dict[str, DomainEntry] = {}
        for domain, count, cursor, rules, state, timestamp, total, tuples in self._store._domain_entries():
            entry = DomainEntry(State(state))
            entry.count, entry.cursor, entry.total = count, cursor, total
            entry.rules = rules_from_spec(rules)
            entry.timestamp = None if timestamp is None else datetime(1970, 1, 1) + timedelta(microseconds=timestamp)
            entry.tuples = deque(UrlPathTuple(path, visited) for path, visited in tuples)
            out[domain] = entry
        return out

    def get_known_domains(self) -> list[str]:
        return self._store.get_known_domains()

    def get_unvisited_domains(self) -> list[str]:
        return self._store.get_unvisited_domains()

    def is_known_domain(self, domain: str) -> bool:
        return self._store.is_known_domain(domain)

    def is_exhausted_domain(self, domain: str) -> bool:
        return self._store.is_exhausted_domain(domain)

    def unvisited_websites_number(self) -> int:
        return self._store.unvisited_websites_number()

    def find_known_urls(self, domain: str) -> list[str]:
        return self._store.find_known_urls(domain)

    def find_unvisited_urls(self, domain: str) -> list[str]:
        return self._store.find_unvisited_urls(domain)

    def filter_unknown_urls(self, urls: list[str]) -> list[str]:
        return self._store.filter_unknown_urls(list(urls))

    def filter_unvisited_urls(self, urls: list[str]) -> list[str]:
        return self._store.filter_unvisited_urls(list(urls))

    def has_been_visited(self, url: str) -> bool:
        return self._store.has_been_visited(url)

    def is_known(self, url: str) -> bool:
        return self._store.is_known(url)

    # downloads
    def get_url(self, domain: str, as_visited: bool = True) -> str | None:
        return self._store.get_url(domain, as_visited)

    def get_download_urls(self, time_limit: float = 10, max_urls: int = 10000) -> list[str]:
        return self._store.get_download_urls(float(time_limit), max_urls)

    def establish_download_schedule(self, max_urls: int = 100, time_limit: int = 10) -> list[tuple[float, str]]:
        return self._store.establish_download_schedule(max_urls, time_limit)

    # crawling rules
    def store_rules(self, website: str, rules: RobotFileParser | None) -> None:
        self._store._store_rules(website, rules_spec(rules))

    def get_rules(self, website: str) -> RobotFileParser | None:
        return rules_from_spec(self._store._get_rules(website))

    def get_crawl_delay(self, website: str, default: float = 5) -> float:
        return self._store.get_crawl_delay(website, float(default))

    # general info
    def get_all_counts(self) -> list[int]:
        return self._store.get_all_counts()

    def total_url_number(self) -> int:
        return self._store.total_url_number()

    def download_threshold_reached(self, threshold: float) -> bool:
        return self._store.download_threshold_reached(float(threshold))

    def dump_urls(self) -> list[str]:
        return self._store.dump_urls()

    def print_unvisited_urls(self) -> None:
        urls = self._store._unvisited_urls()
        if urls:
            print("\n".join(urls), flush=True)

    def print_urls(self) -> None:
        urls = self._store._url_lines()
        if urls:
            print("\n".join(urls), flush=True)

    # persistence: the URLs with their visited flag and the settings
    def __getstate__(self) -> dict[str, Any]:
        return {
            "settings": (self.compressed, self.language, self.strict, self.trailing_slash),
            "lines": self._store._url_lines(),
            "rules": {d: self._store._get_rules(d) for d in self.get_known_domains()},
            "done": self.done,
        }

    def __setstate__(self, state: dict[str, Any]) -> None:
        self._store = _native.UrlStore(*state["settings"], False)
        self.verbose = False
        visited, todo = [], []
        for line in state["lines"]:
            url, _, flag = line.rpartition("\t")
            (visited if flag == "True" else todo).append(url)
        self._store.add_urls(todo, None, False)
        self._store.add_urls(visited, None, True)
        for domain, spec in state["rules"].items():
            if spec is not None:
                self._store._store_rules(domain, spec)
        self._store.done = state["done"]

    def write(self, filename: str) -> None:
        "Write the URL store to disk as a pickle file, see load_store()."
        with open(filename, "wb") as output:
            pickle.dump(self, output)


def load_store(filename: str) -> UrlStore:
    "Load a URL store from disk (pickle: only load files you have written yourself)."
    with open(filename, "rb") as output:
        url_store: UrlStore = pickle.load(output)
    return url_store
