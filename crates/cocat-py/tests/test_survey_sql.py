"""The survey's method (crates/cocat-server/sql/survey.sql) on a small snapshot made here, with
the columns the server writes. The browser and the survey notebook run this same file."""

from pathlib import Path

import pytest

duckdb = pytest.importorskip("duckdb")

SURVEY = Path(__file__).resolve().parents[2] / "cocat-server" / "sql" / "survey.sql"
WRAP_S = 2**32

CATALOGUES = [
    ("public.a", "Earth bow shock crossings, Cluster (A)", "Literature/Earth", "Published lists"),
    ("public.b", "Earth bow shock crossings, Cluster (B)", "Literature/Earth", "Published lists"),
    ("public.icme", "ICME multi-catalogue", "Literature/Heliosphere", "Published lists"),
    ("public.storm", "Storm_SC", "AMDA/EARTH", "AMDA/EARTH"),
]


def snapshot(folder, events):
    """Writes catalogues.parquet and events.parquet; `events` are (catalogue, start hour,
    stop hour, observer_raw), hours counted from 2010-01-01."""
    db = duckdb.connect()
    db.execute("""CREATE TABLE c (catalogue VARCHAR, name VARCHAR, folder VARCHAR, source VARCHAR)""")
    db.executemany("INSERT INTO c VALUES (?, ?, ?, ?)", CATALOGUES)
    db.execute(f"""COPY (SELECT catalogue, name, folder, source, NULL::VARCHAR AS description,
        NULL::VARCHAR AS relay_source, NULL::VARCHAR AS relay_url, NULL::BOOLEAN AS relay_published,
        0::BIGINT AS events, []::VARCHAR[] AS attributes, NULL::VARCHAR AS attributes_file FROM c)
        TO '{folder}/catalogues.parquet' (FORMAT parquet)""")
    db.execute("CREATE TABLE e (catalogue VARCHAR, start_h DOUBLE, stop_h DOUBLE, raw VARCHAR)")
    db.executemany("INSERT INTO e VALUES (?, ?, ?, ?)", events)
    db.execute(f"""COPY (SELECT row_number() OVER (ORDER BY catalogue, start_h)::BIGINT AS event, catalogue,
        TIMESTAMP '2010-01-01' + to_microseconds((start_h * 3.6e9)::BIGINT) AS start,
        TIMESTAMP '2010-01-01' + to_microseconds((stop_h * 3.6e9)::BIGINT) AS stop,
        'confirmed' AS status, NULL::DOUBLE AS confidence, NULL::DOUBLE AS start_err,
        NULL::DOUBLE AS stop_err, []::VARCHAR[] AS tags, raw AS observer_raw FROM e)
        TO '{folder}/events.parquet' (FORMAT parquet)""")


def survey(folder):
    """survey.sql over the snapshot in `folder`, with the tables a host defines before it."""
    db = duckdb.connect()
    db.execute(f"""
        CREATE VIEW catalogues AS FROM read_parquet('{folder}/catalogues.parquet');
        CREATE VIEW events AS FROM read_parquet('{folder}/events.parquet');
        CREATE MACRO attribute_rows(id) AS TABLE FROM read_parquet('{folder}/attributes/' || id || '.parquet');
    """)
    db.execute(SURVEY.read_text())
    return db


def rows(db, query):
    cursor = db.execute(query)
    names = [column[0] for column in cursor.description]
    return [dict(zip(names, row)) for row in cursor.fetchall()]


