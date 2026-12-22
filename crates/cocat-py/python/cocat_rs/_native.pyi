from datetime import datetime
from typing import Any, Literal, TypedDict

import numpy as np

Status = Literal["preliminary", "confirmed", "reviewed", "final", "rejected", "deleted"]
# unauthorized: sign in again. no_access: this account is no longer in the project.
Connection = Literal[
    "offline", "connecting", "synced", "unauthorized", "no_access", "too_large", "storage_full"
]
Vertex = tuple[datetime, float]
# (quantity, unit), e.g. ("frequency", "kHz") or ("energy", "eV").
ShapeAxis = tuple[str, str]

__version__: str

class NotFound(LookupError, RuntimeError): ...

class QueryError(ValueError):
    """A search that does not read."""

    position: int  # where, a character index from 0
    length: int | None  # how many characters the wrong part spans, when known
    message: str  # what is wrong, without the position
    suggestion: str | None  # the field likely meant

class ServerError(ValueError):
    status: int
    detail: str

class Unauthorized(ServerError): ...
class Forbidden(ServerError): ...
class ServerNotFound(ServerError, NotFound): ...
class ServerUnavailable(ServerError, ConnectionError): ...
class Conflict(ServerError): ...

class Catalogue:
    uuid: str
    name: str
    author: str | None
    created: datetime | None
    deleted: bool
    project: str
    @property
    def event_count(self) -> int: ...
    tags: set[str]
    columns: list[str]
    attributes: dict[str, Any]
    rule: dict[str, Any] | None
    @property
    def searches_public(self) -> bool: ...
    query: str | None
    def set_query(
        self, text: str, source: Catalogue | str | None = None, public: bool = False
    ) -> None: ...
    @property
    def query_source(self) -> Catalogue | None: ...
    shape_axis: ShapeAxis | None
    events: set[Event]
    @property
    def copied_from(self) -> list[dict[str, Any]]: ...
    def materialize(self, name: str) -> Catalogue: ...
    def to_pandas(self) -> Any: ...
    def to_polars(self) -> Any: ...
    def set_attributes(self, **attributes: Any) -> None: ...
    def remove_attributes(self, keys: str | list[str]) -> None: ...
    def add_events(self, events: list[Event | str]) -> None: ...
    def remove_events(self, events: list[Event | str]) -> None: ...
    def delete(self) -> None: ...
    def restore(self) -> None: ...
    def purge(self) -> None: ...
    def event_arrays(self, attributes: bool = False) -> dict[str, Any]: ...
    def event_attributes(
        self, keys: list[str] | None = None
    ) -> list[dict[str, Any]]: ...

class Event:
    uuid: str
    start: datetime
    stop: datetime
    range: tuple[datetime, datetime]
    author: str | None
    created: datetime | None
    origin: str | None
    status: Status
    confidence: float | None
    start_err: float | None
    stop_err: float | None
    shape: list[Vertex] | None
    source_id: str | None
    comment: str | None
    tags: set[str]
    products: set[str]
    attributes: dict[str, Any]
    catalogues: list[str]
    def set_attributes(self, **attributes: Any) -> None: ...
    def remove_attributes(self, keys: str | list[str]) -> None: ...
    def delete(self) -> None: ...
    def restore(self) -> None: ...
    def purge(self) -> None: ...

class ProjectInfo:
    def __init__(
        self,
        id: str,
        name: str,
        role: str,
        personal: bool = False,
        editors_can_share: bool = True,
    ) -> None: ...
    id: str
    name: str
    role: str
    personal: bool
    editors_can_share: bool

