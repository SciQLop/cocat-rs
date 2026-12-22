"""The Jupyter face of projects, catalogues and events: a card, styled like the web app.

Colours are the web app's tokens (crates/cocat-web/style.css), dark under a dark
JupyterLab or VS Code theme; the OS setting is not followed, a light notebook stays light.
"""

from html import escape

import numpy as np

ROWS = 20
# Up to this many events, each is drawn as its own span; past it, a histogram reads better.
SPANS = 200
BINS = 60

CSS = """
<style>
.cocat-repr {
  --c-surface: #ffffff; --c-quiet: #fbfbfc; --c-ink: #1c2331; --c-muted: #5f6b7e;
  --c-rule: #e1e5ec; --c-row: #eef0f4; --c-accent: #2753b8; --c-span: #f0ad2e;
  --c-live: #1f9d55; --c-danger: #b42318; --c-smart: #7c4dcc; --c-chip: #eef0f4;
  --c-tag: #eef2fb; --c-axis: #8a93a3;
  --c-owner: #8a5300; --c-owner-bg: #fdf1dc; --c-editor: #2753b8; --c-editor-bg: #e8eefb;
  --c-viewer: #17695f; --c-viewer-bg: #e3f3f0;
  --c-mono: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-family: var(--jp-ui-font-family, system-ui, sans-serif); font-size: 13px;
  color: var(--c-ink); background: var(--c-surface); border: 1px solid var(--c-rule);
  border-radius: 6px; max-width: 980px; overflow: hidden; line-height: 1.4;
  color-scheme: light;
}
[data-jp-theme-light="false"] .cocat-repr, body.vscode-dark .cocat-repr,
html[data-theme="dark"] .cocat-repr {
  --c-surface: #181e29; --c-quiet: #151a24; --c-ink: #e4e8ef; --c-muted: #97a1b3;
  --c-rule: #283041; --c-row: #222a38; --c-accent: #7c9ff2; --c-live: #4cc38a;
  --c-danger: #f2786d; --c-smart: #b394f0; --c-chip: #232b3a; --c-tag: #1f2a44;
  --c-axis: #5d6779;
  --c-owner: #f0b45e; --c-owner-bg: #33260f; --c-editor: #8fb0f7; --c-editor-bg: #1f2a44;
  --c-viewer: #6fd0c0; --c-viewer-bg: #12302c;
  color-scheme: dark;
}
.cocat-repr * { box-sizing: border-box; }
.cocat-repr .c-head { display: flex; align-items: baseline; gap: 8px; flex-wrap: wrap;
  padding: 10px 14px; background: var(--c-quiet); border-bottom: 1px solid var(--c-rule); }
.cocat-repr .c-kind { font-size: 10px; font-weight: 600; letter-spacing: .08em;
  text-transform: uppercase; color: var(--c-muted); }
.cocat-repr .c-name { font-size: 15px; font-weight: 600; }
.cocat-repr .c-id { margin-left: auto; font-family: var(--c-mono); font-size: 11px;
  color: var(--c-muted); }
.cocat-repr .c-meta { display: flex; gap: 6px 16px; flex-wrap: wrap; padding: 8px 14px;
  color: var(--c-muted); font-size: 12px; }
.cocat-repr .c-meta b { color: var(--c-ink); font-weight: 500; }
.cocat-repr .c-chip { display: inline-block; padding: 1px 8px; border-radius: 999px;
  background: var(--c-chip); color: var(--c-ink); font-size: 11px; white-space: nowrap; }
.cocat-repr .c-tag { background: var(--c-tag); color: var(--c-accent); margin: 1px 2px 1px 0; }
.cocat-repr .c-smart { background: transparent; border: 1px solid var(--c-smart);
  color: var(--c-smart); }
.cocat-repr .c-bad { background: transparent; border: 1px solid var(--c-danger);
  color: var(--c-danger); }
.cocat-repr .c-owner { background: var(--c-owner-bg); color: var(--c-owner); }
.cocat-repr .c-editor { background: var(--c-editor-bg); color: var(--c-editor); }
.cocat-repr .c-viewer { background: var(--c-viewer-bg); color: var(--c-viewer); }
.cocat-repr .c-dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%;
  background: var(--c-axis); margin-right: 5px; vertical-align: 0; }
.cocat-repr .c-dot.synced { background: var(--c-live); }
.cocat-repr .c-dot.unauthorized, .cocat-repr .c-dot.no_access { background: var(--c-danger); }
.cocat-repr .c-axis { padding: 10px 14px 6px; }
.cocat-repr .c-axis svg { display: block; width: 100%; height: 28px;
  border-bottom: 1px solid var(--c-axis); }
.cocat-repr .c-axis .c-ends { display: flex; justify-content: space-between;
  font-family: var(--c-mono); font-size: 10px; color: var(--c-muted); padding-top: 3px; }
.cocat-repr details { border-top: 1px solid var(--c-rule); }
.cocat-repr summary { cursor: pointer; padding: 6px 14px; color: var(--c-muted);
  font-size: 12px; user-select: none; }
.cocat-repr .c-scroll { max-height: 380px; overflow: auto; scrollbar-color: var(--c-axis) transparent; }
.cocat-repr table { border-collapse: collapse; width: 100%; margin: 0; font-size: 12px; }
.cocat-repr th { position: sticky; top: 0; background: var(--c-quiet); color: var(--c-muted);
  font-weight: 500; text-align: left; padding: 5px 14px; border-bottom: 1px solid var(--c-rule); }
.cocat-repr td { text-align: left; padding: 4px 14px; border-bottom: 1px solid var(--c-row);
  vertical-align: top; color: var(--c-ink); background: transparent; }
.cocat-repr tr:last-child td { border-bottom: none; }
.cocat-repr tbody tr:hover td { background: var(--c-quiet); }
.cocat-repr .c-time, .cocat-repr .c-uuid { font-family: var(--c-mono); white-space: nowrap; }
.cocat-repr .c-uuid { color: var(--c-muted); font-size: 11px; }
.cocat-repr .c-num { text-align: right; font-variant-numeric: tabular-nums; }
.cocat-repr .c-bar { display: inline-block; height: 6px; border-radius: 3px;
  background: var(--c-accent); opacity: .55; margin-left: 8px; vertical-align: 1px; }
.cocat-repr .c-more { padding: 6px 14px; color: var(--c-muted); font-size: 12px;
  border-top: 1px solid var(--c-row); }
.cocat-repr .c-empty { padding: 10px 14px; color: var(--c-muted); font-style: italic; }
</style>
"""