@pytest.fixture
def world(tmp_path):
    # A: crossings at 0, 10 and 20 h; B: one 6 min after A's first, one 30 min after its
    # second (beyond the 15 min tolerance of bow shocks), one at 30 h. Twelve shared ones
    # later make a pair that describes the same events.
    shared = [(100.0 + 24 * day, 100.0 + 24 * day) for day in range(12)]
    events = [("public.a", h, h, None) for h in (0.0, 10.0, 20.0)]
    events += [("public.b", h, h, None) for h in (0.1, 10.5, 30.0)]
    events += [("public.a", s, e, None) for s, e in shared]
    events += [("public.b", s + 0.01, e + 0.01, None) for s, e in shared]
    events += [("public.icme", 0.0, 24.0, "stereo-a"), ("public.icme", 48.0, 72.0, "Wind "),
               ("public.icme", 96.0, 120.0, "mms3")]
    # 2104 is 1968 stored as an unsigned 32-bit count of seconds.
    wrapped = (2104 - 2010) * 365.25 * 24
    events += [("public.storm", wrapped, wrapped + 1, None), ("public.storm", 5.0, 6.0, None)]
    snapshot(tmp_path, events)
    return survey(tmp_path)


def test_the_rules_tag_each_catalogue(world):
    tags = {row["catalogue"]: row for row in rows(world, "FROM catalogue_tags")}
    assert tags["public.a"]["theme"] == "Bow shocks"
    assert tags["public.a"]["observer"] == "Earth (magnetosphere)"
    assert tags["public.a"]["label"] == "Published lists: Earth bow shock crossings, Cluster (A)"
    assert tags["public.icme"]["theme"] == "ICMEs, magnetic clouds, sheaths"
    assert tags["public.storm"]["short_source"] == "AMDA"
    assert tags["public.storm"]["wrapped"]


def test_each_event_of_a_mixed_list_has_its_own_observer(world):
    found = [row["observer"] for row in rows(world, "SELECT observer FROM clean_events WHERE catalogue = 'public.icme' ORDER BY start")]
    assert found == ["STEREO-A", "L1 (near-Earth solar wind)", "Unknown"], "an unknown name falls back to the catalogue's observer"


def test_a_wrapped_date_goes_back_two_to_the_32_seconds(world):
    starts = rows(world, """SELECT e.start AS stored, c.start AS clean FROM events e JOIN clean_events c USING (event)
                            WHERE e.catalogue = 'public.storm' ORDER BY e.start DESC""")
    assert (starts[0]["stored"] - starts[0]["clean"]).total_seconds() == WRAP_S
    assert starts[1]["stored"] == starts[1]["clean"], "a date before the limit stays"


def test_a_match_needs_an_overlap_within_the_tolerance(world):
    rate = rows(world, """FROM agreement(a := 'public.a', b := 'public.b', before := TIMESTAMP '2010-01-03')""")
    assert len(rate) == 1
    assert rate[0]["compared"] == 3
    assert rate[0]["matched"] == pytest.approx(1 / 3)
    assert rate[0]["chance"] == 0
    assert rate[0]["lift"] == pytest.approx(1 / 3 / 1e-3)


def test_pairs_that_list_the_same_events_are_found_both_ways(world):
    same = rows(world, "FROM same_events('Bow shocks')")
    assert len(same) == 1
    assert (same[0]["a_catalogue"], same[0]["b_catalogue"]) == ("public.a", "public.b")
    assert same[0]["b_in_a"] == pytest.approx(13 / 15)
    assert same[0]["events_a"] == 15


def test_events_per_year_count_by_phenomenon(world):
    years = rows(world, "FROM events_per_year('ICMEs, magnetic clouds, sheaths')")
    assert years == [{"theme": "ICMEs, magnetic clouds, sheaths", "year": 2010, "events": 3}]


EARTH, L1, SUN = "Earth (magnetosphere)", "L1 (near-Earth solar wind)", "Sun (remote sensing)"
IONOSPHERE = "Earth (ionosphere)"
NGUYEN = "Literature/Earth/Bow shock, magnetopause and flows by machine learning (Nguyen)"
YERMOLAEV = "Literature/Heliosphere/Solar wind types from OMNI (Yermolaev, IKI)"
MOHAN = "Literature/Sun/Flares with and without DH type III bursts (Mohan et al. 2026)"
SWPC = "Literature/Sun/SWPC edited solar event reports"

