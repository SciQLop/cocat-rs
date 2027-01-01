# cocat-rs

**Lists of time intervals that you and your colleagues build together, from Python, a web
browser or [SciQLop](https://sciqlop.github.io).**

An event is a start, a stop and whatever you want to say about it. A catalogue is a named list
of events. cocat keeps them on a server and keeps everyone in step, live.

```sh
pip install cocat-rs
```

```python
import cocat_rs as cc

cc.login()           # opens your browser, once per computer
project = cc.open()  # your own project

shocks = project.create_catalogue(name="Bow shock crossings")
event = project.create_event(start="2019-12-01T10:15:00Z", stop="2019-12-01T10:17:30Z")
shocks.add_events([event])
project.save()
```

- [Documentation](https://cocat-rs.readthedocs.io)
- [Python and Jupyter guide](https://cocat-rs.readthedocs.io/en/latest/guides/python/)
- [Source code and issues](https://github.com/SciQLop/cocat-rs)

## Coming from `cocat`?

This package replaces the older `cocat` package, which is no longer developed. Most scripts
only need another import:
[how to move](https://cocat-rs.readthedocs.io/en/latest/guides/from-python-cocat/).