def stamp(time):
    """To the second, or the millisecond when it has one: microseconds only add noise here."""
    precision = "milliseconds" if time.microsecond else "seconds"
    return time.replace(tzinfo=None).isoformat(" ", timespec=precision)


def duration(seconds):
    for limit, unit, size in ((60, "s", 1), (3600, "min", 60), (86400, "h", 3600)):
        if seconds < limit:
            return f"{seconds / size:.3g} {unit}"
    return f"{seconds / 86400:.3g} d"


def _value(value):
    if isinstance(value, float):
        return f"{value:.6g}"
    return "" if value is None else str(value)


def _chip(text, kind=""):
    return f'<span class="c-chip {kind}">{escape(text)}</span>'


def _tags(tags):
    return "".join(_chip(tag, "c-tag") for tag in sorted(tags or ()))


def _cell(content, kind=""):
    return f'<td class="{kind}">{content}</td>'


def _table(header, rows):
    head = "".join(
        f'<th class="{"c-num" if label == "events" else ""}">{escape(label)}</th>'
        for label in header
    )
    body = "".join(f"<tr>{''.join(row)}</tr>" for row in rows)
    return f'<div class="c-scroll"><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>'


def _card(kind, name, chips, identifier, *sections):
    head = (
        f'<div class="c-head"><span class="c-kind">{kind}</span>'
        f'<span class="c-name">{escape(name)}</span>{"".join(chips)}'
        f'<span class="c-id">{escape(identifier)}</span></div>'
    )
    return f'{CSS}<div class="cocat-repr">{head}{"".join(sections)}</div>'


def _meta(pairs):
    items = "".join(f"<span>{label} <b>{value}</b></span>" for label, value in pairs if value)
    return f'<div class="c-meta">{items}</div>' if items else ""


def _section(title, content, open_=True):
    return f'<details{" open" if open_ else ""}><summary>{escape(title)}</summary>{content}</details>'


def _size_chip(catalogue):
    if catalogue.query is not None:
        return _chip(f"search: {catalogue.query}", "c-smart")
    count = catalogue.event_count
    return _chip(f"{count} event{'' if count == 1 else 's'}")


def project_html(project):
    catalogues = sorted(project.catalogues(), key=lambda c: c.name.casefold())
    counts = [c.event_count for c in catalogues]
    largest = max(counts, default=0) or 1
    rows = [_catalogue_row(c, count, largest) for c, count in zip(catalogues, counts)]
    status = f'<span class="c-chip"><span class="c-dot {project.status}"></span>{escape(project.status)}</span>'
    role = [_chip(project.role, f"c-{project.role}")] if project.role else []
    count = f"{len(catalogues)} catalogue{'' if len(catalogues) == 1 else 's'}"
    body = _table(("name", "events", "tags", "uuid"), rows) if rows else '<div class="c-empty">No catalogues yet.</div>'
    return _card(
        "project", project.name or project.id, [status, *role, _chip(count)], project.id, body
    )


