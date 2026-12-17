# Public catalogue hunt — 2026-12-16

Four searches (solar, magnetosphere, planetary, operational). Each candidate was fetched and its
file opened. None is already in `literature.rs` (checked by DOI and by author).

## Ready: open licence, simple format

✅ = imported. All 20 are in.

| # | List | Events | Span | Rows | Source | Licence |
|---|---|---|---|---|---|---|
| 1 ✅ | Oliveira interplanetary shock database | IP shocks at L1 + ground response, impact angle | 1995–2024 | 650 | zenodo 15121223 `full_shock_list_2024.txt` (updated yearly) | CC-BY |
| 2 ✅ | Staples THEMIS magnetopause crossings V2 | MP crossings + probe | 2007–2016 | ~29k | zenodo 10655312 | CC-BY |
| 3 ✅ | Garnier Mars bow shock (MEX, MAVEN, MGS) | BS crossings | 1997–2017 | 11.8k / 3.8k / 544 | zenodo 6240624 | CC-BY |
| 4 ✅ | Juno/Waves Jupiter radio emissions v2.1 (Boudouma) | typed TFCat features (nKOM, QP, Io-DAM…) | 2016–2023 | 10,485 | MASER 10.25935/xgw2-an52 | CC-BY |
| 5 ✅ | Solar Orbiter RPW type III bursts (Pesini) | type III, TFCat | 2020–2025 | 15,934 | MASER 10.25935/bync-2m17 | CC-BY |
| 6 ✅ | Nobeyama radio polarimeter bursts (White) | microwave bursts + GOES class | 1988–2025 | 4,239 | zenodo 21300266 | CC-BY |
| 7 ✅ | SOLER catalogues v0.5 | multi-s/c SEP, >M5 flares, >1000 km/s CMEs | 2020–2026 | 489 / 367 / 231 | zenodo 21370767 (zip) | CC-BY |
| 8 ✅ | Nedal CME → in-situ arrivals | CME–arrival links, Earth/STEREO/SolO | 1996–2026 | 1,684 | zenodo 23785168 (zip) | CC-BY |
| 9 ✅ | Partamies auroral omega bands | start/peak/end, quality | 1996–2007 | 438 | zenodo 4541669 | CC-BY |
| 10 ✅ | Bergman Cluster foreshock SLAMS | SLAMS | 2002–2012 | 1,736 | zenodo 21915347 | CC-BY |
| 11 ✅ | Lenouvel MMS electron diffusion regions | EDR instants | 2015– | 72 | zenodo 8319481 | CC-BY |
| 12 ✅ | Hollman MESSENGER crossings (random forest) | BS/MP in/out | 2011–2015 | 31,408 | zenodo 21392216 | CC-BY-SA |
| 13 ✅ | Cushen Mercury substorm onsets | ramp/trough events | 2011–2015 | 524 | zenodo 23890550 (JSON) | CC-BY |
| 14 ✅ | Wu Saturn narrowband emissions 5/20 kHz | intervals | 2005–2017 | 2,166 / 1,159 | MASER 10.25935/zmmz-ca38 | CC-BY |
| 15 ✅ | Halekas MAVEN unstable ICB crossings | snowplow/plume/other | 2014–2018 | 978 | zenodo 3381406 | CC-BY |
| 16 ✅ | Hartley Van Allen Probes plasmaspheric plumes | plume intervals per probe | 2012–2019 | 1,075 / 665 | doi 10.25820/data.006173 | ODC-By |
| 17 ✅ | NOAA SWPC solar proton events | >10 MeV events, peak pfu | 1976–2026 | ~319 | NCEI HTML table (updated per event) | public domain |
| 18 ✅ | Fruchtman MAVEN shocks with parameters | θBn, Mach, β | 2014–2019 | 3,845 | zenodo 8161688 | CC-BY |
| 19 ✅ | Jegadeeshbabu PSP/SolO high-speed streams | HSS per rotation | 2018–2025 | 115 | zenodo 24166376 | CC-BY |
| 20 ✅ | Dong Mars Express heavy pickup ions | detections + upstream IMF | 2014–2022 | 1,506 | zenodo 15485195 | CC-BY |

