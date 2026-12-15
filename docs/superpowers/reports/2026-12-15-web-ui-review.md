# Web app review: ergonomics, exploration, collaboration (2026-12-15)

How this was done: a local server (debug build, bundle of 2026-12-11), two accounts, the
"Published lists" provider run (174 public catalogues), one CSV imported by hand, one
public catalogue copied into a shared project, both accounts in it at once. Screens at
1440 and 1100 px wide.

What already works well, and should stay: the empty states say what to do next; the filter
suggests keys and values and saves as a smart catalogue; the share dialog is clear; an
invitation shows on the invitee's Home; presence shows the other person's avatar and colours
the row they are on; copied catalogues say where they came from.

## 1. Friction seen while using it (small fixes)

1. **The event's details disappear on a laptop screen.** Below about 1200 px the right
   panel drops under the table. Clicking a row then shows nothing: the editor is 1600 px
   down. Fix: make the panel a drawer over the table at that width, or let the left sidebar
   collapse.
2. **An imported catalogue hides its own columns.** The THEMIS BBF CSV has `probe` and
   `sequence`; the table showed only start, duration and status. The public catalogue
   showed its attributes as columns. Fix: show attribute columns by default (up to a few),
   whatever the catalogue's origin.
3. **Instant events are second-class.**
   - The import refuses a CSV whose `stop` is empty ("the stop “” is not a time"). The
     server's own literature importer reads the same file (`fear_2012_cluster_ftes.csv`).
   - For instant catalogues the statistics say "0 s covered, 0 %", the duration histogram
     is one bar at 1 s, and the duration column reads "0 s" on every row.
   Fix: empty stop = instant event; for instant catalogues, show the rate (events per day
   or year) instead of coverage, and drop the duration column.
4. **Truncated cells hide what differs.** `magnetosphere_to_magnetosheath` and
   `magnetosheath_to_magnetosphere` both show as "magnetosph…/magnetoshea…". Fix: resizable
   columns, and a `title` on every text cell (authors and names have one, attributes don't).
5. **Columns with one value everywhere.** Every row says "confirmed". Fix: fold a column
   whose values are all equal into the note above the table, as is already done for
   "No tags, confidence or author".
6. **Comments can't be found from the table.** Alice's comment reached Bob, but no row
   shows that it has one. Fix: a small marker in the row, and a preset filter for events
   with a comment.
7. **The import names the catalogue after the file** (`feng_2025_themis_bbfs`). Let the
   dialog ask for the name, prefilled from the file.
8. **Public search matches small words and doesn't rank.** "Mirror modes at comet"
   highlights every "at"; results stay grouped by folder, so the best match can come second.
   Fix: ignore stop-words, rank by title match first, then group.
9. **No Share button on "My catalogues".** A new user looks for it there first. If that
   project can't be shared by design, say so in its menu and offer "New shared project".
10. **Clicking a row opens editable fields straight away.** Browsing and editing are the
    same gesture, so a stray keystroke changes a time. Consider a read view with an Edit
    button, or at least a visible "changed, undo" toast.
11. Admin, provider run: "reload the page to see how it went". The status could refresh by
    itself.

## 2. Exploring catalogues

1. **Say what a public catalogue covers before opening it.** Cards show the event count and
   the change date, not the time span. Add the span and a tiny coverage strip per card.
2. **"What happened on that day?"** The central question when looking at data: given a
   time range, which catalogues have events in it, and which events. The SQL engine on the
   public snapshot already holds what is needed. A date field at the top of the public
   index that filters cards (and lists the matching events) would make it the entry point
   for exploration.
3. **Catalogue tags, one click away in the filter bar.** For example: every literature
   catalogue tagged Mercury, or Mercury and magnetopause, or Mercury or Venus.
   - Most of it exists. Catalogues have a `tags` field in the model (from tscat), unused by
     the app. `cocat-server/sql/survey.sql` already guesses each public catalogue's
     phenomenon and observer from its name and folder.
   - Fill the tags from those guesses; curators correct them. Send them with the public
     index.
   - Show them as chips under the search box, grouped by kind (body, phenomenon, mission,
     source). Chips of different kinds combine with AND, of the same kind with OR; a
     second click excludes.
   - Same chips in a project's own catalogue list. Every combination is also text in the
     filter, so it can be saved and shared.
4. **Compare two catalogues.** Overlay a second catalogue on the timeline, and list the
   events of A within N minutes of an event of B (coincidences, or "is this event in the
   other list?"). The agent SQL tools already do this kind of matching; a "Compare with…"
   menu gives it to people.
5. **Timeline keeps its context when filtering.** Today it rescales to the filtered span.
   Show the whole catalogue in grey and the matching events in colour, with counts on
   hover.
6. **Attribute statistics as charts that filter.** "Event attributes" gives min/median/max
   and top values as text. A small histogram per numeric attribute and a bar per value,
   where a click adds the filter (`probe:A`), turns the panel into a way to slice the data.
7. **Go from an event to its data.** "Open in SciQLop", and links to AMDA or CDAWeb with
   the time range padded, plus "copy time range" (ISO, Speasy call). This is what a
   scientist does next with an event.
8. **Keyboard in the table.** Up/Down to move, Enter to open, as the review page already
   does.

## 3. Collaboration

1. **Comments as a thread, not one shared field.** Today the comment is one text box: last
   writer wins, no author, no date. A short thread per event (author, time, resolved or
   not) is the basis of a review between colleagues.
2. **Mentions feed Home.** `@bob` in a comment puts the event in Bob's "Waiting for you".
3. **A link to one event.** Routes reach a catalogue (`#c=`) but not an event. Pasting
   "look at this one" into a chat or a paper draft is the most common collaborative act.
   Add `#c=<catalogue>&e=<event>`, and a "Copy link" in the event panel.
4. **Follow a collaborator.** Clicking an avatar in the header jumps to the catalogue and
   event that person is on; its tooltip says who and where.
5. **Show what others changed since my last visit, in the table.** Home already knows it;
   mark those rows (and their fields in the event panel) until seen.
6. **History answers "who changed this event?".** From the event panel, a link to that
   event's versions.

## Suggested order

Small, high value first: 1.1 (laptop panel), 1.2 (columns), 1.3 (instant events), 1.6
(comment marker), 3.3 (event link). Then the exploration pieces: 2.1, 2.3 (tags), 2.2, 2.4.
Comment threads (3.1, 3.2) are the largest change and need a design first.