class Project:
    @staticmethod
    def open(cache_dir: str, project_id: str) -> Project: ...
    @staticmethod
    def at(url: str, cookie: str, project_id: str, version: int) -> Project: ...
    status: Connection
    @property
    def id(self) -> str: ...
    @property
    def name(self) -> str | None: ...
    def set_identity(self, project_name: str, email: str, personal: bool = False) -> None: ...
    def links(self) -> list[dict[str, Any]]: ...
    def link(self, catalogue: Catalogue) -> str: ...
    def unlink(self, id: str) -> bool: ...
    role: str | None
    read_only: bool
    def connect(
        self,
        url: str,
        cookie: str | None = None,
        credentials: tuple[str, str] | None = None,
    ) -> None: ...
    def set_cookie(self, cookie: str) -> None: ...
    def use_server(self, url: str | None, cookie: str | None = None) -> None: ...
    def close(self) -> None: ...
    def wait_synced(self, timeout: float | None = None) -> None: ...
    def next_batch(
        self, timeout: float | None = None
    ) -> list[dict[str, Any]] | None: ...
    def begin_batch(self) -> None: ...
    def end_batch(self) -> None: ...
    def catalogues(self) -> list[Catalogue]: ...
    def catalogue(self, uuid_or_name: str) -> Catalogue: ...
    def event(self, uuid: str) -> Event: ...
    def search(self, query: str) -> list[Event]: ...
    def search_public(self, query: str) -> dict[str, Any]: ...
    def parse_query(
        self, text: str, source: Catalogue | str | None = None, public: bool = False
    ) -> dict[str, Any]: ...
    def preview(
        self,
        search: str | dict[str, Any],
        source: Catalogue | str | None = None,
        public: bool = False,
        limit: int | None = None,
        attributes: bool = False,
    ) -> dict[str, Any]: ...
    def builder_rows(self, rule: dict[str, Any]) -> tuple[bool, list[BuilderRow]] | None: ...
    def matches(
        self,
        query: str,
        uuids: list[str | Event | tuple[Any, Any]],
        source: Catalogue | str | None = None,
    ) -> np.ndarray: ...  # bool, aligned to uuids
    def filter_words(
        self, text: str, uuids: list[str | Event | tuple[Any, Any]]
    ) -> np.ndarray: ...  # bool, aligned to uuids
    def query_kind(self, text: str, public: bool = False) -> QueryKind: ...
    def vocabulary(self, public: bool = False) -> Vocabulary: ...
    def create_smart_catalogue(
        self,
        name: str,
        query: str,
        source: Catalogue | str | None = None,
        public: bool = False,
    ) -> Catalogue: ...
    def trash(self) -> list[Event]: ...
    def existing_tags(self) -> list[str]: ...
    def attribute_types(self) -> dict[str, dict[str, str | None]]: ...
    def set_attribute_info(
        self,
        key: str,
        unit: str | None = None,
        description: str | None = None,
        type: Literal["number", "text", "bool", "date"] | None = None,
    ) -> None: ...
    def create_origin(
        self,
        kind: Literal["rule", "detector", "model", "import"],
        name: str,
        version: str | None = None,
        author: str | None = None,
        created: datetime | str | None = None,
        used: list[dict[str, str]] | None = None,
        parameters: Any = None,
        derived_from: str | None = None,
        id: str | None = None,
    ) -> str: ...
    def origin(self, id: str) -> dict[str, Any]: ...
    def event_arrays(
        self, events: list[Event | str], attributes: bool = False
    ) -> dict[str, Any]: ...
    def create_catalogue(
        self,
        name: str,
        author: str | None = None,
        uuid: str | None = None,
        tags: list[str] | None = None,
        attributes: dict[str, Any] | None = None,
        events: list[Event | str] | None = None,
        columns: list[str] | None = None,
    ) -> Catalogue: ...
    def create_event(
        self,
        start: datetime | str,
        stop: datetime | str,
        author: str | None = None,
        uuid: str | None = None,
        tags: list[str] | None = None,
        products: list[str] | None = None,
        attributes: dict[str, Any] | None = None,
        status: Status | None = None,
        confidence: float | None = None,
        start_err: float | None = None,
        stop_err: float | None = None,
        origin: str | None = None,
        source_id: str | None = None,
        created: datetime | str | None = None,
        comment: str | None = None,
        shape: list[Vertex] | None = None,
    ) -> Event: ...
    def merge(
        self, source: Project, choices: dict[str, Literal["target", "source", "both"]] | None = None
    ) -> MergeReport: ...
    def merge_conflicts(self, source: Project) -> dict[str, list[str]]: ...
    def save(self, timeout: float | None = None) -> None: ...
    def import_votable(self, path: str, table_name: str | None = None) -> int: ...
    def import_tscat_json(self, text: str, keep_existing: bool = False) -> list[str]: ...
    def import_tfcat(self, path: str, name: str | None = None) -> Catalogue: ...
    def import_csv(self, path: str, name: str | None = None) -> Catalogue: ...
    def import_hpevent(self, path: str, name: str | None = None) -> Catalogue: ...