# Real catalogues that a word of their folder or name once sent to the wrong place.
PLACED = [
    (NGUYEN, "Magnetopause crossings, Cluster 1, 2001-2012 (Nguyen et al.)", "Magnetopauses", EARTH),
    (NGUYEN, "Bow shock crossings, Double Star TC1, 2004-2007 (Nguyen et al.)", "Bow shocks", EARTH),
    (NGUYEN, "Magnetopause plasma flow signatures, MMS, 2015-2019 (Nguyen et al.)", "Current sheets, reconnection, flux ropes", EARTH),
    ("Literature/Earth", "Wind bow shock crossings, 1995-2004 (Martinovic)", "Bow shocks", EARTH),
    ("Literature/Earth", "Geomagnetic storms, September 2012 to July 2019 (Remya et al. 2023)", "Geomagnetic activity", EARTH),
    ("Literature/Earth", "TRACERS passes through the northern cusp, September-October 2025 (Halekas 2026)", "Cusp crossings", EARTH),
    ("Literature/Mars", "Mars quasi-parallel foreshock events, MAVEN, 2014-2021 (Burkholder et al. 2025)", "Plasma regions (where the spacecraft is)", "Mars"),
    ("Literature/Earth/Cluster foreshock SLAMS (Bergman)", "SLAMS within a minute of the bow shock, Cluster 1, 2002-2012 (Bergman et al. 2025)", "Foreshock transients", EARTH),
    ("Literature/Jupiter", "Jupiter magnetosheath intervals, Juno, 2016-2025 (Wang et al. 2026)", "Plasma regions (where the spacecraft is)", "Jupiter"),
    ("Literature/Earth", "Slow electron holes in the magnetosheath, MMS, 2 November 2016 (Shaikh et al. 2024)", "Plasma waves", EARTH),
    ("Literature/Sun", "Solar radio bursts seen by the e-CALLISTO network, 2020-2026", "Radio bursts", SUN),
    ("Literature/Sun", "Solar X-ray flares seen by GOES, 1975-2026 (NOAA)", "Flares and solar events", SUN),
    ("Literature/Sun", "Type III solar radio bursts seen by Solar Orbiter RPW, 2020-2025 (Pesini et al., Solar Radio)", "Radio bursts", SUN),
    (MOHAN, "C5 or larger flares without DH type III bursts, 2006-2024 (Mohan et al. 2026)", "Flares and solar events", SUN),
    (MOHAN, "DH type III radio bursts with C5 or larger flares, 2006-2024 (Mohan et al. 2026)", "Radio bursts", SUN),
    (SWPC, "Filament disappearances in NOAA's edited event lists, 1996-2026", "Filament and prominence eruptions", SUN),
    ("CDAW", "WAVES type IV bursts", "Radio bursts", SUN),
    ("Literature/Sun/SEEDS automatic CME catalogues", "CMEs detected automatically in STEREO-A COR2 images, 2007-2026 (SEEDS)", "CMEs (coronagraph, imagers)", SUN),
    ("Literature/Sun/SIDC space weather evaluations", "ICME arrivals at Earth of the SIDC's CMEs, since 2013", "ICMEs, magnetic clouds, sheaths", L1),
    ("Literature/Heliosphere/Solar wind structures since 1963 (Richardson)", "CME-related flows at Earth since 1963 (Richardson)", "ICMEs, magnetic clouds, sheaths", L1),
    (YERMOLAEV, "Ejecta, 1976-2024 (Yermolaev et al.)", "ICMEs, magnetic clouds, sheaths", L1),
    (YERMOLAEV, "Fast solar wind, 1976-2024 (Yermolaev et al.)", "SIRs, CIRs, fast streams", L1),
    ("Literature/Heliosphere", "Solar proton events affecting the Earth environment, since 1976 (NOAA SWPC)", "Solar energetic particles", L1),
    ("Literature/Heliosphere", "Interplanetary dust detections by Juno's star camera, 2013-2016 (Jorgensen et al. 2021)", "Dust impacts", "Juno (cruise, 1-5.4 au)"),
    ("Literature/Comets", "Mirror modes at comet 67P, Rosetta, 2014-2016 (Tello Fallau et al. 2023)", "Mirror mode structures", "Comet 67P"),
    ("Literature/Earth/NOAA sudden ionospheric disturbances", "Sudden phase anomalies, station reports 1969-2011 (NOAA SID)", "Sudden ionospheric disturbances", IONOSPHERE),
    ("Literature/Earth", "Bursty bulk flows seen by THEMIS, 2007-2023 (Feng et al. 2025)", "Magnetotail flows and dipolarizations", EARTH),
    ("Literature/Earth", "Substorm onsets from the SuperMAG SML index, 1995-2018 (Ohtani and Gjerloev 2020)", "Substorms and auroral activity", EARTH),
    ("AMDA/EARTH", "THEMIS_Substorm_2007-2008_FSIM", "Substorms and auroral activity", EARTH),
    ("Literature/Earth", "Energetic O+ at the duskside magnetopause during intense substorms, MMS 2015-2016 (Zeng et al. 2020)", "Magnetopauses", EARTH),
    ("Literature/Saturn", "Saturn 5 kHz narrowband emissions seen by Cassini, 2005-2017 (Wu et al. 2021)", "Planetary radio emissions", "Saturn"),
]


