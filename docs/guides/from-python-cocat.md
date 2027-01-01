# Coming from the old cocat package

The first cocat was a Python package named `cocat`. It is no longer developed. `cocat-rs`
replaces it: same idea, same catalogues, new server and new package.

The old package can't connect to the new server, and the SciQLop server is a new one. So a
script that says `import cocat` needs the change below.

## Change your scripts

```sh
pip install cocat-rs
```

The calls you know are in `cocat_rs.api`, under the same names. Most scripts only need another
import:

```python
# before
from cocat import create_catalogue, create_event, log_in, refresh, save, set_config

# after
from cocat_rs.api import create_catalogue, create_event, log_in, refresh, save, set_config
```

A few things differ:

| Before | Now |
|---|---|
| `set_config(room_id="...")` | `set_config(project_id="...")` |
| `set_config(file_path="updates.y")`, a file | `set_config(file_path="updates")`, a folder |
| `catalogue.add_events(event)` | `catalogue.add_events([event])`, always a list |
| `get_event(uuid)` with a `UUID` | `get_event(str(uuid))` |
| `start=1738281600`, a number | a `datetime` or a string such as `"2025-01-31"` |
| `create_event(rating=7)` | `confidence=0.7`, from 0 to 1, or `attributes={"rating": 7}` |
| `export_votable_file(catalogues, path)` | `export_votable(catalogues, path)` |
| `refresh()` only receives changes | `refresh()` also sends yours |

For a new script, prefer `cc.login()` and `cc.open()`. They don't need a password in the
script, and they give you history, search and pandas. See [Python and Jupyter](python.md).

## Bring catalogues you only have on your computer

The projects of the old SciQLop server were copied to the new one: sign in and check yours is
there. For a catalogue that only lives in a local `.y` file, go through a VOTable. Writing one
with the old package needs `astropy`:

```sh
pip install cocat astropy
```

```python
from cocat import DB, export_votable_file
from wire_file import FileClient

db = DB()
with FileClient(doc=db.doc, path="updates.y") as file:
    file.pull()
    for number, catalogue in enumerate(db.catalogues):
        export_votable_file(catalogue, f"catalogue-{number}.xml")
```

Then import the files in the browser, or with `project.import_votable("catalogue-0.xml")`. See
[Bring your catalogues in](import-export.md). A rating comes back as an attribute named
`rating`.

## Move a server

One command copies the accounts, projects and catalogues of a Python server:
[Moving from the Python server](https://github.com/SciQLop/cocat-rs/blob/main/README.md#moving-from-the-python-server).