## Needs a decision

Decided 2026-12-16: import them all; a list with no clear licence says to cite the paper and,
in case of doubt, to ask the authors. Done: RibbonDB, McCauley filament eruptions, CoSEE-Cat, e-CALLISTO (2020-2026), SEEDS (LASCO,
COR2-A, COR2-B), IZMIRAN FEID (from its MariaDB, 1954-2021), McPherron, TRACERS (both Halekas
deposits; the type codes are in the record). Then SIDC TAP (flares, CMEs, ICME arrivals, live), SWPC edited event reports (six lists,
1996-2026, snapshot) and Solar Jet Hunter. HEK skipped: duplicate submissions per event, and
McCauley already curates its filament eruptions.

- **Licence unclear:** e-CALLISTO radio bursts (only "free to use"), CoSEE-Cat (cite only),
  RibbonDB, McCauley AIA filament eruptions, IZMIRAN Forbush database ("all rights reserved"),
  SEEDS CMEs and HEK (acknowledgement only).
- **Licence conflict:** McPherron 2026 SML substorm onsets. CC-BY on Zenodo, but derived from
  SuperMAG, whose terms forbid redistribution.
- **Bigger importers:** SWPC daily solar event reports (radio sweeps, Hα flares, filament
  disappearances, 1996–today). SIDC VO-TAP (CMEs, ICME arrivals, geomagnetic impact, flares).
  Both are live sources, each worth a provider of its own.
- **Missing legend:** TRACERS cusp boundaries (Halekas 2026). The type codes are not explained.

## Lower priority, also verified

✅ All imported 2026-12-16 (22 lists), except the Solar Jet Hunter.

Huang PSP switchbacks E1–24 (zenodo 18226177), Li & Shi PSP switchbacks (21314515), Helios
SERPENTINE SEPs (12204702), Mohan DH type II and type III lists (13993511, 21133265), MADCAT
(17228397), Pump Mercury bow shock (15092592), Zhong MESSENGER (13958819), Wu Saturn AMR
(10.25935/8may-4320), Kamaletdinov ARTEMIS current sheets (12701241), Shue THEMIS MP (19878057),
Shen ELFIN dropouts (8136713), Kumar substorm phases (17470238), DiMarco quasi-periodic onsets
(20367835), Bozoki Swarm EMIC May 2024 (25184173), Solar Jet Hunter (CC BY-NC).

## Request 72 (EDR encounters), and the backlog

Done: Wang, Fu and Cao 2026 (16 events, `mms-edr-xlines-wang`) and Webster et al. 2018
(32 events, `mms-dayside-edrs-webster`, typed from the arXiv table image and checked against
Wang's 16).

Huang et al. 2025 (Reviews of Modern Plasma Physics 9, 4, https://doi.org/10.1007/s41614-025-00179-6),
read on 2026-12-17 from a copy Vincent Génot found: a review with no tables and no event list.
It names two observed EDRs, 16 October 2015 (Webster's A03) and 11 July 2017 (Torbert et al.
2018, magnetotail), and cites Fu et al. 2019 (GRL 46, 48, https://doi.org/10.1029/2018GL080449)
for 12 magnetopause EDRs with radial nulls. Nothing to import from the review itself.

Fu et al. 2019 done (`mms-edr-nulls-fu`, 12 events, from the article page saved by hand): 7
match Webster's events to the second, 2015-09-08 is Eriksson's (in Lenouvel), 2015-09-19
09:09:57 is new, and three sit minutes from Webster/Lenouvel events of the same day (likely
misprints, kept as printed).

Possible next: Fuselier et al. 2017 (JGR), where those 12 events come from.