@pytest.mark.parametrize("folder,name,theme,observer", PLACED, ids=[row[1][:45] for row in PLACED])
def test_a_known_trap_is_placed_right(world, folder, name, theme, observer):
    found = world.execute("SELECT theme_of($1, $2), observer_of($1, $2)", [folder, name]).fetchone()
    assert found == (theme, observer)


def test_two_catalogues_of_one_label_keep_their_own_density(tmp_path):
    # The label is cut at 60 characters, so two long names can share it.
    snapshot(tmp_path, [("public.a", 0.0, 10.0, None), ("public.a", 10.0, 20.0, None),
                        ("public.b", 0.0, 1.0, None), ("public.b", 19.0, 20.0, None)])
    db = duckdb.connect()
    db.execute(f"""CREATE VIEW catalogues AS SELECT * REPLACE ('Same name' AS name)
                   FROM read_parquet('{tmp_path}/catalogues.parquet');
                   CREATE VIEW events AS FROM read_parquet('{tmp_path}/events.parquet');
                   CREATE MACRO attribute_rows(id) AS TABLE FROM read_parquet('{tmp_path}/attributes/' || id || '.parquet');""")
    db.execute(SURVEY.read_text())
    covers = {row["catalogue"]: row["covers"] for row in rows(db, "FROM catalogue_tags WHERE n > 0")}
    assert covers == {"public.a": 1.0, "public.b": 0.1}


def test_a_copy_of_a_list_is_not_a_second_source(tmp_path):
    ten = [(float(h), h + 0.5) for h in range(0, 100, 10)]
    snapshot(tmp_path, [("public.a", s, e, None) for s, e in ten + [(500.0, 501.0)]]
             + [("public.b", s + 0.001, s + 0.2, None) for s, e in ten]
             + [("public.icme", s, e, "wind") for s, e in ten]
             + [("public.storm", s, e, None) for s, e in ten])
    db = survey(tmp_path)
    assert rows(db, "SELECT catalogue, copy_of FROM list_copies") == [{"catalogue": "public.b", "copy_of": "public.a"}]
    pairs = {row["theme"]: row["lists"] for row in rows(db, "FROM single_source_pairs")}
    assert pairs == {"Bow shocks": 2, "ICMEs, magnetic clouds, sheaths": 1, "Geomagnetic activity": 1}


def test_a_list_that_widens_each_moment_is_still_a_copy(tmp_path):
    moments = [float(h) for h in range(0, 100, 10)]
    snapshot(tmp_path, [("public.a", h, h, None) for h in moments]
             + [("public.b", h - 0.5, h + 0.5, None) for h in moments])
    copies = rows(survey(tmp_path), "SELECT catalogue, copy_of, share FROM list_copies")
    assert [(c["share"], {c["catalogue"], c["copy_of"]}) for c in copies] == [(1.0, {"public.a", "public.b"})]