def login(url: str, username: str, password: str) -> str: ...
def projects(url: str, cookie: str) -> list[ProjectInfo]: ...
def start_sign_in(url: str, name: str) -> dict[str, str | int]: ...
def poll_sign_in(url: str, poll: str) -> dict[str, str]: ...
def sign_out(url: str, token: str) -> None: ...
def account_id(url: str, cookie: str) -> str: ...
def account(url: str, cookie: str) -> dict[str, str | bool]: ...
def event_messages(
    url: str, cookie: str, project_id: str, event: str
) -> list[dict[str, Any]]: ...
def post_message(url: str, cookie: str, project_id: str, event: str, text: str) -> str: ...
def delete_message(url: str, cookie: str, project_id: str, message: str) -> None: ...
def message_counts(url: str, cookie: str, project_id: str) -> dict[str, int]: ...
def room_people(url: str, cookie: str, project_id: str) -> list[str]: ...
def mentions(url: str, cookie: str) -> list[dict[str, Any]]: ...
def history(
    url: str, cookie: str, project_id: str, catalogue: str | None = None
) -> list[dict[str, Any]]: ...
def version_changes(
    url: str,
    cookie: str,
    project_id: str,
    version: int,
    catalogue: str | None = None,
    since: int | None = None,
) -> dict[str, Any]: ...
def restore(
    url: str, cookie: str, project_id: str, version: int, catalogue: str | None = None
) -> bool: ...
def name_version(
    url: str, cookie: str, project_id: str, version: int, name: str | None
) -> None: ...
def commit(
    url: str,
    cookie: str,
    project_id: str,
    name: str | None = None,
    message: str | None = None,
) -> int: ...
def copy_version(
    url: str, cookie: str, project_id: str, version: int, name: str
) -> str: ...
def create_project(url: str, cookie: str, name: str) -> ProjectInfo: ...
def members(url: str, cookie: str, project_id: str) -> list[dict[str, str]]: ...
def set_role(
    url: str, cookie: str, project_id: str, user_id: str, role: str
) -> None: ...
def remove_member(url: str, cookie: str, project_id: str, user_id: str) -> None: ...
def invite(
    url: str,
    cookie: str,
    project_id: str,
    role: str,
    email: str | None = None,
    expires_in_days: int = 14,
    max_uses: int | None = None,
) -> dict[str, Any]: ...
def invitations(url: str, cookie: str, project_id: str) -> list[dict[str, Any]]: ...
def revoke_invitation(
    url: str, cookie: str, project_id: str, invitation_id: int
) -> None: ...
def project_groups(url: str, cookie: str, project_id: str) -> list[dict[str, str]]: ...
def set_editors_can_share(url: str, cookie: str, project_id: str, allowed: bool) -> None: ...
def project_url(url: str, project_id: str, share: bool = False) -> str: ...
def public_catalogues(url: str, cookie: str) -> list[dict[str, str | int | None]]: ...
def create_public_catalogue(
    url: str,
    cookie: str,
    name: str,
    folder: str | None = None,
    source: str | None = None,
    description: str | None = None,
    key: str | None = None,
) -> str: ...
def update_public_catalogue(
    url: str,
    cookie: str,
    id: str,
    name: str | None = None,
    folder: str | None = None,
    source: str | None = None,
    description: str | None = None,
) -> None: ...
def submit_catalogue(
    url: str,
    cookie: str,
    project_id: str,
    catalogue_uuid: str,
    title: str | None = None,
    folder: str | None = None,
    description: str | None = None,
    note: str | None = None,
) -> int: ...
def propose_change(
    url: str,
    cookie: str,
    public_id: str,
    project_id: str | None = None,
    name: str | None = None,
) -> dict[str, str]: ...
def copy_public_catalogue(
    url: str, cookie: str, public_id: str, project_id: str | None = None
) -> dict[str, str]: ...
def submit_update(
    url: str, cookie: str, project_id: str, catalogue_uuid: str, note: str | None = None
) -> int: ...
def submissions(url: str, cookie: str, mine: bool = False) -> list[dict[str, Any]]: ...
def review_submission(
    url: str,
    cookie: str,
    id: int,
    accept: bool,
    note: str | None = None,
    catalogue: str | None = None,
) -> dict[str, Any]: ...
def withdraw_submission(url: str, cookie: str, id: int) -> dict[str, Any]: ...
def export_votable(catalogues: Catalogue | list[Catalogue]) -> str: ...
def export_csv(catalogues: Catalogue | list[Catalogue]) -> str: ...
def export_hpevent(catalogues: Catalogue | list[Catalogue]) -> str: ...
def export_tscat_json(catalogues: Catalogue | list[Catalogue]) -> str: ...
def tfcat_json(
    catalogue: Catalogue, value_range: tuple[float, float] | None = None
) -> str: ...
def rule_from_tscat(predicate: dict[str, Any]) -> dict[str, Any]: ...
def parse_query(text: str) -> dict[str, Any]: ...

