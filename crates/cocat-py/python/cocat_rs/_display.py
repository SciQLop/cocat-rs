"""How projects, catalogues and events print: one line in a REPL, a card in Jupyter.

The native classes call these, so the layout lives in one place and reads as Python.
"""

from ._html import catalogue_html, event_html, project_html  # noqa: F401 - called from Rust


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
