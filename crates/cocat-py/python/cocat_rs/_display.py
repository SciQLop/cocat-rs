"""How projects, catalogues and events print: one line in a REPL, a table in Jupyter.

The native classes call these, so the layout lives in one place and reads as Python.
"""

from html import escape

import numpy as np

ROWS = 20


def when(time):
    return time.replace(tzinfo=None).isoformat(" ")


def _short(uuid):
    return uuid[:8]


def _tags(tags):
    return ", ".join(sorted(tags or ()))


def _plural(count, word):
    return f"{count} {word}{'' if count == 1 else 's'}"


def _size(catalogue):
    """Its event count, or its search: counting a search could ask the public server."""
    if catalogue.query is not None:
        return f"search: {catalogue.query}"
    return _plural(catalogue.event_count, "event")


def event_repr(event):
    tags = f" [{_tags(event.tags)}]" if event.tags else ""
    return f"<Event {when(event.start)} – {when(event.stop)}{tags} · {_short(event.uuid)}>"


def catalogue_repr(catalogue):
    deleted = " · deleted" if catalogue.deleted else ""
    return f"<Catalogue {catalogue.name!r} · {_size(catalogue)}{deleted} · {_short(catalogue.uuid)}>"


def project_repr(project):
    label = project.name or project.id
    return f"<Project {label!r} · {_plural(len(project.catalogues()), 'catalogue')} · {project.status}>"


def project_info_repr(info):
    personal = ", personal=True" if info.personal else ""
    return f"ProjectInfo(name={info.name!r}, role={info.role!r}, id={info.id!r}{personal})"


def _table(header, rows):
    head = "".join(f"<th>{escape(str(cell))}</th>" for cell in header)
    body = "".join(
        "<tr>" + "".join(f"<td>{escape(str(cell))}</td>" for cell in row) + "</tr>"
        for row in rows
    )
    return f"<table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table>"


def _title(text):
    return f"<p><b>{escape(text)}</b></p>"


def project_html(project):
    rows = [
        (catalogue.name, _size(catalogue), _tags(catalogue.tags), catalogue.uuid)
        for catalogue in sorted(project.catalogues(), key=lambda c: c.name.casefold())
    ]
    return _title(project_repr(project)) + _table(("name", "events", "tags", "uuid"), rows)


def _event_rows(arrays, columns, order):
    for i in order:
        attributes = arrays["attributes"][i]
        yield (
            when(arrays["start"][i].astype("datetime64[us]").item()),
            when(arrays["stop"][i].astype("datetime64[us]").item()),
            _tags(arrays["tags"][i]),
            *(attributes.get(key, "") for key in columns),
        )


def catalogue_html(catalogue, rows=ROWS):
    arrays = catalogue.event_arrays(attributes=True)
    order = np.argsort(arrays["start"], kind="stable")
    columns = catalogue.columns
    table = _table(
        ("start", "stop", "tags", *columns), _event_rows(arrays, columns, order[:rows])
    )
    hidden = len(order) - rows
    more = f"<p>… and {hidden} more</p>" if hidden > 0 else ""
    return _title(catalogue_repr(catalogue)) + table + more


def event_html(event):
    fields = {
        "start": when(event.start),
        "stop": when(event.stop),
        "tags": _tags(event.tags),
        "status": event.status,
        "author": event.author or "",
        "uuid": event.uuid,
        **event.attributes,
    }
    return _table(("field", "value"), fields.items())