FieldKind = Literal[
    "text", "number", "time", "duration", "choice", "tags", "catalogue", "attribute", "presence"
]
Test = Literal[
    "contains", "is", "is_not", "matches", "more_than", "at_least", "less_than", "at_most",
    "on", "after", "before", "in_last_days", "is_set", "is_not_set",
]

class MergeReport(TypedDict):
    catalogues: int
    events: int
    kept: int
    conflicts: list[str]
    copies: dict[str, str]

class QueryField(TypedDict, total=False):
    name: str
    kind: FieldKind
    label: str
    values: list[str]  # only for a "choice"

class QueryTest(TypedDict):
    test: Test
    label: str
    needs_value: bool

class BuilderRow(TypedDict):
    field: str
    test: Test
    value: str

def query_fields() -> list[QueryField]: ...
def query_tests(kind: FieldKind) -> list[QueryTest]: ...
def clause(field: str, test: Test, value: str = "") -> str: ...
def search_text(clauses: list[str], any: bool = False) -> str: ...
def builder_rows(rule: dict[str, Any]) -> tuple[bool, list[BuilderRow]] | None: ...

QueryKind = Literal["empty", "words", "rule", "broken"]

class Vocabulary(TypedDict, total=False):
    tags: list[str]
    authors: list[str]
    catalogues: list[str]
    attributes: list[str]
    attribute_values: dict[str, list[str]]

class Piece(TypedDict, total=False):
    kind: Literal["space", "keyword", "bracket", "word", "term"]
    text: str
    field: str  # a term only
    op: str  # a term only: ":" and any comparison, e.g. ":>="
    value: str  # a term only

class Suggestion(TypedDict):
    insert: str
    kind: str  # "keyword", "field", "attribute", "value", "tag", "author", "catalogue", "status", "time", "length"
    detail: Literal["field", "attribute", "tag", "catalogue", "author", "value", "keyword"]

Completion = TypedDict(
    "Completion", {"from": int, "to": int, "suggestions": list[Suggestion]}
)

class Preset(TypedDict):
    name: str
    query: str

def query_kind(text: str) -> QueryKind: ...
def pieces(text: str) -> list[Piece]: ...
def complete(text: str, cursor: int, vocabulary: Vocabulary) -> Completion | None: ...
def accept(text: str, completion: Completion, suggestion: Suggestion) -> tuple[str, int]: ...
def presets(me: str) -> list[Preset]: ...