def _catalogue_row(catalogue, count, largest):
    if catalogue.query is not None:
        size = _chip(f"search: {catalogue.query}", "c-smart")
    else:
        width = round(60 * count / largest)
        bar = f'<span class="c-bar" style="width:{max(width, 2)}px"></span>' if width else ""
        size = f"{count}{bar}"
    return (
        _cell(f"<b>{escape(catalogue.name)}</b>"),
        _cell(size, "c-num"),
        _cell(_tags(catalogue.tags)),
        _cell(escape(catalogue.uuid[:8]), "c-uuid"),
    )


def _micros(times):
    return times.astype("datetime64[us]").astype(np.int64)


def _moment(micros):
    return np.datetime64(int(micros), "us").item()


def _date(micros):
    return stamp(_moment(micros))


def _axis(starts, stops):
    """Where the events fall: a span each, or a histogram when there are many."""
    first, last = int(starts.min()), int(stops.max())
    width = max(last - first, 1)
    if len(starts) <= SPANS:
        marks = "".join(
            f'<rect x="{1000 * (a - first) / width:.2f}" y="4" '
            f'width="{max(1000 * (b - a) / width, 1.5):.2f}" height="20" rx="1.5" />'
            for a, b in zip(starts.tolist(), stops.tolist())
        )
        fill = "fill:var(--c-span);fill-opacity:.75"
    else:
        counts, _ = np.histogram(starts, bins=BINS, range=(first, last))
        top = counts.max() or 1
        step = 1000 / BINS
        marks = "".join(
            f'<rect x="{i * step + 1:.2f}" y="{28 - 26 * n / top:.2f}" '
            f'width="{step - 2:.2f}" height="{26 * n / top:.2f}" rx="1" />'
            for i, n in enumerate(counts.tolist())
        )
        fill = "fill:var(--c-accent);fill-opacity:.7"
    return (
        f'<div class="c-axis"><svg viewBox="0 0 1000 28" preserveAspectRatio="none" '
        f'style="{fill}">{marks}</svg><div class="c-ends"><span>{_moment(first):%Y-%m-%d}</span>'
        f"<span>{_moment(last):%Y-%m-%d}</span></div></div>"
    )


def _event_row(arrays, columns, i, start, stop):
    attributes = arrays["attributes"][i]
    return (
        _cell(escape(_date(start)), "c-time"),
        _cell(escape(_date(stop)), "c-time"),
        _cell(escape(duration((stop - start) / 1e6)), "c-num"),
        _cell(_tags(arrays["tags"][i])),
        *(_cell(escape(_value(attributes.get(key)))) for key in columns),
    )


def catalogue_html(catalogue, rows=ROWS):
    arrays = catalogue.event_arrays(attributes=True)
    starts, stops = _micros(arrays["start"]), _micros(arrays["stop"])
    order = np.argsort(starts, kind="stable")
    columns = catalogue.columns
    chips = [_size_chip(catalogue)]
    if catalogue.deleted:
        chips.append(_chip("deleted", "c-bad"))
    meta = _meta(
        [
            ("author", escape(catalogue.author or "")),
            ("created", escape(stamp(catalogue.created)) if catalogue.created else ""),
            ("tags", _tags(catalogue.tags)),
        ]
    )
    if not len(order):
        return _card("catalogue", catalogue.name, chips, catalogue.uuid, meta, '<div class="c-empty">No events.</div>')
    table = _table(
        ("start", "stop", "duration", "tags", *columns),
        (_event_row(arrays, columns, i, starts[i], stops[i]) for i in order[:rows]),
    )
    hidden = len(order) - rows
    more = f'<div class="c-more">… and {hidden} more; <code>catalogue.to_pandas()</code> has them all</div>' if hidden > 0 else ""
    title = f"Events, first {rows} of {len(order)}" if hidden > 0 else f"Events ({len(order)})"
    return _card(
        "catalogue", catalogue.name, chips, catalogue.uuid, meta,
        _axis(starts, stops), _section(title, table + more),
    )


def event_html(event):
    seconds = (event.stop - event.start).total_seconds()
    chips = [_chip(duration(seconds)), _chip(event.status)]
    meta = _meta(
        [
            ("author", escape(event.author or "")),
            ("tags", _tags(event.tags)),
            ("confidence", escape(_value(event.confidence))),
        ]
    )
    rows = [
        (_cell(escape(key)), _cell(escape(_value(value))))
        for key, value in sorted(event.attributes.items())
    ]
    attributes = _section(f"Attributes ({len(rows)})", _table(("key", "value"), rows)) if rows else ""
    return _card("event", f"{stamp(event.start)} – {stamp(event.stop)}", chips, event.uuid, meta, attributes)
